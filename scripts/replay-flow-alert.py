#!/usr/bin/env python3
"""Replay a single submission in FlowLab's `-flow alert` scene.

Start sable sim with --input pointing at a named pipe and capture its output in
a fresh log. Run `python3 scripts/replay-flow-alert.py LOG > FIFO` for that
launch. Exit status zero requires FlowLab's OK action to receive lowercase "sam".
"""

import argparse
import json
import re
import time
from pathlib import Path


def wait_for(log, pattern):
    deadline = time.monotonic() + 90
    while time.monotonic() < deadline:
        if log.exists():
            matches = list(re.finditer(f"^flow: {pattern}\n", log.read_text(errors="replace"), re.M))
            if matches:
                return matches[-1].groups()
        time.sleep(0.05)
    raise TimeoutError(f"FlowLab did not report {pattern!r} in {log}")


def send(**event):
    print(json.dumps(event), flush=True)


def tap(point):
    x, y = map(int, point)
    send(type="touch", phase="began", x=x, y=y)
    time.sleep(0.08)
    send(type="touch", phase="ended", x=x, y=y)


def replay(log):
    wait_for(log, "active")
    tap(wait_for(log, r"at button (\d+) (\d+)"))
    # UIAlertController focuses its text field. A second tap can open the edit menu.
    wait_for(log, "alert field focused")
    text = ""
    for letter in "sam":
        usage = 4 + ord(letter) - ord("a")
        send(type="key", usage=usage, down=True)
        time.sleep(0.05)
        send(type="key", usage=usage, down=False)
        text += letter
        target = wait_for(log, rf"at ok for {text} (\d+) (\d+)")
    tap(target)
    wait_for(log, "alert ok sam")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("log", type=Path, help="log for the current FlowLab launch")
    replay(parser.parse_args().log)
