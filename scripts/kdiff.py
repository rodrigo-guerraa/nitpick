"""Run the Khronos validator and nitpick on every model in a folder and compare whole reports.

Usage: python3 -I kdiff.py <nitpick> <gltf_validator> <dir> [v]
Compares code, pointer, severity, message text and the info block. Prints how many reports are
identical and, for the others, what each tool has that the other lacks ("v" for all of it).
"""
import json, subprocess, sys, pathlib, collections
np, kh, folder = sys.argv[1:4]; verbose = len(sys.argv) > 4
same = 0; bad = []
for t in sorted(pathlib.Path(folder).glob("*.gl*")):
    if t.name.endswith(".json"): continue
    k = subprocess.run([kh, "-o", t.name], capture_output=True, text=True, encoding="utf-8", cwd=str(t.parent), timeout=60)
    n = subprocess.run([np, "--json", t.name], capture_output=True, text=True, encoding="utf-8", cwd=str(t.parent), timeout=60)
    try: kj = json.loads(k.stdout)
    except Exception: bad.append((t.name, ["KHRONOS OUTPUT UNREADABLE " + (k.stdout + k.stderr)[:120]])); continue
    try: nj = json.loads(n.stdout.splitlines()[0])
    except Exception: bad.append((t.name, ["NITPICK CRASH " + n.stderr[:200]])); continue
    key = lambda m: (m["code"], m.get("pointer", str(m.get("offset", ""))), m["message"], m["severity"])
    a, b = collections.Counter(map(key, kj["issues"]["messages"])), collections.Counter(map(key, nj["issues"]["messages"]))
    d = [f"  K only: {x[0]} @{x[1]} | {x[2][:110]}" for x in (a - b).elements()] + [f"  N only: {x[0]} @{x[1]} | {x[2][:110]}" for x in (b - a).elements()]
    if kj.get("info") != nj.get("info"): d.append("  info differs")
    if d: bad.append((t.name, d))
    else: same += 1
print(f"{same} same, {len(bad)} differ")
for name, d in bad:
    print(name)
    for line in d[: (40 if verbose else 6)]: print(line)
