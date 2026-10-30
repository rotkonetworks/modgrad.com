"""A W&B backend stub: what the unmodified wandb SDK (0.31) needs from a server
given WANDB_BASE_URL. It logs every request and answers with the smallest shapes
that worked, so it is the measured spec for a modgrad-server compatibility layer.

    python wandb_base_url_stub.py <port> [requests.jsonl] &
    WANDB_BASE_URL=http://127.0.0.1:<port> WANDB_API_KEY=$(printf 'x%.0s' {1..40}) \
    WANDB_MODE=online WANDB_DISABLE_GIT=true WANDB_CONSOLE=off WANDB_ERROR_REPORTING=false \
        python -c 'import wandb; r = wandb.init(project="p"); wandb.log({"loss": 1}); wandb.finish()'

Measured (wandb 0.31.0): init -> log -> finish needs only `UpsertBucket` (an error
fails init) and `POST /files/<entity>/<project>/<run>/file_stream` (a 404 loses the
data); Viewer, OrganizationCoreWeaveOrganizationID and CreateRunFiles may fail.
`resume=` adds RunResumeStatus (required). Logging a wandb.Table or Image adds the
artifact chain (CreateArtifact, CreateArtifactManifest, CreateArtifactFiles,
CommitArtifact; wandb-core panics without them) plus PUTs to the returned URLs.
FAIL_OPS=<op,...> [FAIL_CODE=<status>] makes GraphQL ops fail; FAIL_FS=<status>
makes file_stream fail. Development tool: not used by the tests.
"""
import gzip, json, os, re, sys, threading, time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

LOG = open(sys.argv[2] if len(sys.argv) > 2 else "requests.jsonl", "a")
LK = threading.Lock()
RUNS = {}  # name -> {"history": n, "config": str, "summary": str, "tail": [...]}
PORT = int(sys.argv[1])
UNKNOWN = set()


def bucket(name, project="p", entity="stub"):
    r = RUNS.setdefault(name, {"history": 0, "config": "{}", "summary": "{}", "tail": [], "display": name})
    return {"id": "UnVuOjE=" , "name": name, "displayName": r["display"], "description": None, "config": r["config"],
            "sweepName": None, "project": {"id": "UHJvamVjdDox", "name": project, "entity": {"id": "RW50aXR5OjE=", "name": entity}},
            "historyLineCount": r["history"]}


def gql(op, v):
    if op == "Viewer":
        return {"viewer": {"id": "VXNlcjox", "entity": "stub", "username": "stub", "email": "stub@localhost", "flags": "{}",
                           "teams": {"edges": []}}}
    if op == "GetDefaultEntity":
        return {"viewer": {"id": "VXNlcjox", "entity": "stub"}}
    if op == "RunHistoryKeys":
        r = RUNS.get(v.get("name")) or {"tail": []}
        rows = [json.loads(x) for x in r["tail"]]
        keys = {k: {"typeCounts": [{"type": "number", "count": 1}]} for row in rows for k in row}
        return {"project": {"run": {"historyKeys": {"lastStep": len(rows) - 1, "keys": keys}}}}
    if op == "RunParquetHistory":
        r = RUNS.get(v.get("runName")) or {"tail": []}
        return {"project": {"run": {"parquetHistory": {"parquetUrls": [], "liveData": [json.loads(x) for x in r["tail"]]}}}}
    if op in ("Runs", "Run", "RunSampledHistory", "RunFullHistory"):
        def node(name):
            r = RUNS[name]
            return {"projectId": 1, "id": "UnVuOjE=", "tags": [], "name": name, "displayName": r["display"], "sweepName": None, "state": "finished",
                    "config": r["config"], "group": None, "jobType": None, "commit": None, "readOnly": False, "createdAt": "2026-10-30T00:00:00",
                    "heartbeatAt": "2026-10-30T00:00:00", "description": None, "notes": None, "systemMetrics": "{}", "summaryMetrics": r["summary"],
                    "historyLineCount": r["history"], "user": {"name": "stub", "username": "stub"}, "historyKeys": None,
                    "history": r["tail"], "sampledHistory": [[json.loads(x) for x in r["tail"]]]}
        if op == "Runs":
            return {"project": {"internalId": "1", "runCount": len(RUNS), "readOnly": False,
                                "runs": {"edges": [{"node": node(n), "cursor": n} for n in RUNS], "pageInfo": {"endCursor": None, "hasNextPage": False}}}}
        n = v.get("name")
        return {"project": {"run": node(n) if n in RUNS else None}}
    if op == "ServerFeaturesQuery":
        return {"serverInfo": {"features": []}}
    if op == "UpsertBucket":
        name = v.get("name") or v.get("id") or "run"
        r = RUNS.setdefault(name, {"history": 0, "config": "{}", "summary": "{}", "tail": [], "display": name})
        if v.get("config"): r["config"] = v["config"]
        if v.get("summaryMetrics"): r["summary"] = v["summaryMetrics"]
        if v.get("displayName"): r["display"] = v["displayName"]
        return {"upsertBucket": {"bucket": bucket(name, v.get("project") or "p", v.get("entity") or "stub"), "inserted": True}}
    if op == "RunResumeStatus":
        r = RUNS.get(v.get("name"))
        if r is None:
            return {"model": {"id": "UHJvamVjdDox", "name": v.get("project"), "entity": {"id": "RW50aXR5OjE=", "name": "stub"}, "bucket": None}}
        b = bucket(v["name"], v.get("project"))
        b.update({"summaryMetrics": r["summary"], "logLineCount": 0, "eventsLineCount": 0, "historyTail": json.dumps(r["tail"][-10:]),
                  "eventsTail": "[]", "tags": [], "notes": None, "wandbConfig": json.dumps({"t": None})})
        return {"model": {"id": "UHJvamVjdDox", "name": v.get("project"), "entity": {"id": "RW50aXR5OjE=", "name": "stub"}, "bucket": b}}
    if op == "CreateRunFiles":
        return {"createRunFiles": {"runID": "UnVuOjE=", "uploadHeaders": [],
                                   "files": [{"name": f, "uploadUrl": f"http://127.0.0.1:{PORT}/upload/{f}"} for f in v.get("files", [])]}}
    U = f"http://127.0.0.1:{PORT}/upload/"
    if op == "CreateArtifact":
        return {"createArtifact": {"artifact": {"id": "QXJ0aWZhY3Q6MQ==", "state": "PENDING", "artifactSequence": {"id": "U2VxOjE=", "latestArtifact": None}}}}
    if op == "CreateArtifactManifest":
        return {"createArtifactManifest": {"artifactManifest": {"id": "TWFuOjE=", "file": {"id": "RmlsZTox", "uploadUrl": U + "manifest.json", "uploadHeaders": []}}}}
    if op == "UpdateArtifactManifest":
        return {"updateArtifactManifest": {"artifactManifest": {"id": "TWFuOjE=", "file": {"id": "RmlsZTox", "uploadUrl": U + "manifest.json", "uploadHeaders": []}}}}
    if op == "CreateArtifactFiles":
        files = (v.get("input") or {}).get("artifactFiles") or []
        return {"createArtifactFiles": {"files": {"edges": [{"node": {"id": f"RjE{i}", "name": f.get("name"), "displayName": f.get("name"), "storagePath": "s/" + str(f.get("md5")), "uploadUrl": U + str(f.get("name")),
                 "uploadHeaders": [], "uploadMultipartUrls": None, "artifact": {"id": "QXJ0aWZhY3Q6MQ=="}}} for i, f in enumerate(files)]}}}
    if op == "CommitArtifact":
        return {"commitArtifact": {"artifact": {"id": "QXJ0aWZhY3Q6MQ==", "digest": "d"}}}
    if op == "UseArtifact":
        return {"useArtifact": {"artifact": {"id": "QXJ0aWZhY3Q6MQ=="}}}
    if op == "ArtifactType":
        return {"project": {"artifact": None}}
    UNKNOWN.add(op)
    return {}


