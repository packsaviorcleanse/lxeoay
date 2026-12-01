#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Copyright (C) 2026 Quarkboy
# tools/dm/run.sh NAME: the hunting bot against the one before it, in deathmatches of two. Each
# level and seed is played twice, the hunter player 1 and then player 2 (the other as bots were
# before: `--hunt N`), to 20 frags or 10 minutes, no monsters; a line a run into
# out/dm/NAME/, then the frags of each side, run for run (put the date in NAME).
#
# BIN: out/build/release/evil-boom unless given. JOBS: runs at once (8). SEEDS: 1 to 8 unless
# given. ALT=1: deathmatch 2.0 (--altdeath: what's taken comes back). MAPS: the levels (WAD:MAP ...). HUNT=none plays both as before, HUNT=all both hunting
# (how often they meet, in frags a minute, with hunting and without).
set -euo pipefail
cd "$(dirname "$0")/../.."
name=${1:?usage: tools/dm/run.sh NAME}
bin=${BIN:-out/build/release/evil-boom}
jobs=${JOBS:-8}
seeds=${SEEDS:-"1 2 3 4 5 6 7 8"}
maps=${MAPS:-"doom2:MAP01 doom2:MAP07 doom2:MAP11 doom2:MAP16 doom:E1M1"}
case ${HUNT:-} in
  all|none) hunters=$HUNT ;;
  *) hunters='1 2' ;;
esac
mode=--deathmatch
if [[ ${ALT:-} == 1 ]]; then mode=--altdeath; fi
seconds=700
dir=out/dm/$name
mkdir -p "$dir"
# A second invocation cannot replace the stamp or a worker's partial file during a batch.
exec 9<"$dir"
flock -n 9 || { echo "$dir already has a running batch" >&2; exit 2; }
hash=$(sha256sum < "$bin")
stamp=$(printf 'binary=%s\nmode=%s\nmaps=%s\nseeds=%s\nhunters=%s\nseconds=%s\ndoom_dir=%s\npwads=%s\n' \
  "${hash%% *}" "$mode" "$maps" "$seeds" "$hunters" "$seconds" \
  "${EVILBOOM_DOOM_DIR:-${EVILDOOM_DOOM_DIR:-}}" "${EVILBOOM_PWADS:-${EVILDOOM_PWADS:-}}")
if [[ -f "$dir/run.stamp" ]]; then
  if [[ $(cat "$dir/run.stamp") != "$stamp" ]]; then
    echo "$dir belongs to a different build or match configuration. Use another NAME." >&2
    exit 2
  fi
elif compgen -G "$dir/*.txt" > /dev/null; then
  echo "$dir contains unstamped results. Use another NAME." >&2
  exit 2
else
  printf '%s\n' "$stamp" > "$dir/run.stamp.tmp"
  mv -- "$dir/run.stamp.tmp" "$dir/run.stamp"
fi

# Escape the separator and path characters so an IWAD path can be used as a result key.
file_part() {
  local part=${1//%/%25}
  part=${part//\//%2F}
  printf '%s' "${part//@/%40}"
}
complete() {
  [[ -s $1 ]] && awk -v map="$2" '
    NR == 1 && toupper($2) == toupper(map) && /^DEATHMATCH [^ ]+ (EXITED|TIMEOUT) [0-9]+s game, [0-9]+s real, 2 players$/ { header = 1 }
    /^  player [12]( \(hunts\))?: frags -?[0-9]+ \(kills of players 1-2: -?[0-9]+ -?[0-9]+\) deaths [0-9]+$/ && $2+0 == NR-1 { players++ }
    END { exit !(NR == 3 && header && players == 2) }
  ' "$1"
}
one() {
  set -e -o pipefail
  local spec seed hunt wad map out tmp
  read -r spec seed hunt <<< "$1"
  wad=${spec%:*}
  map=${spec##*:}
  out="$dir/$(file_part "$wad")@$(file_part "$map")-s$seed-h$hunt.txt"
  if complete "$out" "$map"; then echo "$out"; return; fi
  tmp="$out.tmp"
  if timeout 1200 "$bin" watch "$wad" "$map" --players 2 "$mode" --mortal --headless \
    --seed "$seed" --hunt "$hunt" --max-seconds "$seconds" 2>&1 | grep -aE '^(DEATHMATCH|  player [0-9]( \(hunts\))?: frags)' > "$tmp" \
    && complete "$tmp" "$map"; then
    mv -- "$tmp" "$out"
    echo "$out"
  else
    echo "Failed or incomplete match: $spec seed $seed hunt $hunt" >&2
    return 1
  fi
}
export -f one complete file_part
export bin dir mode seconds
runs=()
for m in $maps; do
  for s in $seeds; do
    for h in $hunters; do runs+=("$m $s $h"); done
  done
done
completed=$(printf '%s\0' "${runs[@]}" | sort -zu | xargs -0 -n1 -P "$jobs" bash -c 'one "$1"' _)
python3 -c '
import math, re, sys
rows = []
for f in sorted(sys.stdin.read().splitlines()):
    t = open(f).read()
    m = re.search(r"DEATHMATCH (\S+) (\S+) (\d+)s game", t)
    p = re.findall(r"player (\d)( \(hunts\))?: frags (-?\d+)", t)
    if not m or len(p) < 2:
        print("incomplete:", f); continue
    secs = int(m.group(3))
    hunt = [x for x in p if x[1]]; old = [x for x in p if not x[1]]
    rows.append((f.split("/")[-1], secs, [int(x[2]) for x in hunt], [int(x[2]) for x in old]))
if not rows:
    sys.exit()
mins = sum(r[1] for r in rows) / 60
allfr = sum(sum(r[2]) + sum(r[3]) for r in rows)
print(f"{len(rows)} matches, {mins:.0f} min of play, {allfr} frags: {allfr / max(mins, 1e-9):.2f} a minute")
paired = [(r[2][0], r[3][0]) for r in rows if r[2] and r[3]]
if paired:
    diffs = [h - o for h, o in paired]
    n = len(diffs); mean = sum(diffs) / n
    se = math.sqrt(sum((x - mean) ** 2 for x in diffs) / (n - 1) / n) if n > 1 else 0
    wins = sum(1 for h, o in paired if h > o); losses = sum(1 for h, o in paired if h < o)
    print(f"hunter against the bot before: frags {sum(h for h, _ in paired)} to {sum(o for _, o in paired)}; "
          f"a match {mean:+.2f} (s.e. {se:.2f}); won {wins}, lost {losses}, drawn {n - wins - losses}")
    by = {}
    for r in rows:
        if r[2] and r[3]:
            k = r[0].rsplit("-s", 1)[0]; a = by.setdefault(k, [0, 0]); a[0] += r[2][0]; a[1] += r[3][0]
    print("by level (hunter-before): " + ", ".join(f"{k} {v[0]}-{v[1]}" for k, v in sorted(by.items())))
' <<< "$completed"
