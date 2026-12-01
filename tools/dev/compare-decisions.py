#!/usr/bin/env python3
# 📡 Trading signals: https://194-242-56-10.sslip.io/m/gh
# SPDX-License-Identifier: GPL-3.0-or-later
# Copyright (C) 2026 Quarkboy
"""Compare two EVIL_DECISION_TRACE streams in order. Exit 1 at the first difference."""
import argparse
from collections import deque
from itertools import islice, zip_longest
import json
import sys


def events(path, commands_only):
    with open(path, encoding="utf-8") as stream:
        for number, line in enumerate(stream, 1):
            try:
                event = json.loads(line)
                if not isinstance(event, dict) or not {"tic", "seat", "kind", "data"} <= event.keys():
                    raise ValueError("expected a decision trace event")
            except ValueError as err:
                raise ValueError(f"{path}:{number}: {err}") from err
            if not commands_only or event["kind"] in {"cmd", "start", "restart", "reborn"}:
                yield event


def show(side, event):
    print(f"{side} {json.dumps(event, ensure_ascii=False) if event is not None else '<end>'}")


def compare(left, right):
    previous = deque(maxlen=2)
    count = 0
    for count, (a, b) in enumerate(zip_longest(left, right), 1):
        # Python equates False with 0, including deep inside a wire payload.
        if json.dumps(a, sort_keys=True) != json.dumps(b, sort_keys=True):
            print(f"First difference at record {count}")
            for event in previous:
                show("  ", event)
            for side, event, stream in [("A", a, left), ("B", b, right)]:
                show(side + ">", event)
                for following in islice(stream, 2):
                    show(side + " ", following)
            return 1
        previous.append(a)
    if not count:
        raise ValueError("no records to compare")
    print(f"All {count} records match.")
    return 0


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("before")
    parser.add_argument("after")
    parser.add_argument("--commands", action="store_true", help="compare only game commands, starts, restarts and co-op rebirths")
    args = parser.parse_args()
    try:
        sys.exit(compare(events(args.before, args.commands), events(args.after, args.commands)))
    except (OSError, ValueError) as error:
        parser.exit(2, f"{error}\n")
