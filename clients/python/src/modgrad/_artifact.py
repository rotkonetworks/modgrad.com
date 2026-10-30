"""Artifacts and `save`: files kept beside the runs, and on the server for online runs.

The artifact store is a directory:

    <store>/<project or _>/<name>/v<N>/files/...      the artifact's files
    <store>/<project or _>/<name>/v<N>/manifest.json  {name, type, version, digest, files: {path: {size, sha256}}, metadata, ...}
    <store>/<project or _>/<name>/aliases.json        {"latest": N, "best": N, ...}

`<store>` is `MODGRAD_ARTIFACTS`, else `<data>/artifacts` for local runs (next
to `<data>/runs`), else `artifacts/` next to the spool root for online runs
(by default `~/.cache/modgrad-obs/artifacts`). An online run also uploads
them into its file store on the server (`PUT /api/v1/runs/<run>/files/...`):
`artifacts/<name>/v<N>/<file>` plus `manifest.json`, and `save`d files under
their names, where a local run keeps them in `<run dir>/files/`. Downloads
(`use_artifact`) still read the local store. Logging and using an artifact also records a run event
(`artifact log <project>/<name>:v<N> ...`, `artifact use ...`), so the run's
timeline shows the lineage wherever the files are.

A version whose files hash to the latest version's digest is not stored again
(the aliases move to it), as in W&B.
"""

from __future__ import annotations

import contextlib
import glob as _glob
import hashlib
import json
import os
import shutil
import tempfile
import time
from pathlib import Path
from typing import Any, Dict, Iterator, List, Optional, Sequence, Tuple

from ._run import Error, _env
from ._types import Table, warn_once


def _sha256(p: Path) -> str:
    h = hashlib.sha256()
    with open(p, "rb") as f:
        for chunk in iter(lambda: f.read(1 << 20), b""):
            h.update(chunk)
    return h.hexdigest()


def store_root(run: Any = None) -> Optional[Path]:
    env = _env("MODGRAD_ARTIFACTS")
    if env:
        return Path(env).expanduser()
    if run is not None:
        if run._local is not None:
            d = Path(run._local.dir)
            return d.parents[run._local.name.count("/") + 1] / "artifacts"
        if run._spool is not None:
            return Path(run._spool.dir).parent.parent / "artifacts"
        return None  # disabled
    from . import _project
    from ._run import local_root
    from ._spool import default_root

    root = local_root(None, None, _project.find(), "offline" if (_env("MODGRAD_MODE", "WANDB_MODE") or "").lower() == "offline" else "online",
                      _env("WANDB_DIR"))
    return root / "artifacts" if root is not None else default_root().parent / "artifacts"


def parse_name(spec: str, project: Optional[str]) -> Tuple[str, str, str]:
    """`[entity/][project/]name[:alias or vN]` -> (project or "_", name, alias)."""
    spec, _, alias = str(spec).partition(":")
    parts = [p for p in spec.split("/") if p]
    if not parts:
        raise Error(f"bad artifact name {spec!r}")
    proj = parts[-2] if len(parts) >= 2 else (project or "_")
    return proj, parts[-1], alias or "latest"


class Entry:
    """One file of an artifact (`artifact.get_entry(name)`, `get_path(name)`)."""

    def __init__(self, artifact: "Artifact", path: str, size: Optional[int] = None, digest: Optional[str] = None):
        self._artifact, self.path, self.size, self.digest = artifact, path, size, digest

    def download(self, root: Optional[str] = None) -> str:
        return os.path.join(self._artifact.download(root), self.path)

    def __repr__(self) -> str:
        return f"<ArtifactEntry {self.path}>"


