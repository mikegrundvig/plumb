#!/usr/bin/env python3
"""The regression gate for a batch run: one run's results against another's,
by rules written down here so a run ends in a verdict, not a judgement call
("tie noise or a loss?" was asked of every run by hand until 2026-12-02).

    eval_compare.py base.txt head.txt

Each file holds one line per board as the batch run writes them:
  "ok    name: ..." / "FAIL  name: ..."     the author's own boards (must pass)
  "genNNNN   12.3 s  COMPLETE: ..."         generated boards, KiCad's verdict

FAIL (exit 1), any of:
  - one of the author's own boards that passed now fails or is missing;
  - a board has rule violations where it had none (or more of them);
  - two or more fewer generated boards complete;
  - fewer complete and more connections left unconnected in all.
WARN (exit 0), any of:
  - one fewer complete with no more unconnected in all: the tie band (the
    router's equal-cost choices fall differently after any change; one board
    swapping is within it, and the boards are named to look at);
  - a pour in pieces on a board where it was whole;
  - the median board more than a quarter slower (timing follows the machine:
    never a failure, but said).
PASS otherwise. Boards gained and lost are always listed.
"""
import re
import sys


def read(path):
    own, gen = {}, {}
    for line in open(path, encoding="utf-8"):
        m = re.match(r"^(ok|FAIL)\s+([\w.-]+):", line)
        if m:
            own[m.group(2)] = m.group(1) == "ok"
            continue
        m = re.match(r"^(gen\d+)\s+([\d.]+) s\s+(.*)", line)
        if m:
            text = m.group(3)
            n = lambda pat: int(re.search(pat, text).group(1)) if re.search(pat, text) else 0
            gen[m.group(1)] = {"complete": text.startswith("COMPLETE"), "seconds": float(m.group(2)),
                               "unconnected": n(r"(\d+) unconnected"), "violations": n(r"(\d+) violation"),
                               "split": "in pieces" in text}
    return own, gen


def main():
    (own0, gen0), (own1, gen1) = read(sys.argv[1]), read(sys.argv[2])
    fail, warn, note = [], [], []
    for name, ok in sorted(own0.items()):
        if ok and not own1.get(name, False):
            fail.append("own board %s %s" % (name, "fails" if name in own1 else "is missing"))
    both = sorted(set(gen0) & set(gen1))
    missing = sorted(set(gen0) - set(gen1))
    if missing:
        fail.append("%d generated boards missing from the new run (%s)" % (len(missing), ", ".join(missing[:5])))
    lost = [b for b in both if gen0[b]["complete"] and not gen1[b]["complete"]]
    gained = [b for b in both if not gen0[b]["complete"] and gen1[b]["complete"]]
    worse_rules = [b for b in both if gen1[b]["violations"] > gen0[b]["violations"]]
    if worse_rules:
        fail.append("rule violations where there were fewer: " + ", ".join("%s (%d, was %d)" % (b, gen1[b]["violations"], gen0[b]["violations"]) for b in worse_rules))
    c0, c1 = sum(gen0[b]["complete"] for b in both), sum(gen1[b]["complete"] for b in both)
    u0, u1 = sum(gen0[b]["unconnected"] for b in both), sum(gen1[b]["unconnected"] for b in both)
    if c1 <= c0 - 2:
        fail.append("%d fewer boards complete (%d, was %d)" % (c0 - c1, c1, c0))
    elif c1 < c0 and u1 > u0:
        fail.append("fewer complete (%d, was %d) and more unconnected in all (%d, was %d)" % (c1, c0, u1, u0))
    elif c1 < c0:
        warn.append("one fewer complete (%d, was %d) with no more unconnected in all (%d, was %d): the tie band" % (c1, c0, u1, u0))
    elif lost:
        warn.append("as many complete, but not the same boards: the tie band")
    split = [b for b in both if gen1[b]["split"] and not gen0[b]["split"]]
    if split:
        warn.append("a pour in pieces where it was whole: " + ", ".join(split))
    ratios = sorted(gen1[b]["seconds"] / gen0[b]["seconds"] for b in both if gen0[b]["seconds"] > 0)
    if ratios and ratios[len(ratios) // 2] > 1.25:
        warn.append("time: the median board takes %.2f times as long (timing follows the machine)" % ratios[len(ratios) // 2])
    if lost:
        note.append("lost: " + ", ".join(lost))
    if gained:
        note.append("gained: " + ", ".join(gained))
    verdict = "FAIL" if fail else "WARN" if warn else "PASS"
    print("%s: %d of %d generated boards complete (was %d), %d unconnected in all (was %d), %d of %d own boards pass" % (
        verdict, c1, len(both), c0, u1, u0, sum(own1.get(n, False) for n in own0), len(own0)))
    for line in fail + warn + note:
        print("  " + line)
    sys.exit(1 if fail else 0)


main()
