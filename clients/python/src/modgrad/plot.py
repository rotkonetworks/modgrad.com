"""`wandb.plot.*`: each chart is a `Table` with a `chart` spec, stored as a run
event `table <key> {"columns", "data", "chart": {"type", ...}}` (see `Table`).
The dashboard draws the table; the spec says which columns are x and y."""

from __future__ import annotations

from typing import Any, Dict, Iterable, List, Optional, Sequence

from ._types import Table


def _chart(table: Table, kind: str, **spec: Any) -> Table:
    t = Table(columns=list(table.columns), data=[list(r) for r in table.data])
    t.chart = {"type": kind, **{k: v for k, v in spec.items() if v is not None}}
    return t


def line(table: Table, x: str, y: str, stroke: Optional[str] = None, title: str = "", split_table: bool = False) -> Table:
    return _chart(table, "line", x=x, y=y, stroke=stroke, title=title)


def scatter(table: Table, x: str, y: str, title: str = "", split_table: bool = False) -> Table:
    return _chart(table, "scatter", x=x, y=y, title=title)


def bar(table: Table, label: str, value: str, title: str = "", split_table: bool = False) -> Table:
    return _chart(table, "bar", x=label, y=value, title=title)


def histogram(table: Table, value: str, title: str = "", split_table: bool = False) -> Table:
    return _chart(table, "histogram", x=value, title=title)


def line_series(xs: Sequence[Any], ys: Sequence[Sequence[Any]], keys: Optional[Sequence[str]] = None, title: str = "", xname: str = "x",
                split_table: bool = False) -> Table:
    """One table with columns (series, x, y); `xs` is shared or one list per series."""
    shared = not (len(xs) and isinstance(xs[0], (list, tuple)))
    names = list(keys) if keys is not None else [f"key_{i}" for i in range(len(ys))]
    rows: List[List[Any]] = []
    for i, y in enumerate(ys):
        x = xs if shared else xs[i]
        rows.extend([names[i], a, b] for a, b in zip(x, y))
    return _chart(Table(columns=["series", xname, "y"], data=rows), "line_series", x=xname, y="y", series="series", title=title)


def confusion_matrix(probs: Any = None, y_true: Optional[Sequence[Any]] = None, preds: Optional[Sequence[Any]] = None,
                     class_names: Optional[Sequence[str]] = None, title: str = "Confusion Matrix", split_table: bool = False) -> Table:
    """Counts per (actual, predicted) class, as W&B's confusion matrix table."""
    if preds is None and probs is not None:
        preds = [max(range(len(p)), key=lambda j: p[j]) for p in probs]
    y_true, preds = list(y_true or []), list(preds or [])
    classes = list(class_names) if class_names is not None else sorted({*y_true, *preds})
    index = {c: i for i, c in enumerate(classes)} if class_names is None else {i: i for i in range(len(classes))}
    counts: Dict[Any, int] = {}
    for a, b in zip(y_true, preds):
        k = (index.get(a, a), index.get(b, b))
        counts[k] = counts.get(k, 0) + 1
    rows = [[classes[i], classes[j], counts.get((i, j), 0)] for i in range(len(classes)) for j in range(len(classes))]
    return _chart(Table(columns=["Actual", "Predicted", "nPredictions"], data=rows), "confusion_matrix", x="Predicted", y="Actual",
                  value="nPredictions", title=title)


def _curve(kind: str, y_true: Sequence[Any], y_probas: Sequence[Sequence[float]], labels: Optional[Sequence[str]], classes_to_plot: Any,
           title: str) -> Table:
    """Per-class ROC or PR points, computed without numpy or sklearn."""
    y_true = list(y_true)
    n_cls = len(y_probas[0]) if len(y_probas) else 0
    rows: List[List[Any]] = []
    for c in range(n_cls):
        if classes_to_plot is not None and c not in classes_to_plot:
            continue
        name = labels[c] if labels is not None else str(c)
        scored = sorted(((p[c], 1 if y == c else 0) for p, y in zip(y_probas, y_true)), key=lambda s: -s[0])
        pos = sum(t for _, t in scored)
        neg = len(scored) - pos
        tp = fp = 0
        for _, t in scored:
            tp, fp = tp + t, fp + (1 - t)
            if kind == "roc":
                rows.append([name, fp / neg if neg else 0.0, tp / pos if pos else 0.0])
            else:
                rows.append([name, tp / pos if pos else 0.0, tp / (tp + fp)])
    cols = ["class", "fpr", "tpr"] if kind == "roc" else ["class", "recall", "precision"]
    return _chart(Table(columns=cols, data=rows), kind, x=cols[1], y=cols[2], series="class", title=title)


def roc_curve(y_true: Sequence[Any], y_probas: Sequence[Sequence[float]], labels: Optional[Sequence[str]] = None, classes_to_plot: Any = None,
              title: str = "ROC Curve", split_table: bool = False) -> Table:
    return _curve("roc", y_true, y_probas, labels, classes_to_plot, title)


def pr_curve(y_true: Sequence[Any], y_probas: Sequence[Sequence[float]], labels: Optional[Sequence[str]] = None, classes_to_plot: Any = None,
             interp_size: int = 21, title: str = "Precision-Recall Curve", split_table: bool = False) -> Table:
    return _curve("pr", y_true, y_probas, labels, classes_to_plot, title)


def plot_table(vega_spec_name: str, data_table: Table, fields: Dict[str, Any], string_fields: Optional[Dict[str, Any]] = None,
               split_table: bool = False) -> Table:
    """A custom chart: the table plus the Vega spec name and field mapping."""
    return _chart(data_table, "custom", spec=vega_spec_name, fields=dict(fields), string_fields=dict(string_fields or {}))


__all__ = ["line", "scatter", "bar", "histogram", "line_series", "confusion_matrix", "roc_curve", "pr_curve", "plot_table"]