class H(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, *a):
        pass

    def _body(self):
        n = int(self.headers.get("Content-Length") or 0)
        b = self.rfile.read(n) if n else b""
        if self.headers.get("Content-Encoding") == "gzip":
            b = gzip.decompress(b)
        return b

    def _send(self, code, obj):
        out = json.dumps(obj).encode()
        self.send_response(code)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(out)))
        self.end_headers()
        self.wfile.write(out)

    def _rec(self, body, resp=None):
        try:
            bj = json.loads(body)
        except Exception:
            bj = {"raw_len": len(body), "head": body[:200].decode("utf-8", "replace")}
        with LK:
            LOG.write(json.dumps({"t": time.time(), "m": self.command, "path": self.path, "host": self.headers.get("Host"),
                                  "auth": (self.headers.get("Authorization") or "")[:12], "ua": self.headers.get("User-Agent"),
                                  "body": bj, "resp": resp}) + "\n")
            LOG.flush()

    def do_POST(self):
        body = self._body()
        if self.path.startswith("/graphql"):
            q = json.loads(body)
            m = re.search(r"(query|mutation)\s+(\w+)", q.get("query", ""))
            op = q.get("operationName") or (m.group(2) if m else "?")
            if op in os.environ.get("FAIL_OPS", "").split(","):
                resp = {"errors": [{"message": "stub: " + op + " not supported"}], "data": None}
                self._rec(body, {"op": op, "resp": resp})
                return self._send(int(os.environ.get("FAIL_CODE", "200")), resp)
            data = gql(op, q.get("variables") or {})
            resp = {"data": data}
            self._rec(body, {"op": op, "resp": resp})
            return self._send(200, resp)
        m = re.match(r"/files/([^/]+)/([^/]+)/([^/]+)/file_stream", self.path)
        if m and os.environ.get("FAIL_FS"):
            self._rec(body)
            return self._send(int(os.environ["FAIL_FS"]), {"error": "stub"})
        if m:
            b = json.loads(body)
            hist = (b.get("files") or {}).get("wandb-history.jsonl")
            if hist:
                r = RUNS.setdefault(m.group(3), {"history": 0, "config": "{}", "summary": "{}", "tail": [], "display": m.group(3)})
                r["history"] = hist["offset"] + len(hist["content"])
                r["tail"] += hist["content"]
            self._rec(body)
            return self._send(200, {"exitcode": None, "limits": {}})
        self._rec(body)
        self._send(200, {})

    def do_PUT(self):
        body = self._body()
        self._rec(body)
        self.send_response(200)
        self.send_header("Content-Length", "0")
        self.end_headers()

    def do_GET(self):
        self._rec(b"")
        self._send(200, {})


if __name__ == "__main__":
    srv = ThreadingHTTPServer(("127.0.0.1", PORT), H)
    try:
        srv.serve_forever()
    finally:
        print("unknown ops:", UNKNOWN, file=sys.stderr)
