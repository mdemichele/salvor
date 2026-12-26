//! Low-level, allocation-light readers for the few container formats we check by hand.
use std::io::{self, Read, Seek, SeekFrom};

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Health {
    Ok,
    /// Opens, but part of it is missing or corrupt.
    Damaged,
    /// Nothing useful can be shown.
    Unreadable,
}

pub struct ImageCheck {
    pub health: Health,
    pub width: u32,
    pub height: u32,
    pub note: Option<&'static str>,
    /// How many bytes at the start are sound.
    pub sound: usize,
}

fn be16(b: &[u8], i: usize) -> Option<usize> {
    Some(u16::from_be_bytes(b.get(i..i + 2)?.try_into().ok()?) as usize)
}
fn be32(b: &[u8], i: usize) -> Option<u32> {
    Some(u32::from_be_bytes(b.get(i..i + 4)?.try_into().ok()?))
}

/// Whether 256 or more zero bytes follow each other, which compressed picture data never contains.
fn blank(s: &[u8]) -> bool {
    // Any such run must cover two neighbouring multiples of 128, so few bytes need a look.
    (0..s.len() / 128).any(|k| {
        let at = k * 128;
        s[at] == 0 && s.get(at..at + 128).is_some_and(|w| w.iter().all(|x| *x == 0)) && {
            let before = s[..at].iter().rev().take(128).take_while(|x| **x == 0).count();
            let after = s[at + 128..].iter().take(128).take_while(|x| **x == 0).count();
            before + after >= 128
        }
    })
}

/// Walk every JPEG marker, including those inside the compressed data.
/// Finds truncation and most splices of foreign data without decoding pixels.
pub fn check_jpeg(b: &[u8]) -> ImageCheck {
    let mut r = ImageCheck { health: Health::Unreadable, width: 0, height: 0, note: Some("No picture data"), sound: 0 };
    let mut i = 2;
    let mut in_picture = false;
    let end = |mut r: ImageCheck, started: bool, note, at: usize| {
        r.sound = at;
        if started {
            r.health = Health::Damaged;
            r.note = Some(note);
        }
        r
    };
    loop {
        let start = i.min(b.len());
        if b.get(i) != Some(&0xFF) {
            let note = if i >= b.len() { "Cut off before the end" } else { "Contains foreign data" };
            return end(r, in_picture, note, start);
        }
        while b.get(i) == Some(&0xFF) {
            i += 1;
        }
        let Some(&m) = b.get(i) else { return end(r, in_picture, "Cut off before the end", start) };
        i += 1;
        // Once the picture has begun, only tables, comments and further scans may follow.
        if in_picture && !matches!(m, 0xD9 | 0xDA | 0xDB | 0xDC | 0xDD | 0xC4 | 0xFE) {
            return end(r, true, "Contains foreign data", start);
        }
        match m {
            0xD9 => {
                if in_picture {
                    r.health = Health::Ok;
                    r.note = None;
                }
                return r;
            }
            0xC0..=0xCF | 0xDA..=0xDF | 0xE0..=0xEF | 0xFE => {}
            _ => return end(r, in_picture, "Contains foreign data", start),
        }
        let Some(len) = be16(b, i).filter(|l| *l >= 2) else {
            return end(r, in_picture, "Cut off before the end", start);
        };
        if matches!(m, 0xC0..=0xCF) && !matches!(m, 0xC4 | 0xC8 | 0xCC) {
            r.height = be16(b, i + 3).unwrap_or(0) as u32;
            r.width = be16(b, i + 5).unwrap_or(0) as u32;
        }
        i += len;
        if m == 0xDA {
            if r.width == 0 {
                return r;
            }
            in_picture = true;
            let mut restart = None::<u8>;
            loop {
                let gap = memchr::memchr(0xFF, &b[i.min(b.len())..]);
                if blank(&b[i.min(b.len())..gap.map_or(b.len(), |p| i + p)]) {
                    return end(r, true, "Part of the picture was wiped", i);
                }
                match gap {
                    None => return end(r, true, "Cut off before the end", b.len()),
                    Some(p) => i += p,
                }
                match b.get(i + 1) {
                    None => return end(r, true, "Cut off before the end", b.len()),
                    Some(0x00) => i += 2,
                    Some(0xFF) => i += 1,
                    Some(&n @ 0xD0..=0xD7) => {
                        // Restart markers must count 0..7 in order.
                        if n - 0xD0 != restart.map_or(0, |p| (p + 1) % 8) {
                            return end(r, true, "Contains foreign data", i);
                        }
                        restart = Some(n - 0xD0);
                        i += 2;
                    }
                    Some(_) => break,
                }
            }
        }
    }
}

/// Decode a JPEG strictly. Slower, but catches damage inside the compressed data.
pub fn jpeg_decodes_cleanly(b: &[u8]) -> bool {
    let opts = zune_core::options::DecoderOptions::default()
        .set_strict_mode(true)
        .set_max_width(65_535)
        .set_max_height(65_535);
    zune_jpeg::JpegDecoder::new_with_options(zune_core::bytestream::ZCursor::new(b), opts).decode().is_ok()
}

