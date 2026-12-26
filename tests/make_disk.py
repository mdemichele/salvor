#!/usr/bin/env python3
"""Make a FAT32 disk image with known files, delete them all, and run the real PhotoRec on it.

    python3 tests/make_disk.py OUTDIR     needs: photorec, mtools, dosfstools, ffmpeg, exiftool, Pillow, numpy

Everything is synthetic. OUTDIR/truth.json maps each file's SHA-256 to what it was.
"""
import hashlib, json, os, random, subprocess, sys, zipfile
from pathlib import Path
import numpy as np
from PIL import Image, ImageDraw

out = Path(sys.argv[1]).resolve()
src, img = out / "src", out / "disk.img"
src.mkdir(parents=True)
random.seed(7); rng = np.random.default_rng(7)
run = lambda *a, **k: subprocess.run([str(x) for x in a], check=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, **k)

def scene(w, h, n):
    y, x = np.mgrid[0:h, 0:w].astype(np.float32)
    horizon = h * (.45 + .2 * random.random()); hue = rng.uniform(60, 220, 3)
    a = np.where((y < horizon)[..., None], hue + (y / h * 80)[..., None], hue[::-1] * .5 + (30 * np.sin(x / 37 + y / 11))[..., None])
    im = Image.fromarray(np.clip(a + rng.normal(0, 6, (h, w, 1)), 0, 255).astype("uint8"))
    d = ImageDraw.Draw(im); r = h // 9; cx = random.randint(r, w - r); cy = int(horizon * .5)
    d.ellipse((cx - r, cy - r, cx + r, cy + r), fill=(250, 235, 180))
    for _ in range(5):
        bx = random.randint(0, w); bw = random.randint(w // 20, w // 7); bh = random.randint(h // 10, h // 3)
        d.rectangle((bx, int(horizon) - bh, bx + bw, int(horizon)), fill=tuple(int(v) for v in rng.integers(20, 120, 3)))
    return im

truth = {}
def note(p, **k):
    truth[hashlib.sha256(p.read_bytes()).hexdigest()] = {"original": p.name, **k}

for n in range(40):
    p = src / f"IMG_{n:04}.jpg"; w, h = random.choice([(2400, 1600), (1600, 2400), (3000, 2000)])
    im = scene(w, h, n); im.save(p, quality=88)
    date = f"{random.randint(2009, 2025)}:{random.randint(1, 12):02}:{random.randint(1, 28):02} {random.randint(7, 20):02}:{random.randint(0, 59):02}:{random.randint(0, 59):02}"
    args = ["exiftool", "-q", "-overwrite_original", f"-DateTimeOriginal={date}", "-Make=Canon", "-Model=Canon EOS 80D"]
    if n < 10:
        t = out / "t.jpg"; im.resize((160, 107)).save(t); args.append(f"-ThumbnailImage<={t}")
    run(*args, p); note(p, kind="photo", date=date)
for n in range(12):
    p = src / f"icon{n}.png"; Image.fromarray(rng.integers(0, 255, (32, 32, 3), "uint8")).save(p); note(p, kind="clutter")
for n in range(4):
    p = src / f"shot{n}.png"; scene(1280, 720, n).save(p); note(p, kind="screenshot")
for n, (a, t) in enumerate([("The Harbour Lights", "Low Tide"), ("AC/DC Tribute", "What Next?"), ("Noa", "Night Bus")]):
    p = src / f"song{n}.mp3"
    run("ffmpeg", "-y", "-f", "lavfi", "-i", f"sine=frequency={300 + 90 * n}:duration=8", "-metadata", f"artist={a}", "-metadata", f"title={t}", "-metadata", "album=Demos", p)
    note(p, kind="music", title=t)
for n in range(2):
    p = src / f"clip{n}.mp4"
    run("ffmpeg", "-y", "-f", "lavfi", "-i", f"testsrc=duration=3:size=640x360:rate=24", "-metadata", f"creation_time=202{n}-06-0{n + 1}T10:20:30Z", "-pix_fmt", "yuv420p", p)
    note(p, kind="video", date=f"202{n}:06:0{n + 1} 10:20:30")
def docx(p, title, first):
    with zipfile.ZipFile(p, "w", zipfile.ZIP_DEFLATED) as z:
        z.writestr("[Content_Types].xml", '<?xml version="1.0"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"/>')
        z.writestr("word/document.xml", f'<w:document><w:body><w:p><w:r><w:t>{first}</w:t></w:r></w:p><w:p><w:r><w:t>{"Body text. " * 300}{random.random()}</w:t></w:r></w:p></w:body></w:document>')
        z.writestr("docProps/core.xml", f'<cp:coreProperties><dc:title>{title}</dc:title><dcterms:modified xsi:type="dcterms:W3CDTF">2021-03-04T05:06:07Z</dcterms:modified></cp:coreProperties>')
docx(src / "a.docx", "Roof repair quote", "x"); note(src / "a.docx", kind="doc", title="Roof repair quote")
docx(src / "b.docx", "", "Minutes of the garden club"); note(src / "b.docx", kind="doc", title="Minutes of the garden club")
for n, t in enumerate(["Tenancy agreement 2022", "Boat engine manual"]):
    p = src / f"p{n}.pdf"; Image.new("RGB", (600, 800), (250, 250, 240 - n)).save(p, title=t); note(p, kind="doc", title=t)

run("truncate", "-s", "400M", img); run("mkfs.vfat", "-F", "32", img)
names = sorted(src.iterdir()); random.shuffle(names)
for p in names: run("mcopy", "-i", img, p, f"::{p.name}")
for n in range(8): run("mcopy", "-i", img, src / f"IMG_{n:04}.jpg", f"::copy{n}.jpg")   # exact duplicates
run("mdel", "-i", img, "::*")
# Overwrite the end of three photos and a stretch in the middle of two, as new files would.
with open(img, "r+b") as f:
    disk = f.read()
    for n in range(30, 35):
        b = (src / f"IMG_{n:04}.jpg").read_bytes(); at = disk.index(b[:65536])
        mid = n >= 33
        f.seek(at + (len(b) // 2 // 4096 * 4096)); f.write(rng.bytes(65536) if mid else b"\0" * (len(b) - len(b) // 2 // 4096 * 4096))
        truth.pop(hashlib.sha256(b).hexdigest()); truth[f"damaged{n}"] = {"original": f"IMG_{n:04}.jpg", "kind": "damaged", "how": "middle" if mid else "end"}
(out / "truth.json").write_text(json.dumps(truth, indent=1))
subprocess.run(["photorec", "/log", "/d", str(out / "recup_dir"), "/cmd", str(img), "options,keep_corrupted_file,search"], cwd=out, stdout=subprocess.DEVNULL, check=True)
print(len(names) + 8, "files written,", sum(1 for d in out.glob("recup_dir*") for x in d.iterdir()), "recovered")
