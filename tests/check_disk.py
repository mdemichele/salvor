#!/usr/bin/env python3
"""Compare Salvor's report on make_disk.py output with the known answers.  check_disk.py SALVOR OUTDIR"""
import hashlib, json, shutil, subprocess, sys
from pathlib import Path
exe, out = Path(sys.argv[1]).resolve(), Path(sys.argv[2])
truth = json.loads((out / "truth.json").read_text())
# Remove PhotoRec's own "b" (corrupt) label so that Salvor has to find the damage itself.
plain = out / "unlabelled"; shutil.rmtree(plain, ignore_errors=True); shutil.copytree(out / "recup_dir.1", plain)
for p in plain.glob("b*"): p.rename(p.with_name("f" + p.name[1:]))
bad = 0
def expect(ok, what):
    global bad; bad += not ok
    if not ok: print("  WRONG", what)
for flags in ([], ["--thorough"]):
    items = json.loads(subprocess.check_output([exe, "report", plain, "--json", *flags]))
    kept, seen, matched = [i for i in items if not i["skip"] and i["health"] != "unreadable"], set(), 0
    for i in kept:
        h = hashlib.sha256((plain / i["path"]).read_bytes()).hexdigest(); t = truth.get(h)
        if not t: continue
        expect(h not in seen, f"kept twice: {i['path']}"); seen.add(h); matched += 1
        expect(i["health"] == "ok", f"false alarm {i['name']}: {i['note']}")
        expect(t["kind"] != "clutter", f"clutter kept: {i['name']}")
        if "date" in t: expect(i["date"] and i["date"].replace("-", ":") == t["date"], f"date {i['date']} != {t['date']}")
        if "title" in t: expect(t["title"].replace("?", "") in i["name"], f"title {t['title']} != {i['name']}")
    good = {h for h, t in truth.items() if t["kind"] not in ("clutter", "damaged")}
    whole = {hashlib.sha256(p.read_bytes()).hexdigest() for p in plain.iterdir()}
    expect(not ((good & whole) - seen), f"hidden by mistake: {[truth[h]['original'] for h in (good & whole) - seen]}")
    lost = [truth[h]["original"] for h in good - whole]
    found = [i for i in kept if i["health"] == "damaged"]
    for i in found: expect(max(i["width"], i["height"]) <= 3000, f"size of damaged photo {i['width']}x{i['height']}")
    want = sum(t["kind"] == "damaged" for t in truth.values())
    print(f"{'thorough' if flags else 'normal':9} intact files matched {matched}/{len(good)}, damaged photos found {len(found)}/{want}", *(["| not byte-identical after PhotoRec:", *lost] if lost else []))
    expect(len(found) == want, "damaged count")
sys.exit(bool(bad))