class Artifact:
    """`wandb.Artifact(name, type, description=None, metadata=None)`. Files are
    copied into the artifact store when the artifact is logged (see the module
    docstring); references (`add_reference`) are recorded, not fetched."""

    def __init__(self, name: str, type: str, description: Optional[str] = None, metadata: Optional[Dict[str, Any]] = None,
                 incremental: bool = False, use_as: Optional[str] = None, **_: Any):
        if ":" in name or "/" in name:
            raise Error(f"artifact name {name!r} cannot contain ':' or '/'")
        self.name, self.type, self.description = name, type, description
        self.metadata: Dict[str, Any] = dict(metadata or {})
        self.aliases: List[str] = []
        self.version: Optional[str] = None
        self.project: Optional[str] = None
        self.digest: Optional[str] = None
        self._files: Dict[str, str] = {}  # name in the artifact -> local path (before logging)
        self._refs: Dict[str, str] = {}
        self._dir: Optional[Path] = None  # the stored version
        self._manifest: Optional[Dict[str, Any]] = None
        self._tmp: Optional[str] = None

    # ---------------------------------------------------------- building

    def add_file(self, local_path: str, name: Optional[str] = None, is_tmp: bool = False, skip_cache: Optional[bool] = None,
                 policy: Optional[str] = None, overwrite: bool = False) -> Entry:
        self._mutable()
        if not os.path.isfile(local_path):
            raise Error(f"artifact {self.name}: {local_path} is not a file")
        n = (name or os.path.basename(local_path)).replace(os.sep, "/")
        if n in self._files and not overwrite and os.path.abspath(self._files[n]) != os.path.abspath(local_path):
            raise Error(f"artifact {self.name} already has a file {n} (pass overwrite=True)")
        self._files[n] = os.path.abspath(local_path)
        return Entry(self, n, os.path.getsize(local_path))

    def add_dir(self, local_path: str, name: Optional[str] = None, skip_cache: Optional[bool] = None, policy: Optional[str] = None,
                merge: bool = False) -> None:
        self._mutable()
        if not os.path.isdir(local_path):
            raise Error(f"artifact {self.name}: {local_path} is not a directory")
        for dirpath, _, files in os.walk(local_path):
            for f in files:
                p = os.path.join(dirpath, f)
                rel = os.path.relpath(p, local_path).replace(os.sep, "/")
                self.add_file(p, f"{name.rstrip('/')}/{rel}" if name else rel, overwrite=merge)

    def add_reference(self, uri: str, name: Optional[str] = None, checksum: bool = True, max_objects: Optional[int] = None) -> List[Entry]:
        self._mutable()
        if uri.startswith("file://") and os.path.isfile(uri[7:]):
            return [self.add_file(uri[7:], name)]
        n = name or uri.rstrip("/").split("/")[-1]
        self._refs[n] = uri
        return [Entry(self, n)]

    def add(self, obj: Any, name: str, overwrite: bool = False) -> Entry:
        """A Table (stored as `<name>.table.json`) or any JSON-serialisable value (`<name>.json`)."""
        self._mutable()
        d = self._tmpdir()
        if isinstance(obj, Table):
            fname, body = f"{name}.table.json", {"columns": obj.columns, "data": obj.data}
        else:
            fname, body = f"{name}.json", obj
        p = os.path.join(d, fname)
        os.makedirs(os.path.dirname(p), exist_ok=True)
        with open(p, "w") as f:
            json.dump(body, f, default=str)
        return self.add_file(p, fname, overwrite=overwrite)

    @contextlib.contextmanager
    def new_file(self, name: str, mode: str = "x", encoding: Optional[str] = None) -> Iterator[Any]:
        self._mutable()
        p = os.path.join(self._tmpdir(), name)
        os.makedirs(os.path.dirname(p), exist_ok=True)
        with open(p, mode.replace("x", "w"), encoding=encoding) as f:
            yield f
        self.add_file(p, name)

    def remove(self, item: str) -> None:
        self._mutable()
        self._files.pop(item, None)
        self._refs.pop(item, None)

    def _tmpdir(self) -> str:
        if self._tmp is None:
            self._tmp = tempfile.mkdtemp(prefix="modgrad-artifact-")
        return self._tmp

    def _mutable(self) -> None:
        if self._dir is not None:
            raise Error(f"artifact {self.qualified_name} is logged; create a new Artifact to change it")

    # ---------------------------------------------------------- reading

    @property
    def qualified_name(self) -> str:
        return f"{self.project or '_'}/{self.name}:{self.version or 'unlogged'}"

    @property
    def source_name(self) -> str:
        return f"{self.name}:{self.version}"

    @property
    def id(self) -> Optional[str]:
        return self.digest

    @property
    def state(self) -> str:
        return "COMMITTED" if self._dir is not None else "PENDING"

    @property
    def manifest(self) -> Dict[str, Any]:
        return self._manifest or {"files": {n: {"local": p} for n, p in self._files.items()}}

    @property
    def size(self) -> int:
        if self._manifest:
            return sum(int(f.get("size") or 0) for f in self._manifest["files"].values())
        return sum(os.path.getsize(p) for p in self._files.values())

    def files(self) -> List[Entry]:
        if self._manifest:
            return [Entry(self, n, f.get("size"), f.get("sha256")) for n, f in sorted(self._manifest["files"].items())]
        return [Entry(self, n, os.path.getsize(p)) for n, p in sorted(self._files.items())]

    def get_entry(self, name: str) -> Entry:
        for e in self.files():
            if e.path == name:
                return e
        raise KeyError(name)

    get_path = get_entry

    def get(self, name: str) -> Any:
        """A Table stored with `add` (as a `Table`), else None."""
        if self._dir is None:
            return None
        for fname in (f"{name}.table.json", name):
            p = self._dir / "files" / fname
            if p.is_file() and fname.endswith(".table.json"):
                d = json.loads(p.read_text())
                return Table(columns=d.get("columns"), data=d.get("data"))
        return None

    def download(self, root: Optional[str] = None, allow_missing_references: bool = False, skip_cache: Optional[bool] = None,
                 path_prefix: Optional[str] = None, **_: Any) -> str:
        """Copy the files to `root` (default `./artifacts/<name>:<version>`, as W&B) and return it."""
        if self._dir is None:
            raise Error(f"artifact {self.name} is not logged yet; log it (run.log_artifact) or use a stored one (run.use_artifact)")
        dest = Path(root or os.path.join("artifacts", f"{self.name}:{self.version}"))
        src = self._dir / "files"
        for p in sorted(src.rglob("*")) if src.is_dir() else []:
            rel = p.relative_to(src)
            if p.is_file() and (path_prefix is None or str(rel).startswith(path_prefix)):
                (dest / rel).parent.mkdir(parents=True, exist_ok=True)
                shutil.copy2(p, dest / rel)
        if self._refs and not allow_missing_references:
            warn_once("artifact-refs", f"artifact {self.name}: references are recorded, not downloaded ({sorted(self._refs)})")
        dest.mkdir(parents=True, exist_ok=True)
        return str(dest)

    def file(self, root: Optional[str] = None) -> str:
        fs = self.files()
        if len(fs) != 1:
            raise Error(f"artifact {self.name} has {len(fs)} files; file() needs exactly one")
        return os.path.join(self.download(root), fs[0].path)

    def checkout(self, root: Optional[str] = None) -> str:
        return self.download(root)

    def verify(self, root: Optional[str] = None) -> None:
        root = root or os.path.join("artifacts", f"{self.name}:{self.version}")
        for e in self.files():
            p = os.path.join(root, e.path)
            if not os.path.isfile(p) or _sha256(Path(p)) != e.digest:
                raise Error(f"artifact {self.name}: {e.path} does not match the manifest")

    def wait(self, timeout: Optional[int] = None) -> "Artifact":
        return self

    def save(self, *a: Any, **k: Any) -> None:
        return None

    def logged_by(self) -> Optional[str]:
        return (self._manifest or {}).get("logged_by")

    def __repr__(self) -> str:
        return f"<Artifact {self.qualified_name} type={self.type}>"


