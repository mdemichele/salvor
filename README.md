# Salvor

PhotoRec is very good at getting deleted files back. What it gives you is thousands of files called `f0123456.jpg`, mixed with duplicates, icons and half-destroyed pictures.

Salvor sorts that pile. It finds what is worth keeping, gives files real names and copies them into tidy folders.

![Salvor showing recovered photos](docs/screenshot.png)

*Salvor is a working title. The project is independent of PhotoRec and CGSecurity, and contains none of their code.*

## What it does

- **Names files from their contents:** the date a photo was taken, a song's artist and title, a document's title or first line.
- **Finds exact duplicates** and keeps one of each.
- **Sets aside clutter:** web icons, system files, and thumbnails whose full photo was also recovered. A thumbnail that is all you have left is kept.
- **Spots damage:** pictures that are cut off, wiped or spliced with other data are marked, and you can see what survived.
- **Shows everything first,** so you choose what gets copied.

Your recovered files are only read. Salvor never moves, changes or deletes them, never overwrites anything in the destination, and checks each copy against the original. Everything stays on your computer.

## Use it

You need [Rust](https://rustup.rs) to build it. The result is one program with nothing else to install.

```
cargo build --release
./target/release/salvor
```

Your browser opens. Choose the folder that holds PhotoRec's `recup_dir` folders.

It also works without the browser:

```
salvor report FOLDER          # print a summary, or every file with --json
salvor export FOLDER DEST     # copy everything worth keeping
```

Add `--thorough` to decode every JPEG in full. That finds scrambled pictures the normal check can miss, but is much slower.

## Speed

5,000 photos (5.1 GB), two CPU cores, files already in memory, median of three runs:

| Check | Salvor | Python doing the same core work |
| --- | --- | --- |
| Normal | 1.4 s | 6.0 s |
| Thorough, 500 photos | 3.7 s | 5.4 s |

Thorough is the average of two runs. The Python version is `tests/baseline.py`. It uses both cores and C-backed libraries. On a slow drive, reading the files takes most of the time and the gap shrinks.

## How it is tested

`tests/make_disk.py` fills a FAT32 disk image with known files, deletes them, overwrites parts of five photos, and runs the real PhotoRec on it. `tests/check_disk.py` then compares Salvor's answers with the truth, after removing PhotoRec's own "corrupt" labels.

With PhotoRec 7.1, all 48 intact files were kept with the right dates and titles, all five damaged photos were found, and there were no false alarms. That is a small synthetic disk, so expect real drives to turn up surprises.

## Limits

- Original file names are gone, so names are suggestions.
- HEIC and camera raw photos are sorted and copied but have no preview yet. They have not been tested with real camera files.
- Only exact duplicates are matched, not resized or re-saved copies.
- Damage checks cover JPEG and PNG well, MP4/MOV, PDF, Office files, WebP and BMP roughly, and other types barely or not at all.
- It does not scan drives yet. Run PhotoRec first, and save its results to a different drive from the one you are rescuing.

## License

MIT
