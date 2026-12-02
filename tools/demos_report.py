#!/usr/bin/env python3
"""The demo survey as a table, judged against the boards as shipped:
   demos_report.py [target/demos]

For each board demos.sh has run, and each router, KiCad's DRC report after
routing is set against its report for the board as shipped. A violation the
shipped board also has (same kind, same items) is the design's own: routing
is not to blame for it. A router's result is:
  clean    nothing unconnected and no violation the shipped board lacks
  short    something left unconnected (the count, and on which nets)
  broke    routing added violations (by kind)
  -        it did not route (out of time, refused, crashed: see results.txt)
and, for our router, how much of its differential pairs' routed length runs
side by side (the median over pairs with copper, from route.log).
"""
import os
import re
import sys
from collections import Counter

work = sys.argv[1] if len(sys.argv) > 1 else os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "target", "demos")


def violations(path):
    """(kind, the items' descriptions without positions) for every entry,
    and the nets of the unconnected ones."""
    if not os.path.exists(path):
        return None, None
    found, nets = [], Counter()
    for block in re.split(r"\n(?=\[)", open(path, encoding="utf-8").read()):
        m = re.match(r"\[(\w+)\]", block)
        if not m or m.group(1).startswith("lib_footprint"):
            continue
        items = tuple(sorted(re.sub(r"\s+", " ", i).strip() for i in re.findall(r"@\([^)]*\): (.*)", block)))
        found.append((m.group(1), items))
        if m.group(1) == "unconnected_items":
            for i in items:
                n = re.search(r"\[([^\]]+)\]", i)
                if n:
                    nets[n.group(1)] += 1
    return found, nets


def verdict(after, shipped):
    if after is None or after[0] is None:
        return "-", ""
    found, nets = after
    own = Counter(shipped[0] or [])
    added = Counter()
    for v in found:
        if own[v] > 0:
            own[v] -= 1
        else:
            added[v[0]] += 1
    unconnected = added.pop("unconnected_items", 0)
    kept = sum(1 for v in found) - sum(added.values()) - unconnected
    notes = []
    if kept:
        notes.append("%d the design's own" % kept)
    if unconnected:
        top = ", ".join("%s %d" % (n, c) for n, c in nets.most_common(3))
        return "short", "%d unconnected (%s)%s" % (unconnected, top, "; " + "; ".join(notes) if notes else "")
    if added:
        return "broke", ", ".join("%d %s" % (c, k) for k, c in added.most_common()) + ("; " + "; ".join(notes) if notes else "")
    return "clean", "; ".join(notes)


def coupling(log):
    """Median share of pair length run side by side, over pairs with copper."""
    if not os.path.exists(log):
        return ""
    vals = []
    for line in open(log, encoding="utf-8", errors="replace"):
        m = re.search(r"pair .* (\d+) % side by side, ([\d.]+) mm apart", line)
        if m and not (m.group(1) == "0" and float(m.group(2)) < 0.02):
            vals.append(int(m.group(1)))
    if not vals:
        return ""
    vals.sort()
    return "%d pairs %d%%" % (len(vals), vals[len(vals) // 2])


rows = []
for name in sorted(os.listdir(work)):
    d = os.path.join(work, name)
    if not os.path.isdir(d) or not os.path.exists(os.path.join(d, "shipped.drc.txt")):
        continue
    shipped = violations(os.path.join(d, "shipped.drc.txt"))
    ours = violations(os.path.join(d, name + ".drc.txt")) if os.path.exists(os.path.join(d, "route.log")) else (None, None)
    fr = violations(os.path.join(d, "fr.drc.txt"))
    rows.append((name, verdict(ours, shipped), verdict(fr, shipped), coupling(os.path.join(d, "route.log"))))

width = max(len(r[0]) for r in rows) if rows else 10
print("%-*s  %-6s %-45s %-13s %-6s %s" % (width, "board", "ours", "", "pairs (ours)", "Freerouting", ""))
for name, (a, an), (b, bn), pairs in rows:
    print("%-*s  %-6s %-45s %-13s %-6s %s" % (width, name, a, an[:45], pairs, b, bn[:60]))