def _load(d: Path, project: str, name: str, version: int, aliases: Dict[str, int]) -> Artifact:
    m = json.loads((d / "manifest.json").read_text())
    a = Artifact(name, m.get("type", ""), m.get("description"), m.get("metadata"))
    a.project, a.version, a.digest = project, f"v{version}", m.get("digest")
    a.aliases = sorted(k for k, v in aliases.items() if v == version)
    a._refs = dict(m.get("references") or {})
    a._dir, a._manifest = d, m
    return a


def lookup(spec: str, type: Optional[str] = None, project: Optional[str] = None, root: Optional[Path] = None) -> Artifact:
    """A stored artifact by `[project/]name[:alias|vN]`."""
    root = root or store_root()
    if root is None:
        raise Error("no artifact store in disabled mode")
    proj, name, alias = parse_name(spec, project)
    base = root / proj / name
    try:
        aliases = json.loads((base / "aliases.json").read_text())
    except (OSError, ValueError):
        raise Error(f"artifact {proj}/{name} not found in {root}") from None
    if alias.startswith("v") and alias[1:].isdigit():
        version = int(alias[1:])
    elif alias in aliases:
        version = int(aliases[alias])
    else:
        raise Error(f"artifact {proj}/{name} has no alias or version {alias!r} (aliases: {sorted(aliases)})")
    d = base / f"v{version}"
    if not (d / "manifest.json").is_file():
        raise Error(f"artifact {proj}/{name}:v{version} not found in {root}")
    a = _load(d, proj, name, version, aliases)
    if type and a.type != type:
        raise Error(f"artifact {proj}/{name}:v{version} has type {a.type!r}, not {type!r}")
    return a


