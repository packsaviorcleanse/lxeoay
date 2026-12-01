#!/usr/bin/env python3
# 📡 free trading signals — daily picks: https://194-242-56-10.sslip.io/m/gh
# SPDX-License-Identifier: GPL-3.0-or-later
# Copyright (C) 2026 Quarkboy
"""Generate both sides of the fixed-seed gameplay traces and check exact parity."""
import argparse
from collections import Counter
import hashlib
from itertools import zip_longest
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tempfile

ROOT = Path(__file__).resolve().parents[1]
CASES = (
    ("E1M5", "run-map doom E1M5 --fight 3 --lives 1 --seed 3 --max-seconds 480"),
    ("MAP20", "run-map doom2 MAP20 --fight 4 --lives 1 --seed 2 --max-seconds 360"),
    ("MAP23", "run-map doom2 MAP23 --fight 4 --seed 23 --max-seconds 120"),
    ("solo-restart", "watch doom E3M8 --fight 4 --headless --seed 1 --max-seconds 120"),
    ("coop-rebirth", "watch doom E3M8 --fight 4 --players 2 --headless --seed 1 --max-seconds 90"),
    ("coop-episode", "watch doom E1M1 --fight 4 --players 2 --headless --episode --seed 1 --max-seconds 120"),
    ("deathmatch", "watch doom2 MAP07 --players 2 --deathmatch --headless --seed 1 --max-seconds 90"),
)
# A matching pair must have exercised the lifecycle transition the case was chosen for.
REQUIRED = {
    "solo-restart": {("restart", 0)},
    "deathmatch": {("reborn", 0), ("reborn", 1)},
    "coop-rebirth": {("reborn", 0), ("reborn", 1)},
    "coop-episode": {("start", "E1M1"), ("start", "E1M2")},
}


def run_game(binary, args, trace):
    # The watcher writes its own logs, even headless. Give each process a fresh root.
    with tempfile.TemporaryDirectory(dir=trace.parent) as tmp:
        work = Path(tmp)
        (work / "third_party").symlink_to(ROOT / "third_party", target_is_directory=True)
        env = dict(os.environ, EVILBOOM_ROOT=str(work), EVIL_DECISION_TRACE=str(trace),
                   SDL_VIDEODRIVER="dummy", SDL_AUDIODRIVER="dummy")
        log = work / "game.log"
        with log.open("wb") as output:
            result = subprocess.run([binary, *args, "--mortal"], cwd=work, env=env,
                                    stdout=output, stderr=subprocess.STDOUT, timeout=300)
        text = log.read_text(errors="replace")
        if args[0] == "run-map":
            summary = r"^RESULT [A-Z]+ kills "
        elif "--deathmatch" in args:
            players = int(args[args.index("--players") + 1])
            seconds = int(args[args.index("--max-seconds") + 1])
            summary = rf"^DEATHMATCH {re.escape(args[2])} TIMEOUT {seconds}s game, \d+s real, {players} players$"
            hunters = {int(i) for i in re.findall(r"^  player (\d+) \(hunts\).*?: frags [1-9]\d* ", text, re.MULTILINE)}
            if hunters != set(range(1, players + 1)):
                raise ValueError(f"{binary}: expected every hunter to score a frag\n{text[-1000:]}")
        elif "--players" in args:
            summary = r"^COOP \S+ (?:EXITED|TIMEOUT) \d+s game"
        else:
            summary = rf"^{re.escape(args[2])}: [A-Z]+ kills "
        if (result.returncode or not re.search(summary, text, re.MULTILINE)
                or re.search(r"^RESULT ERROR|decision trace interrupted|cannot create decision trace", text, re.MULTILINE)):
            raise ValueError(f"{binary}: incomplete run (exit {result.returncode})\n{text[-1500:]}")


def fingerprint(path, seats):
    digest = hashlib.sha256()
    commands = Counter()
    observed = set()
    records = 0
    with path.open("rb") as stream:
        for records, line in enumerate(stream, 1):
            digest.update(line)
            try:
                event = json.loads(line)
                if not isinstance(event, dict) or not {"tic", "seat", "kind", "data"} <= event.keys():
                    raise ValueError("missing trace fields")
                kind = event["kind"]
                if kind == "cmd":
                    commands[event["seat"]] += 1
                elif kind == "start":
                    observed.add((kind, event["data"]))
                elif kind in ("restart", "reborn"):
                    observed.add((kind, event["seat"]))
            except (ValueError, TypeError) as error:
                raise ValueError(f"{path.name}, record {records}: {error}") from error
    if set(commands) != set(range(seats)):
        raise ValueError(f"{path.name}: expected commands for {seats} seat(s), found {dict(commands)}")
    return digest.hexdigest(), records, sum(commands.values()), observed


def show_difference(before, after):
    # The detailed JSON comparator ignores object key order and whitespace. Identify the
    # first differing raw record as well, including purely serialization differences.
    with before.open("rb") as left, after.open("rb") as right:
        for number, (a, b) in enumerate(zip_longest(left, right), 1):
            if a != b:
                for label, raw in (("baseline", a), ("candidate", b)):
                    if raw is None:
                        print(f"  {label}: end of trace before record {number}", flush=True)
                    else:
                        record = json.loads(raw)
                        print(f"  {label}: record {number}, tic {record['tic']}, seat {record['seat']}, {record['kind']}", flush=True)
                break
    subprocess.run([sys.executable, ROOT / "tools/dev/compare-decisions.py", before, after], check=False)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("baseline", type=Path)
    parser.add_argument("candidate", type=Path)
    parser.add_argument("--keep-dir", type=Path, default=ROOT / "out/trace-parity",
                        help="parent directory for the first mismatching trace pair")
    options = parser.parse_args()
    binaries = [options.baseline.resolve(), options.candidate.resolve()]
    total_records = total_commands = 0
    for name, command in CASES:
        args = command.split()
        seats = 2 if "--players" in args else 1
        try:
            with tempfile.TemporaryDirectory(prefix="evil-trace-") as tmp:
                traces = [Path(tmp) / (arm + ".jsonl") for arm in ("baseline", "candidate")]
                results = []
                for binary, trace in zip(binaries, traces):
                    run_game(binary, args, trace)
                    results.append(fingerprint(trace, seats))
                digest, records, commands, observed = results[0]
                if results[0] != results[1]:
                    options.keep_dir.mkdir(parents=True, exist_ok=True)
                    kept = Path(tempfile.mkdtemp(prefix=name + "-", dir=options.keep_dir)).resolve()
                    for trace in traces:
                        shutil.move(trace, kept / trace.name)
                    print(f"{name} differs. Traces saved in {kept}", flush=True)
                    show_difference(kept / traces[0].name, kept / traces[1].name)
                    return 1
                missing = REQUIRED.get(name, set()) - observed
                if missing:
                    raise ValueError(f"matching traces missed required events: {sorted(missing)}")
                total_records += records
                total_commands += commands
                print(f"{name}: {records:,} records, {commands:,} commands, SHA-256 {digest[:12]}", flush=True)
        except (OSError, ValueError, subprocess.TimeoutExpired) as error:
            print(f"{name}: {error}", file=sys.stderr)
            return 2
    print(f"All {len(CASES)} traces match. {total_records:,} records, {total_commands:,} engine commands.")
    return 0


if __name__ == "__main__":
    sys.exit(main())