/// PNG stores a checksum per chunk, so damage can be found exactly.
pub fn check_png(b: &[u8]) -> ImageCheck {
    let mut r = ImageCheck { health: Health::Unreadable, width: 0, height: 0, note: Some("No picture data"), sound: 0 };
    let (mut i, mut data) = (8, false);
    loop {
        let (Some(len), Some(kind)) = (be32(b, i), b.get(i + 4..i + 8)) else {
            if data {
                r.health = Health::Damaged;
                r.note = Some("Cut off before the end");
            }
            return r;
        };
        data |= kind == b"IDAT";
        let stop = i + 8 + len as usize;
        let ok = b.get(i + 4..stop).is_some_and(|c| be32(b, stop) == Some(crc32fast::hash(c)));
        if !ok {
            if data {
                r.health = Health::Damaged;
                r.note = Some(if stop + 4 > b.len() { "Cut off before the end" } else { "Contains foreign data" });
            }
            return r;
        }
        match kind {
            b"IHDR" => {
                r.width = be32(b, i + 8).unwrap_or(0);
                r.height = be32(b, i + 12).unwrap_or(0);
            }
            b"IEND" => {
                if data {
                    r.health = Health::Ok;
                    r.note = None;
                }
                return r;
            }
            _ => {}
        }
        i = stop + 4;
    }
}

pub struct Mp4 {
    pub health: Health,
    pub created: Option<i64>,
    pub seconds: Option<f64>,
    pub note: Option<&'static str>,
}

/// Read the top-level boxes of an MP4/MOV file without loading the video.
pub fn check_mp4<R: Read + Seek>(f: &mut R, size: u64) -> io::Result<Mp4> {
    let mut r = Mp4 { health: Health::Unreadable, created: None, seconds: None, note: Some("The video index is missing") };
    let (mut pos, mut moov, mut mdat, mut cut) = (0u64, false, false, false);
    while pos + 8 <= size {
        f.seek(SeekFrom::Start(pos))?;
        let mut h = [0u8; 16];
        f.read_exact(&mut h[..8])?;
        let mut len = be32(&h, 0).unwrap() as u64;
        let mut head = 8;
        if len == 1 {
            if f.read_exact(&mut h[8..16]).is_err() {
                cut = true;
                break;
            }
            len = u64::from_be_bytes(h[8..16].try_into().unwrap());
            head = 16;
        } else if len == 0 {
            len = size - pos;
        }
        let kind = &h[4..8];
        if len < head || !kind.iter().all(|c| (32..127).contains(c) || *c == 0xA9) {
            break;
        }
        cut |= pos.checked_add(len).is_none_or(|e| e > size);
        if kind == b"mdat" {
            mdat = true;
        }
        if kind == b"moov" {
            moov = true;
            let mut m = Vec::new();
            f.by_ref().take((len - head).min(4096)).read_to_end(&mut m)?;
            if let Some(p) = m.windows(4).position(|w| w == b"mvhd") {
                let v = m.get(p + 4).copied().unwrap_or(0);
                let be64 = |i: usize| Some(u64::from_be_bytes(m.get(i..i + 8)?.try_into().ok()?));
                let (c, scale, dur) = if v == 1 {
                    (be64(p + 8), be32(&m, p + 24), be64(p + 28))
                } else {
                    (be32(&m, p + 8).map(u64::from), be32(&m, p + 16), be32(&m, p + 20).map(u64::from))
                };
                r.created = c.filter(|c| *c > 0).map(|c| (c as i64).wrapping_sub(2_082_844_800));
                if let (Some(s), Some(d)) = (scale.filter(|s| *s > 0), dur) {
                    r.seconds = Some(d as f64 / s as f64);
                }
            }
        }
        match pos.checked_add(len) {
            Some(p) => pos = p,
            None => break,
        }
    }
    if moov && mdat {
        r.health = if cut { Health::Damaged } else { Health::Ok };
        r.note = cut.then_some("Cut off before the end");
    }
    Ok(r)
}

/// Seconds since 1970 to "YYYY-MM-DD HH:MM:SS" (UTC).
pub fn civil(t: i64) -> String {
    let (days, s) = (t.div_euclid(86_400), t.rem_euclid(86_400));
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let (d, m) = (doy - (153 * mp + 2) / 5 + 1, if mp < 10 { mp + 3 } else { mp - 9 });
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02} {:02}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
}

#[cfg(test)]
mod tests {
    use super::blank;
    #[test]
    fn finds_wiped_stretches() {
        for at in [0, 1, 77, 128, 300] {
            let mut v = vec![7u8; 1000];
            v[at..at + 255].fill(0);
            assert!(!blank(&v), "{at}");
            v[at + 255] = 0;
            assert!(blank(&v), "{at}");
        }
        assert!(!blank(&[]));
    }
}
