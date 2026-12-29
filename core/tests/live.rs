//! The real engine against a real directory: after any change, the index must
//! equal what is on disk.

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;
use std::time::{Duration, Instant};
use zenbu_core::{Config, Engine, Request};

fn start(root: &Path, data: &Path, exclude: &[&str]) -> Engine {
    let e = Engine::start(Config {
        roots: vec![root.into()],
        exclude: exclude.iter().map(|s| s.to_string()).collect(),
        data_dir: data.into(),
        ..Default::default()
    })
    .unwrap();
    wait("first scan", || !e.status().scanning && e.status().entries > 0);
    e
}

fn wait(what: &str, mut ok: impl FnMut() -> bool) {
    let t = Instant::now();
    while !ok() {
        assert!(t.elapsed() < Duration::from_secs(20), "timed out: {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn indexed(e: &Engine) -> BTreeSet<(String, u64)> {
    let r = e.search(&Request { limit: 100_000, ..Default::default() });
    assert_eq!(r.total, r.hits.len());
    r.hits.into_iter().map(|h| (h.path, h.size)).collect()
}

fn on_disk(root: &Path) -> BTreeSet<(String, u64)> {
    let mut out = BTreeSet::new();
    let mut stack = vec![root.canonicalize().unwrap()];
    while let Some(d) = stack.pop() {
        for e in fs::read_dir(d).unwrap() {
            let e = e.unwrap();
            let m = e.path().symlink_metadata().unwrap();
            out.insert((e.path().to_string_lossy().into_owned(), if m.is_dir() { 0 } else { m.len() }));
            if m.is_dir() {
                stack.push(e.path());
            }
        }
    }
    out
}

fn wait_equal(e: &Engine, root: &Path, what: &str) {
    let t = Instant::now();
    loop {
        let (a, b) = (indexed(e), on_disk(root));
        if a == b {
            return;
        }
        assert!(
            t.elapsed() < Duration::from_secs(20),
            "{what}\nonly in index: {:?}\nonly on disk: {:?}",
            a.difference(&b).take(5).collect::<Vec<_>>(),
            b.difference(&a).take(5).collect::<Vec<_>>()
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn follows_changes() {
    let (root, data) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let r = root.path();
    fs::create_dir_all(r.join("書類/2026")).unwrap();
    fs::write(r.join("書類/2026/見積.pdf"), "x").unwrap();
    std::os::unix::fs::symlink(r, r.join("loop")).unwrap();
    let e = start(r, data.path(), &[]);
    wait_equal(&e, r, "initial");

    fs::write(r.join("new.txt"), "hello").unwrap();
    wait_equal(&e, r, "create");
    fs::write(r.join("new.txt"), "hello world").unwrap();
    wait_equal(&e, r, "grow");
    fs::rename(r.join("new.txt"), r.join("New.txt")).unwrap();
    wait_equal(&e, r, "case-only rename");
    fs::rename(r.join("書類"), r.join("移動先")).unwrap();
    wait_equal(&e, r, "directory rename");
    fs::write(r.join("移動先/2026/か\u{3099}.txt"), "nfd").unwrap();
    wait_equal(&e, r, "NFD name inside a renamed directory");
    fs::remove_file(r.join("New.txt")).unwrap();
    fs::create_dir(r.join("New.txt")).unwrap();
    wait_equal(&e, r, "file replaced by directory");
    fs::remove_dir_all(r.join("移動先")).unwrap();
    wait_equal(&e, r, "delete tree");
    e.stop();
}

#[test]
fn survives_a_burst() {
    let (root, data) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let r = root.path();
    let e = start_with_file(r, data.path());
    let mut seed = 7u32;
    let mut rnd = |m: u32| {
        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        (seed >> 16) % m
    };
    for i in 0..1500 {
        let d = r.join(format!("d{}/s{}", rnd(6), rnd(6)));
        let f = d.join(format!("f{}", rnd(10)));
        match rnd(6) {
            0 => drop(fs::remove_dir_all(r.join(format!("d{}", rnd(6))))),
            1 => drop(fs::remove_file(&f)),
            2 => drop(fs::rename(&d, r.join(format!("d{}", rnd(6))).join(format!("s{}", rnd(6))))),
            3 => drop(fs::rename(r.join(format!("d{}", rnd(6))), r.join(format!("d{}", rnd(6))))),
            _ => {
                let _ = fs::create_dir_all(&d);
                let _ = fs::write(&f, vec![0; i]);
            }
        }
    }
    wait_equal(&e, r, "burst");
    e.stop();
}

fn start_with_file(r: &Path, data: &Path) -> Engine {
    fs::write(r.join("seed"), "").unwrap();
    start(r, data, &[])
}

#[test]
fn restart_uses_snapshot_and_catches_up() {
    let (root, data) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let r = root.path();
    fs::write(r.join("before.txt"), "").unwrap();
    start(r, data.path(), &[]).stop();
    assert!(data.path().join("index.bin").exists());
    fs::write(r.join("while-closed.txt"), "").unwrap();
    let e = start(r, data.path(), &[]);
    wait_equal(&e, r, "after restart");
    e.stop();

    // A damaged snapshot is rebuilt, not fatal.
    fs::write(data.path().join("index.bin"), b"garbage").unwrap();
    let e = start(r, data.path(), &[]);
    wait_equal(&e, r, "after damage");
    e.stop();
}

#[test]
fn excluded_places_stay_out() {
    let (root, data) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let r = root.path();
    fs::create_dir_all(r.join("a/node_modules/x")).unwrap();
    fs::write(r.join("a/ok"), "").unwrap();
    let e = start(r, data.path(), &["node_modules"]);
    fs::write(r.join("a/node_modules/y"), "").unwrap();
    fs::create_dir_all(r.join("b/node_modules/z")).unwrap();
    fs::write(r.join("b/marker"), "").unwrap();
    wait("marker", || indexed(&e).iter().any(|(p, _)| p.ends_with("marker")));
    assert!(!indexed(&e).iter().any(|(p, _)| p.contains("node_modules")));
    e.stop();
}
