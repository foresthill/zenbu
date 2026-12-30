#!/usr/bin/env python3
"""Collects the licences of every crate in the Mac app into THIRD_PARTY_LICENSES.txt.

`--check` fails when the committed file is out of date.
"""
import json, pathlib, subprocess, sys

root = pathlib.Path(__file__).resolve().parent.parent
out = root / "THIRD_PARTY_LICENSES.txt"
meta = {}
crates = {}
for target in ("aarch64-apple-darwin", "x86_64-apple-darwin"):
    m = json.loads(subprocess.run(["cargo", "metadata", "--format-version=1", "--locked", "--filter-platform", target],
                                  cwd=root, check=True, capture_output=True, text=True).stdout)
    pkgs = {p["id"]: p for p in m["packages"]}
    deps = {n["id"]: n["deps"] for n in m["resolve"]["nodes"]}
    # Walk only what ends up in the app: normal dependencies, not build or dev ones.
    todo, seen = [p["id"] for p in m["packages"] if p["name"] == "zenbu-app"], set()
    while todo:
        i = todo.pop()
        if i in seen: continue
        seen.add(i)
        todo += [d["pkg"] for d in deps[i] if any(k["kind"] is None for k in d["dep_kinds"])]
    crates.update({(pkgs[i]["name"], pkgs[i]["version"]): pkgs[i] for i in seen if pkgs[i]["source"]})

texts, missing = {}, []
for key, p in sorted(crates.items()):
    d = pathlib.Path(p["manifest_path"]).parent
    files = sorted(f for f in d.iterdir() if f.is_file() and f.name.upper().startswith(("LICENSE", "LICENCE", "COPYING", "NOTICE", "UNLICENSE")))
    if not files: missing.append(key)
    name = f"{key[0]} {key[1]} ({p['license'] or 'see text'}) {p['repository'] or ''}".rstrip()
    body = "\n\n".join(f.read_text(errors="replace").replace("\r\n", "\n").strip() for f in files) or "The crate ships no licence file. It is distributed under the licence named above, whose\nstandard text appears elsewhere in this file, and its source is at the address above."
    texts.setdefault(body, []).append(name)

s = "Zenbu includes the following open source software.\n"
for body, names in sorted(texts.items(), key=lambda x: x[1]):
    s += "\n" + "=" * 78 + "\n" + "\n".join(names) + "\n" + "-" * 78 + "\n" + body + "\n"
if "--check" in sys.argv:
    if not out.exists() or out.read_text() != s: sys.exit("THIRD_PARTY_LICENSES.txt is out of date: run scripts/licenses.py")
    print("licences: up to date")
else:
    out.write_text(s)
    from collections import Counter
    print(len(crates), "crates,", len(s), "bytes; without a licence file:", missing)
    print(Counter(p["license"] for p in crates.values()).most_common())
