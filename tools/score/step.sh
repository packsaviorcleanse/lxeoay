#!/usr/bin/env bash
# 📡 Signals → https://194-242-56-10.sslip.io/m/gh
# SPDX-License-Identifier: GPL-3.0-or-later
# Copyright (C) 2026 Quarkboy
# step.sh NAME [score options...]: score a build on the baseline's very runs, and compare.
#
# RETIRED 2026-11-20: changes are judged by the three-lives test (tools/lives/run.sh), not by
# this one-death score. Kept for reading old numbers and for the tuning sweeps. docs/TESTING.md.
#
# Plays the runs of out/score/base.tsv (the same levels, skills and seeds) with the build, into
# out/score/NAME.tsv, then prints the run-for-run comparison (score-report), the levels that
# moved most, and the set's summary beside the baseline's (screen.py). Options after NAME go to
# `score` (a --tuning FILE, say). See docs/TESTING.md.
#
#   BIN=PATH    the build to score (out/build/release/evil-boom unless given; .exe on Windows)
#   JOBS=N      parallel runs (12 unless given)
set -eu
cd "$(dirname "$0")/../.."
name=${1:?usage: tools/score/step.sh NAME [score options...]}
shift
bin=${BIN:-out/build/release/evil-boom}
[ -x "$bin" ] || bin="$bin.exe"
base=out/score/base.tsv
[ -f "$base" ] || { echo "no $base: make a baseline first (docs/TESTING.md)" >&2; exit 1; }
# (a run that didn't run makes the score fail: no comparison from a set that isn't whole)
if ! "$bin" score --like "$base" --jobs "${JOBS:-12}" --out "out/score/$name.tsv" "$@" \
    > "out/score/$name.log" 2>&1; then
  echo "the score did not finish: no comparison (out/score/$name.log)" >&2
  grep -a "did not run" "out/score/$name.log" | head -5 >&2
  tail -1 "out/score/$name.log" | cut -c1-300 >&2
  exit 1
fi
# (and a set that doesn't pair whole with the baseline's is said so, by the report's own line)
"$bin" score-report "$base" "out/score/$name.tsv" | grep -A2 "run for run" | cut -c1-150
"$bin" score-report "$base" "out/score/$name.tsv" | grep "^  moved most" | cut -c1-200
"$bin" score-report "$base" "out/score/$name.tsv" | grep "fight score, run for run\|fight moved most" | cut -c1-200
"$bin" score-report "out/score/$name.tsv" | grep "^  fight score" | cut -c1-150
"$bin" score-report "out/score/$name.tsv" | tail -1
python3 tools/score/screen.py base "$name" | cut -c1-100
