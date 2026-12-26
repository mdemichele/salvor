#!/usr/bin/env python3
"""The same core work as Salvor's scan, in ordinary Python, for a fair speed comparison.

Hashes files of equal size, reads EXIF dates, and walks JPEG markers, using every CPU core
and C-backed libraries (hashlib, Pillow). --thorough also decodes each JPEG in full.
"""
import hashlib, io, os, re, sys
from collections import Counter
from multiprocessing import Pool
from pathlib import Path
from PIL import Image
deep = "--thorough" in sys.argv
MARK = re.compile(rb"\xff[^\x00\xff\xd0-\xd7]"); BLANK = b"\0" * 256
def work(a):
    p, same = a; b = open(p, "rb").read(); h = hashlib.blake2b(b).digest() if same else None; date = None; ok = True
    if b[:3] == b"\xff\xd8\xff":
        try:
            im = Image.open(io.BytesIO(b)); e = im.getexif(); date = e.get_ifd(0x8769).get(36867) or e.get(306)
            i = 2
            while True:
                m = b[i + 1]
                if m == 0xD9: break
                i += 2 + int.from_bytes(b[i + 2:i + 4], "big")
                if m == 0xDA:
                    s = MARK.search(b, i)
                    if not s: ok = False; break
                    ok &= BLANK not in b[i:s.start()]; i = s.start()
            if deep: im.load()
        except Exception: ok = False
    return h, date, ok
if __name__ == "__main__":
    fs = [p for p in Path(sys.argv[1]).rglob("*") if p.is_file()]; n = Counter(p.stat().st_size for p in fs)
    with Pool(os.cpu_count()) as q: r = q.map(work, [(p, n[p.stat().st_size] > 1) for p in fs], chunksize=16)
    print(len(r), "files,", sum(not x[2] for x in r), "damaged")
