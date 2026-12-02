#!/usr/bin/env python3
"""Count, in a KiCad DRC text report, the violations raised by the test
rules (named r, r1 .. r9, and thermal pads short of spokes) and the
unconnected items. Prints the two
numbers. Used by rules.sh."""
import re
import sys

ours = unconnected = 0
for block in re.split(r"\n(?=\[)", open(sys.argv[1]).read()):
    # a starved thermal names no rule
    if re.search(r"Rule: r[0-9]?;", block) or block.startswith("[starved_thermal]"):
        ours += 1
    if block.startswith("[unconnected_items]"):
        unconnected += 1
print(ours, unconnected)
