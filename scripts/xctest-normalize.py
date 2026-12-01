#!/usr/bin/env python3
"""Normalize xctest's output (stdin) for comparison between the real
Simulator and Sable (tests/kernel.rs, scripts/real-runtime.sh): keep the test
suite, test case, summary and failure lines; drop dates, durations and the
directory a failure's source path was resolved against."""
import re
import sys

KEEP = re.compile(r"^(Test Suite |Test Case |\t Executed |.*: error: )")
for line in sys.stdin.read().splitlines():
    if not KEEP.match(line):
        continue
    line = re.sub(r" at \d{4}-\d\d-\d\d \d\d:\d\d:\d\d\.\d+\.$", ".", line)
    line = re.sub(r"\(\d+\.\d+ seconds\)", "(T seconds)", line)
    line = re.sub(r" in \d+\.\d+ \(\d+\.\d+\) seconds$", " in T seconds", line)
    line = re.sub(r"^\S*/(KernelTests\.m:\d+: error:)", r"\1", line)
    print(line)
