use salvor::{export, formats::Health, scan::{self, Item, Progress, Skip}};
use std::{fs, path::PathBuf};

fn temp(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("salvor-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(d.join("in")).unwrap();
    d
}
fn picture(w: u32, h: u32, seed: u32) -> Vec<u8> {
    let i = image::RgbImage::from_fn(w, h, |x, y| image::Rgb([(x * seed) as u8, (y + seed) as u8, (x ^ y) as u8]));
    let mut b = std::io::Cursor::new(Vec::new());
    i.write_to(&mut b, image::ImageFormat::Jpeg).unwrap();
    b.into_inner()
}
fn go(d: &std::path::Path) -> Vec<Item> {
    scan::scan(&d.join("in"), false, &Progress::default()).unwrap()
}
fn get<'a>(v: &'a [Item], n: &str) -> &'a Item {
    v.iter().find(|i| i.path.to_str() == Some(n)).unwrap()
}

#[test]
fn a_thumbnail_is_kept_when_it_is_all_that_survived() {
    let d = temp("thumb");
    fs::write(d.join("in/f0001000.jpg"), picture(900, 600, 3)).unwrap();
    fs::write(d.join("in/t0001000.jpg"), picture(160, 120, 3)).unwrap();
    fs::write(d.join("in/t0002000.jpg"), picture(160, 120, 5)).unwrap();
    // The same thumbnail again, this time next to its photo. The orphan must survive.
    fs::write(d.join("in/f0000500.jpg"), picture(900, 600, 7)).unwrap();
    fs::write(d.join("in/t0000500.jpg"), picture(160, 120, 5)).unwrap();
    let v = go(&d);
    assert_eq!(get(&v, "t0001000.jpg").skip, Some(Skip::Clutter));
    assert!(get(&v, "t0002000.jpg").keep());
    fs::remove_dir_all(d).unwrap();
}

#[test]
fn damage_and_empties() {
    let d = temp("damage");
    let p = picture(900, 600, 3);
    fs::write(d.join("in/f0000001.jpg"), &p[..p.len() / 2]).unwrap();
    fs::write(d.join("in/f0000002.jpg"), &p[..200]).unwrap();
    fs::write(d.join("in/f0000003.txt"), "").unwrap();
    let v = go(&d);
    assert_eq!(get(&v, "f0000001.jpg").health, Health::Damaged);
    assert_eq!(get(&v, "f0000002.jpg").health, Health::Unreadable);
    assert_eq!(get(&v, "f0000003.txt").health, Health::Unreadable);
    assert_eq!(v.iter().filter(|i| i.keep()).count(), 1);
    fs::remove_dir_all(d).unwrap();
}

#[test]
fn export_never_overwrites_and_can_be_repeated() {
    let d = temp("export");
    for n in 0..3 {
        fs::write(d.join(format!("in/f000000{n}.txt")), format!("Same title\nbut body {n}")).unwrap();
    }
    fs::create_dir_all(d.join("out/Documents/Text")).unwrap();
    fs::write(d.join("out/Documents/Text/same title.txt"), "mine").unwrap();
    fs::write(d.join("out/Documents/Text/Same title.txt"), "mine").unwrap();
    let v = go(&d);
    let keep: Vec<&Item> = v.iter().filter(|i| i.keep()).collect();
    let run = || export::export(&d.join("in"), &d.join("out"), &keep, &Progress::default()).unwrap();
    let a = run();
    assert_eq!((a.copied, a.already_there, a.failed.len()), (3, 0, 0));
    assert_eq!(fs::read_to_string(d.join("out/Documents/Text/Same title.txt")).unwrap(), "mine");
    let b = run();
    assert_eq!((b.copied, b.already_there), (0, 3));
    assert_ne!(a.list, b.list);
    assert_eq!(fs::read_dir(d.join("in")).unwrap().count(), 3);
    fs::remove_dir_all(d).unwrap();
}

#[test]
fn refuses_to_write_into_the_recovered_files() {
    let d = temp("inside");
    fs::write(d.join("in/f0000001.txt"), "hello there").unwrap();
    for bad in ["in", "in/new/folder", "x/../in"] {
        assert!(export::check_destination(&d.join("in"), &d.join(bad), 1).is_err(), "{bad}");
    }
    assert!(export::check_destination(&d.join("in"), std::path::Path::new("relative"), 1).is_err());
    assert!(export::check_destination(&d.join("in"), &d.join("out"), u64::MAX).is_err());
    assert!(export::check_destination(&d.join("in"), &d.join("out/new"), 1).is_ok());
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(d.join("in"), d.join("sneaky")).unwrap();
        assert!(export::check_destination(&d.join("in"), &d.join("sneaky/x"), 1).is_err());
    }
    fs::remove_dir_all(d).unwrap();
}
