"""Compare nitpick against the Khronos validator's reports.

Usage: python3 -I parity.py <nitpick> <dir> <out.json> [--require-exact]
For every <file>.report.json under <dir>, run nitpick on <file> and compare the issues as
(code, JSON pointer or byte offset) multisets. With --require-exact, exit 1 unless every
report is identical (used by CI on the Khronos test suites).
"""
import json, subprocess, sys, collections, pathlib

nitpick, root, out = sys.argv[1], pathlib.Path(sys.argv[2]), sys.argv[3]
require_exact = "--require-exact" in sys.argv[4:]

def key(m):
    loc = m.get("pointer")
    if loc is None:
        loc = str(m.get("offset", ""))
    return (m["code"], loc)

per_code = collections.defaultdict(lambda: {"match": 0, "missed": 0, "extra": 0, "sev": set()})
files = []
for rep in sorted(root.rglob("*.report.json")):
    target = rep.with_name(rep.name[: -len(".report.json")])
    if not target.exists():
        continue
    expected = json.loads(rep.read_text(encoding="utf-8"))
    exp = [key(m) for m in expected["issues"]["messages"]]
    for m in expected["issues"]["messages"]:
        per_code[m["code"]]["sev"].add(m["severity"])
    r = subprocess.run([nitpick, "--json", "--max-issues", "100000", str(target)], capture_output=True, text=True, encoding="utf-8")
    try:
        got_report = json.loads(r.stdout.splitlines()[0])
        got = [key(m) for m in got_report["issues"]["messages"]]
    except Exception as e:  # crash or unparsable output
        files.append({"file": str(target.relative_to(root)), "crash": True, "stderr": r.stderr[-500:]})
        continue
    ce, cg = collections.Counter(exp), collections.Counter(got)
    matched = ce & cg
    missed = ce - cg
    extra = cg - ce
    for (code, _), n in matched.items():
        per_code[code]["match"] += n
    for (code, _), n in missed.items():
        per_code[code]["missed"] += n
    for (code, _), n in extra.items():
        per_code[code]["extra"] += n
    exp_err = {k for k, m in zip(exp, expected["issues"]["messages"]) if m["severity"] == 0}
    got_err = {key(m) for m in got_report["issues"]["messages"] if m["severity"] == 0}
    files.append({
        "file": str(target.relative_to(root)),
        "exact": not missed and not extra,
        "errors_agree": exp_err == got_err,
        "verdict_agree": bool(exp_err) == bool(got_err),
        "missed": sorted(missed.elements()),
        "extra": sorted(extra.elements()),
    })

summary = {
    "files": len(files),
    "crashes": sum(1 for f in files if f.get("crash")),
    "exact": sum(1 for f in files if f.get("exact")),
    "errors_agree": sum(1 for f in files if f.get("errors_agree")),
    "verdict_agree": sum(1 for f in files if f.get("verdict_agree")),
}
codes = {c: {**v, "sev": sorted(v["sev"])} for c, v in sorted(per_code.items())}
pathlib.Path(out).write_text(json.dumps({"summary": summary, "codes": codes, "files": files}, indent=1), encoding="utf-8")
print(json.dumps(summary))
if not files:
    # A failed fetch or a wrong folder must not pass as "0 of 0 identical".
    print("no <model>.report.json pairs found under", root)
    sys.exit(1)
if require_exact and summary["exact"] != summary["files"]:
    for f in files:
        if not f.get("exact"):
            print(f["file"], "missed:", f.get("missed"), "extra:", f.get("extra"), f.get("stderr", ""))
    sys.exit(1)