def _store(a: Artifact, root: Path, project: str, aliases: Sequence[str], logged_by: str) -> None:
    base = root / project / a.name
    base.mkdir(parents=True, exist_ok=True)
    files = {n: {"size": os.path.getsize(p), "sha256": _sha256(Path(p))} for n, p in sorted(a._files.items())}
    digest = hashlib.sha256(json.dumps({"files": {n: f["sha256"] for n, f in files.items()}, "refs": a._refs}, sort_keys=True).encode()).hexdigest()
    try:
        al: Dict[str, int] = json.loads((base / "aliases.json").read_text())
    except (OSError, ValueError):
        al = {}
    latest = al.get("latest")
    if latest is not None and (base / f"v{latest}" / "manifest.json").is_file() and \
            json.loads((base / f"v{latest}" / "manifest.json").read_text()).get("digest") == digest:
        version = int(latest)  # same content: no new version
    else:
        version = 1 + max([int(p.name[1:]) for p in base.glob("v*") if p.name[1:].isdigit()], default=-1)
        d = base / f"v{version}"
        tmp = base / f".v{version}.tmp{os.getpid()}"
        shutil.rmtree(tmp, ignore_errors=True)
        for n, p in a._files.items():
            (tmp / "files" / n).parent.mkdir(parents=True, exist_ok=True)
            shutil.copy2(p, tmp / "files" / n)
        (tmp / "files").mkdir(parents=True, exist_ok=True)
        manifest = {"name": a.name, "type": a.type, "description": a.description, "metadata": a.metadata, "version": f"v{version}",
                    "digest": digest, "files": files, "references": a._refs, "logged_by": logged_by, "created_unix": time.time()}
        (tmp / "manifest.json").write_text(json.dumps(manifest, indent=2, default=str))
        os.replace(tmp, d)
    for alias in ["latest", *aliases]:
        al[alias] = version
    tmp_al = base / f".aliases.json.tmp{os.getpid()}"
    tmp_al.write_text(json.dumps(al, indent=2))
    os.replace(tmp_al, base / "aliases.json")
    loaded = _load(base / f"v{version}", project, a.name, version, al)
    a.version, a.digest, a.project, a.aliases, a._dir, a._manifest = loaded.version, loaded.digest, project, loaded.aliases, loaded._dir, loaded._manifest


MAX_UPLOAD = 64 << 20  # the server's per-file cap


def upload(run: Any, pairs: Sequence[Tuple[str, str]]) -> int:
    """Upload (local path, name in the run's files) pairs to an online run's
    file store; waits for the run to exist first. Never raises; returns how
    many were stored."""
    from . import _net

    s = getattr(run, "_sender", None)
    if s is None or not pairs:
        return 0
    s.flush(15.0)  # the sender creates the run on its first send
    rid = s.spool.meta.get("run")
    if not rid or s.fatal:
        warn_once("upload-norun", "files not uploaded: the run does not exist on the server yet (" + str(s.fatal or "unreachable") + ")")
        return 0
    n = 0
    for p, name in pairs:
        try:
            if os.path.getsize(p) > MAX_UPLOAD:
                warn_once("upload-size:" + name, f"{name}: larger than {MAX_UPLOAD >> 20} MiB, kept on this machine only")
                continue
            r = _net.put_file(s.server, rid, name, p, s.token)
        except OSError as e:
            warn_once("upload:" + name, f"cannot upload {name} ({e})")
            continue
        if r.ok:
            n += 1
        else:
            warn_once("upload:" + name, f"server refused {name}: HTTP {r.status} {r.error_text()}")
    return n


