//! Compares our model code with the original, and measures guessing.
//! Needs files that `.github/workflows/lab.yml` makes; does nothing without them.

use std::time::{Duration, Instant};
use zenbu_core::guess::{Embed, Guesser};
use zenbu_core::model::Model;
use zenbu_core::{Config, Engine};

fn model() -> Option<Model> {
    let file = std::env::var_os("ZENBU_MODEL")?;
    Some(Model::load(&std::fs::read(file).unwrap()).unwrap())
}

#[test]
fn agrees_with_the_original() {
    let (Some(m), Ok(file)) = (model(), std::env::var("ZENBU_MODEL_ORIGINAL")) else { return };
    let cases: serde_json::Value = serde_json::from_slice(&std::fs::read(file).unwrap()).unwrap();
    let mut wrong = 0;
    for c in cases.as_array().unwrap() {
        let text = c["text"].as_str().unwrap();
        let tokens: Vec<u32> = serde_json::from_value(c["tokens"].clone()).unwrap();
        let vector: Vec<f32> = serde_json::from_value(c["vector"].clone()).unwrap();
        let ours = m.tokens(text);
        let same: f32 = m.embed(&[text])[0].iter().zip(&vector).map(|(a, b)| a * b).sum();
        // Ours cuts long input, on purpose.
        let cut = tokens.len() > ours.len() && ours.len() == 48;
        if !cut && (ours != tokens || same < 0.999) {
            println!("DIFFERENT {text:?} {same:.5}\n  ours     {ours:?}\n  original {tokens:?}");
            wrong += 1;
        }
    }
    assert_eq!(wrong, 0);
}

#[test]
fn a_damaged_model_is_refused() {
    assert!(Model::load(b"").is_err());
    assert!(Model::load(b"ZGUESS\x00\x01\xff\xff\xff\xff").is_err());
    let Some(file) = std::env::var_os("ZENBU_MODEL") else { return };
    let good = std::fs::read(file).unwrap();
    for n in [100, 1_000_000, good.len() - 1] {
        assert!(Model::load(&good[..n]).is_err());
    }
}

#[test]
fn measure() {
    let Some(m) = model() else { return };
    let data: serde_json::Value = serde_json::from_str(include_str!("../../lab/data.json")).unwrap();
    let many: Vec<String> = (0..2000).map(|i| format!("{}の資料 {}", ["会議", "旅行", "請求", "写真"][i % 4], i)).collect();
    let t = Instant::now();
    many.chunks(16).for_each(|c| drop(m.subjects(c)));
    println!("RESULT one thread: {:.0} names/s", 2000.0 / t.elapsed().as_secs_f64());
    let t = Instant::now();
    (0..50).for_each(|i| drop(m.question(&format!("旅行のしおり{i}"))));
    println!("RESULT question: {:.1} ms", t.elapsed().as_secs_f64() * 20.0);

    for set in ["tune", "test"] {
        let d = &data[set];
        let home = tempfile::tempdir().unwrap();
        let (root, own) = (home.path().join("home").canonicalize(), home.path().join("data"));
        let root = root.unwrap_or_else(|_| {
            std::fs::create_dir(home.path().join("home")).unwrap();
            home.path().join("home").canonicalize().unwrap()
        });
        for f in d["files"].as_array().unwrap() {
            std::fs::write(root.join(f.as_str().unwrap()), "").unwrap();
        }
        let engine = Engine::start(Config { roots: vec![root.clone()], data_dir: own.clone(), ..Default::default() }).unwrap();
        let g = Guesser::start(engine.reader(), root, Box::new(model().unwrap()), 1, own.join("v.bin"));
        let until = Instant::now() + Duration::from_secs(60);
        while g.progress().total == 0 || g.progress().done < g.progress().total {
            assert!(Instant::now() < until);
            std::thread::sleep(Duration::from_millis(20));
        }
        let ask = |q: &str| g.guess(q).hits.into_iter().map(|h| h.name).collect::<Vec<_>>();
        let (mut first, mut three, mut any, mut shown) = (0, 0, 0, 0);
        let queries = d["queries"].as_array().unwrap();
        for q in queries {
            let phrase = q[0].as_str().unwrap();
            let want: Vec<&str> = q[1].as_array().unwrap().iter().map(|w| w.as_str().unwrap()).collect();
            let got = ask(phrase);
            let good = |n: usize| got.iter().take(n).any(|g| want.contains(&g.as_str()));
            first += usize::from(good(1));
            three += usize::from(good(3));
            any += usize::from(good(20));
            shown += got.len();
            if !good(1) {
                println!("  MISS {phrase} -> {:?}", &got[..got.len().min(4)]);
            }
        }
        println!("RESULT {set}: first {first}, top3 {three}, anywhere {any} of {}; {:.1} shown", queries.len(), shown as f32 / queries.len() as f32);
        for q in d["nothing"].as_array().into_iter().flatten() {
            println!("RESULT nothing {} -> {:?}", q, ask(q.as_str().unwrap()));
        }
        // Raw closeness, to choose LEAST and SPREAD from (by looking at tune only).
        {
            let files: Vec<&str> = d["files"].as_array().unwrap().iter().map(|f| f.as_str().unwrap()).collect();
            println!("RESULT largest component {:.2}", m.subjects(&files.iter().map(|f| f.to_string()).collect::<Vec<_>>()).iter().flatten().fold(0f32, |a, b| a.max(b.abs())));
            let vs = m.subjects(&files.iter().map(|f| f.rsplit_once('.').unwrap().0.to_string()).collect::<Vec<_>>());
            let nothing = d["nothing"].as_array().into_iter().flatten().map(|q| serde_json::json!([q, []]));
            for q in queries.iter().cloned().chain(nothing) {
                let v = m.question(q[0].as_str().unwrap());
                let mut s: Vec<(f32, &str)> = vs.iter().zip(&files).map(|(x, f)| (x.iter().zip(&v).map(|(a, b)| a * b).sum(), *f)).collect();
                s.sort_by(|a, b| b.0.total_cmp(&a.0));
                let show: Vec<String> = s.iter().take(6).chain(&s[25..26]).map(|(x, f)| format!("{x:.3} {f}{}", if q[1].as_array().unwrap().iter().any(|w| w == f) { "*" } else { "" })).collect();
                println!("  CLOSE {} | {}", q[0], show.join(" | "));
            }
        }
        drop(g);
        engine.stop();
    }
}
