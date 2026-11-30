#!/usr/bin/env python3
"""richout — render structured command output as a table. Press Ctrl-A t after a
command whose output is JSON or aligned columns.

A "block renderer": it watches `command_end`, keeps the last block's output,
classifies it (JSON object/array, or whitespace-aligned columns), and asks the
host to draw a table via `host/showTable` — or a text panel for nested JSON.
Detection/parsing is *policy* and lives here; the table-drawing primitive lives
in core. Built on the jetem_plugin SDK.

Enable via ~/.config/jetem/plugins.toml:
    [[plugin]]
    command = "python3 /abs/path/to/examples/plugins/richout.py"
"""
import json
import os
import re
import sys

# Make the SDK importable whether run from the repo or elsewhere.
sys.path.insert(0, os.path.join(os.path.dirname(__file__), "..", "..", "sdk"))
from jetem_plugin import Plugin  # noqa: E402

MAX_ROWS = 200  # cap so a huge output can't build an enormous table

plug = Plugin("richout")
_last_output = ""


@plug.on_event("command_end")
def _remember(params):
    global _last_output
    _last_output = params.get("output", "") or ""


@plug.command("rich.render", title="Render output as a table", keys="prefix t")
def render():
    text = _last_output.strip()
    if not text:
        plug.notify("nothing to render yet")
    elif not (_try_json(text) or _try_table(text)):
        plug.notify("last output isn't structured (need JSON or aligned columns)")


def _try_json(text):
    """A list of flat objects -> a table; a flat object -> key/value table;
    anything nested -> a foldable tree."""
    if text[0] not in "{[":
        return False
    try:
        data = json.loads(text)
    except (ValueError, TypeError):
        return False
    flat = (lambda v: not isinstance(v, (dict, list)))
    if isinstance(data, list) and data and all(isinstance(d, dict) for d in data):
        cols = []
        for d in data:
            for k in d:
                if k not in cols:
                    cols.append(k)
        rows = [[_scalar(d.get(c, "")) for c in cols] for d in data[:MAX_ROWS]]
        plug.show_table("📦 JSON", cols, rows)
    elif isinstance(data, dict) and all(flat(v) for v in data.values()):
        rows = [[k, _scalar(v)] for k, v in list(data.items())[:MAX_ROWS]]
        plug.show_table("📦 JSON", ["key", "value"], rows)
    else:
        plug.show_tree("📦 JSON", _json_node("(root)", data))
    return True


def _json_node(label, value):
    """Build a foldable-tree node ({label, children?}) from a JSON value. Dicts and
    lists become parents; scalars become `label: value` leaves."""
    if isinstance(value, dict):
        return {"label": label, "children": [_json_node(str(k), v) for k, v in value.items()]}
    if isinstance(value, list):
        return {"label": label, "children": [_json_node(f"[{i}]", v) for i, v in enumerate(value)]}
    return {"label": f"{label}: {_scalar(value)}"}


def _try_table(text):
    """Aligned columns (df, ps, docker ps, kubectl get, …) -> a table."""
    parsed = parse_columns(text)
    if parsed is None:
        return False
    headers, rows = parsed
    plug.show_table("▦ table", headers, rows[:MAX_ROWS])
    return True


def parse_columns(text):
    """Split column-aligned output into (headers, rows), or None if it isn't.

    Tools like `df`, `ps` and `free` lay their output on a character grid, and
    their headers often separate columns with a *single* space ("Used Avail
    Use%"), so splitting lines on runs of spaces can't work. Instead:

    1. **The header proposes the boundaries.** Each gap between two header
       words may be a column boundary; within the gap we pick the position the
       fewest data rows "cross" (have a non-space at). It's a real boundary if
       at most a third of the rows cross it. Not zero: `ps` lets a too-wide
       value (a 7-digit VSZ) overflow its column and shift the rest of that
       row, so a minority of rows legitimately cross real boundaries.
    2. **Words, not slices.** Each word of a row goes to the column whose
       header it sits under (else the column it overlaps most), so a shifted
       row still lands in the right cells, and spaces inside a cell
       ("/sbin/init splash") are kept.
    3. **Clean-up.** A column no row ever uses was a space *inside* a header
       ("Mounted on" when every path is short): fold it back into its
       neighbour. Data left of the first header word (`free`'s "Mem:") gets an
       unnamed first column.
    """
    lines = []
    for raw in text.expandtabs().splitlines():
        line = raw.rstrip()
        # Skip blank lines and zsh's partial-line marker: when output doesn't
        # end in a newline, zsh prints `%` + padding, which gets captured into
        # the command block along with the real output.
        if line and line != "%":
            lines.append(line)
    if len(lines) < 2:
        return None
    header, data = lines[0], lines[1:]
    words = [m.span() for m in re.finditer(r"\S+", header)]

    def crossing(i):
        return sum(1 for l in data if i < len(l) and l[i] != " ")

    bounds = []
    # An unnamed leading column: a fully blank position left of the first
    # header word with row text before it (`free`'s "Mem:" / "Swap:").
    lead = [p for p in range(1, words[0][0])
            if crossing(p) == 0 and any(l[:p].strip() for l in data)]
    if lead:
        bounds.append(lead[-1])
    for (_, end), (nxt, _) in zip(words, words[1:]):
        gap = range(end, nxt)
        best = min(gap, key=crossing)
        if crossing(best) * 3 <= len(data):
            bounds.append(best)
    cols = list(zip([0] + bounds, bounds + [10**9]))
    if len(cols) < 2:
        return None

    def extent(a, b):
        """[first, last+1) of the header text within a column, or None."""
        seg = header[a:b]
        if not seg.strip():
            return None
        lpad = len(seg) - len(seg.lstrip())
        return (a + lpad, a + len(seg.rstrip()))

    exts = [extent(a, b) for a, b in cols]

    def overlap(x, y, span):
        return 0 if span is None else max(0, min(y, span[1]) - max(x, span[0]))

    def cells(line):
        out = [[] for _ in cols]
        for m in re.finditer(r"\S+", line):
            x, y = m.span()
            k = max(range(len(cols)),
                    key=lambda k: (overlap(x, y, exts[k]), overlap(x, y, cols[k])))
            out[k].append(m.group())
        return out

    rows = [cells(l) for l in data]
    heads = [header[a:b].strip() for a, b in cols]

    # Fold never-used columns into their left neighbour (or right, if first).
    # Either way the next column to check slides into index `k`.
    k = 0
    while k < len(heads):
        if len(heads) > 1 and not any(r[k] for r in rows):
            j = k - 1 if k > 0 else k + 1
            pair = (heads[j], heads[k]) if j < k else (heads[k], heads[j])
            heads[j] = " ".join(h for h in pair if h)
            del heads[k]
            for r in rows:
                del r[k]
        else:
            k += 1
    if len(heads) < 2:
        return None
    return heads, [[" ".join(c) for c in r] for r in rows]


def _scalar(v):
    """Render one JSON value as a single table cell."""
    if isinstance(v, str):
        return v
    if v is None:
        return ""
    if isinstance(v, (dict, list)):
        return json.dumps(v)
    return str(v)


if __name__ == "__main__":
    plug.run()