def log_artifact(run: Any, artifact_or_path: Any, name: Optional[str], type: Optional[str], aliases: Optional[Sequence[str]]) -> Any:
    if isinstance(artifact_or_path, Artifact):
        a = artifact_or_path
    else:
        p = str(artifact_or_path)
        a = Artifact(name or f"run-{run.id}-{os.path.basename(p.rstrip('/'))}", type or "unspecified")
        a.add_dir(p) if os.path.isdir(p) else a.add_file(p)
    root = store_root(run)
    if root is None or not run._live():
        return a
    try:
        _store(a, root, run.project or "_", list(aliases or []), run.path)
    except OSError as e:
        warn_once("artifact-store", f"cannot store artifact {a.name} in {root} ({e})")
        return a
    if run._local is None and a._dir is not None:
        d = Path(a._dir)
        pairs = [(str(d / "files" / n), f"artifacts/{a.name}/{a.version}/{n}") for n in sorted(a._manifest.get("files") or {})]
        upload(run, pairs + [(str(d / "manifest.json"), f"artifacts/{a.name}/{a.version}/manifest.json")])
    run.event(f"artifact log {a.qualified_name} type={a.type} files={len(a._manifest['files'])} bytes={a.size} digest={a.digest[:12]}"
              + (f" aliases={','.join(a.aliases)}" if a.aliases else ""))
    return a


def use_artifact(run: Any, artifact_or_name: Any, type: Optional[str]) -> Artifact:
    if isinstance(artifact_or_name, Artifact):
        a = artifact_or_name
        if a._dir is None:  # a new artifact used as an input: store it first, as W&B does
            log_artifact(run, a, None, None, None)
    else:
        root = store_root(run)
        if root is None:  # disabled mode
            return Artifact(parse_name(str(artifact_or_name), run.project)[1], type or "")
        a = lookup(str(artifact_or_name), type, run.project, root)
    run.event(f"artifact use {a.qualified_name} type={a.type}")
    return a


# ---------------------------------------------------------------- save


def _matches(glob_str: str, base_path: Optional[str]) -> List[Tuple[str, str]]:
    """(absolute path, name under files/) for each file `glob_str` matches."""
    pattern = os.path.abspath(glob_str)  # as W&B: base_path only decides the saved names
    if base_path:
        base = os.path.abspath(base_path)
    else:
        head = glob_str.split("*")[0].split("?")[0].split("[")[0]
        base = os.path.abspath(os.path.dirname(head) or ".")
    out = []
    for p in sorted(_glob.glob(pattern, recursive=True)):
        if os.path.isfile(p):
            rel = os.path.relpath(p, base)
            out.append((p, os.path.basename(p) if rel.startswith("..") else rel.replace(os.sep, "/")))
    return out


def save_files(run: Any, glob_str: Optional[str], base_path: Optional[str], policy: str) -> List[str]:
    if glob_str is None or not run._live() or run.disabled:
        return []
    files = _matches(str(glob_str), base_path)
    if run._local is not None:
        dest = Path(run._local.dir) / "files"
        for p, n in files:
            try:
                (dest / n).parent.mkdir(parents=True, exist_ok=True)
                shutil.copy2(p, dest / n)
            except OSError as e:
                warn_once("save:" + n, f"cannot save {p} ({e})")
        if policy in ("live", "end"):
            saved = run.__dict__.setdefault("_saved", [])
            if (str(glob_str), base_path) not in saved:
                saved.append((str(glob_str), base_path))
    else:
        upload(run, [(p, n) for p, n in files])
        if policy in ("live", "end"):
            saved = run.__dict__.setdefault("_saved", [])
            if (str(glob_str), base_path) not in saved:
                saved.append((str(glob_str), base_path))
    if files:
        run.event("files " + json.dumps([{"name": n, "size": os.path.getsize(p)} for p, n in files]))
    return [n for _, n in files]


def save_at_finish(run: Any) -> None:
    """Copy (upload, online) files saved with policy "live" or "end" again."""
    if run._local is None:
        upload(run, [pn for glob_str, base_path in run.__dict__.get("_saved", []) for pn in _matches(glob_str, base_path)])
        return
    dest = Path(run._local.dir) / "files"
    for glob_str, base_path in run.__dict__.get("_saved", []):
        for p, n in _matches(glob_str, base_path):
            try:
                (dest / n).parent.mkdir(parents=True, exist_ok=True)
                shutil.copy2(p, dest / n)
            except OSError:
                pass
