#!/usr/bin/env python3
# free signals: https://194-242-56-10.sslip.io/m/gh
# SPDX-License-Identifier: GPL-3.0-or-later
# Copyright (C) 2026 Quarkboy
"""cycles.py: do any two of the program's top-level modules depend on each other?

A module depends on another when its production code names `crate::<the other>`.
Cross-layer unit fixtures may exercise the assembled bot through private state.
Two that name each other can't be told apart as layers, tested apart or ever split into
crates; there were eight such pairs once (docs/design/code-review-2026-11-21.md, M1) and there
are none now. Run from anywhere; exits 1 if there's a pair, saying where each names the other.
The program's own entry points (main, lib, cli, help) are above everything and left out.
"""
import argparse
import collections
from pathlib import Path
import re
import sys

from code_only import strip

SRC = Path(__file__).resolve().parents[2] / "native/src"

# Source is stripped of comments and literals first, so braces in either do not end an item.
TEST_ITEM = re.compile(
    r"#\s*\[\s*cfg\s*\(\s*test\s*\)\s*\]\s*"
    r"(?:pub(?:\([^)]*\))?\s+)?(mod|fn)\s+(\w+)(?:\s*([;{])|(?=\s*[(<]))"
)


def module_path(source, end, name):
    # An out-of-line child of an inline module lives under each enclosing module's name.
    stack = []
    for token in re.finditer(r"\bmod\s+(\w+)\s*\{|[{}]", source[:end]):
        if token[0] == "}":
            stack.pop()
        else:
            stack.append(token[1])
    return Path(*(part for part in stack if part), name)


def production_items(source):
    parts = []
    external = []
    start = 0
    while match := TEST_ITEM.search(source, start):
        parts.append(source[start:match.start()])
        start = match.end()
        if match[1] == "mod":
            external.append((module_path(source, match.start(), match[2]), match[3] == ";"))
        if match[1] == "fn":
            # Skip the signature, including array lengths written with a semicolon.
            body = source.index("{", start)
            start = body + 1
        if match[3] != ";":
            depth = 1
            for brace in re.finditer(r"[{}]", source[start:]):
                depth += 1 if brace[0] == "{" else -1
                if depth == 0:
                    start += brace.end()
                    break
            else:
                raise ValueError("unclosed test item " + match[2])
    parts.append(source[start:])
    return " ".join(parts), external


def production_sources(root):
    sources = {}
    excluded = set()
    for path in root.rglob("*.rs"):
        source, external = production_items(strip(path.read_text(encoding="utf-8"), mask_literals=True))
        sources[path] = source
        parent = path.parent if path.stem in ("mod", "lib", "main") else path.with_suffix("")
        for name, out_of_line in external:
            excluded.add(parent / name)
            if out_of_line:
                excluded.add(parent / name.with_suffix(".rs"))
    for path, source in sources.items():
        if path not in excluded and excluded.isdisjoint(path.parents):
            yield path.relative_to(root), source


def cyclic_groups(deps):
    # Two modules belong to the same component if each is reachable from the other.
    reachable = {}
    for module in deps:
        seen = set()
        pending = list(deps[module])
        while pending:
            other = pending.pop()
            if other not in seen:
                seen.add(other)
                pending.extend(deps.get(other, ()))
        reachable[module] = seen
    return sorted({
        tuple(sorted(other for other in reachable[module] if module in reachable.get(other, ())))
        for module in deps if module in reachable[module]
    })


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--transitive", action="store_true", help="also check cycles spanning three or more modules")
    args = parser.parse_args()
    deps = collections.defaultdict(set)
    where = collections.defaultdict(lambda: collections.defaultdict(set))
    for path, text in production_sources(SRC):
        rel = str(path)
        top = path.parts[0].removesuffix(".rs")
        if top in ("main", "lib", "cli", "help"):
            continue
        for m in re.finditer(r"\bcrate::([a-z_0-9]+)", text):
            other = m.group(1)
            if other != top:
                deps[top].add(other)
                where[top][other].add(rel)
    pairs = [(a, b) for a in sorted(deps) for b in sorted(deps[a]) if a < b and a in deps.get(b, ())]
    for a, b in pairs:
        print(f"{a} <-> {b}: {a} in {sorted(where[a][b])[:3]}, {b} in {sorted(where[b][a])[:3]}")
    print(f"{len(pairs)} pairs of modules that depend on each other")
    groups = cyclic_groups(deps) if args.transitive else []
    if args.transitive:
        for group in groups:
            print("mutually reachable:", ", ".join(group))
        print(f"{len(groups)} cyclic groups of modules")
    sys.exit(1 if pairs or groups else 0)


if __name__ == "__main__":
    main()
