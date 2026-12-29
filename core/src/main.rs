//! `zenbu`: the engine without the app, for scripts, benchmarks and checks.

use std::io::{BufRead, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize};
use std::time::{Duration, Instant};
use zenbu_core::index::{Index, Meta};
use zenbu_core::scan::{self, Excludes, Progress};
use zenbu_core::search::Sort;
use zenbu_core::{engine, Config, Engine, Request};

const USAGE: &str = "\
zenbu index [ROOT..]       scan and save the index
zenbu search QUERY..       search the saved index (paths, one per line)
zenbu list ROOT            scan ROOT and print every path (for checking)
zenbu bench [ENTRIES]      measure searches on a synthetic index
zenbu serve-stdio ROOT     live engine; JSON requests in, responses out";

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let rest = args.get(1..).unwrap_or_default();
    let r = match args.first().map(String::as_str) {
        Some("index") => index(rest),
        Some("search") if !rest.is_empty() => search(&rest.join(" ")),
        Some("list") if rest.len() == 1 => list(&rest[0]),
        Some("bench") => bench(rest.first().and_then(|n| n.parse().ok()).unwrap_or(1_000_000)),
        Some("serve-stdio") if rest.len() == 1 => serve(&rest[0]),
        _ => Err(USAGE.into()),
    };
    if let Err(e) = r {
        eprintln!("{e}");
        std::process::exit(1);
    }
}

type Res = Result<(), Box<dyn std::error::Error>>;

fn full_scan(config: &Config) -> std::io::Result<Index> {
    scan::never_download_cloud_files();
    let progress = Progress { seen: AtomicUsize::new(0), cancel: AtomicBool::new(false) };
    scan::scan(&config.roots, &Excludes::new(&config.exclude), &engine::scan_pool()?, &progress)
}

fn index(roots: &[String]) -> Res {
    let mut config = Config::load()?;
    if !roots.is_empty() {
        config.roots = roots.iter().map(|r| PathBuf::from(r).canonicalize()).collect::<Result<_, _>>()?;
    }
    let t = Instant::now();
    let ix = full_scan(&config)?;
    let scanned = t.elapsed();
    ix.save(&config.index_file())?;
    println!("{} entries in {:.2?}, {} MB in memory", ix.len(), scanned, ix.memory_bytes() / 1_000_000);
    Ok(())
}

fn search(q: &str) -> Res {
    let ix = Index::load(&Config::load()?.index_file()).map_err(|e| format!("{e} (run `zenbu index` first)"))?;
    let r = engine::run_search(&ix, &Request { query: q.into(), ..Default::default() });
    if let Some(e) = r.error {
        return Err(e.into());
    }
    let mut out = std::io::stdout().lock();
    for h in &r.hits {
        if writeln!(out, "{}", h.path).is_err() {
            return Ok(()); // e.g. piped into head
        }
    }
    eprintln!("{} matches in {:.2} ms", r.total, r.micros as f64 / 1000.0);
    Ok(())
}

fn list(root: &str) -> Res {
    let config = Config { roots: vec![PathBuf::from(root).canonicalize()?], ..Default::default() };
    let ix = full_scan(&config)?;
    let mut out = std::io::BufWriter::new(std::io::stdout().lock());
    for id in 0..ix.slots() as u32 {
        writeln!(out, "{}", ix.path(id))?;
    }
    Ok(())
}

fn serve(root: &str) -> Res {
    let e = Engine::start(Config { roots: vec![root.into()], ..Default::default() })?;
    let mut out = std::io::stdout();
    for line in std::io::stdin().lock().lines() {
        let line = line?;
        let reply = if line == "status" {
            serde_json::to_string(&e.status())?
        } else {
            serde_json::to_string(&e.search(&serde_json::from_str(&line)?))?
        };
        writeln!(out, "{reply}")?;
        out.flush()?;
    }
    e.stop();
    Ok(())
}

fn bench(n: usize) -> Res {
    let words = [
        "report", "invoice", "IMG_", "見積書", "議事録", "スクリーンショット", "設計", "main", "index", "test", "config",
        "final", "データ", "backup", "README", "ガイド", "photo", "会議", "draft", "util",
    ];
    let exts = ["pdf", "txt", "rs", "png", "xlsx", "js", "docx", "json", "md", "jpg"];
    let mut seed = 42u64;
    let mut rnd = move |m: usize| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed % m as u64) as usize
    };
    let t = Instant::now();
    let mut ix = Index::new();
    let mut dirs = vec![ix.add_root("/")?];
    for i in 1..n {
        let dir = i % 8 == 0;
        let name = if dir {
            format!("{}-{i}", words[rnd(words.len())])
        } else {
            format!("{}_{}{i}.{}", words[rnd(words.len())], words[rnd(words.len())], exts[rnd(exts.len())])
        };
        let parent = dirs[dirs.len() - 1 - rnd(dirs.len().min(5000))];
        let meta = Meta { dir, size: rnd(50_000_000) as u64, mtime: 1_700_000_000 + rnd(90_000_000) as i64 };
        let id = ix.insert(parent, &name, meta)?;
        if dir {
            dirs.push(id);
        }
    }
    println!("{n} entries built in {:.2?}, {} MB in memory", t.elapsed(), ix.memory_bytes() / 1_000_000);

    let dir = std::env::temp_dir().join(format!("zenbu-bench-{}", std::process::id()));
    std::fs::create_dir_all(&dir)?;
    let file = dir.join("index.bin");
    let t = Instant::now();
    ix.save(&file)?;
    let saved = t.elapsed();
    let t = Instant::now();
    let loaded = Index::load(&file)?;
    println!("save {saved:.2?}, load {:.2?}", t.elapsed());
    std::fs::remove_dir_all(&dir)?;
    drop(loaded);

    println!("{:<34}{:>10}{:>10}{:>10}", "query", "matches", "p50 ms", "p95 ms");
    let mut worst = Duration::ZERO;
    for (q, sort) in [
        ("", Sort::Relevance),
        ("e", Sort::Relevance),
        ("e", Sort::Name),
        ("e", Sort::Path),
        ("report", Sort::Relevance),
        ("みつもり", Sort::Relevance),
        ("ｽｸﾘｰﾝｼｮｯﾄ png", Sort::Relevance),
        ("gaido", Sort::Relevance),
        ("invoice9999", Sort::Relevance),
        ("ext:pdf size:>10mb 議事録", Sort::Size),
        ("path:backup report", Sort::Relevance),
        ("*.rs !test", Sort::Relevance),
        ("regex:^img_.*\\d{5}", Sort::Relevance),
    ] {
        let req = Request { query: q.into(), sort, ..Default::default() };
        let mut times = vec![];
        let mut total = 0;
        for _ in 0..30 {
            let t = Instant::now();
            total = engine::run_search(&ix, &req).total;
            times.push(t.elapsed());
        }
        times.sort();
        let ms = |d: Duration| d.as_secs_f64() * 1000.0;
        println!("{:<34}{total:>10}{:>10.2}{:>10.2}", format!("{q} [{sort:?}]"), ms(times[15]), ms(times[28]));
        worst = worst.max(times[28]);
    }
    println!("worst p95: {worst:.2?}");
    // Set by CI: fail when a change makes any query slower than the target.
    if let Some(limit) = std::env::var("ZENBU_BENCH_MAX_MS").ok().and_then(|v| v.parse().ok()) {
        if worst > Duration::from_millis(limit) {
            return Err(format!("too slow: worst p95 {worst:.2?} > {limit} ms").into());
        }
    }
    Ok(())
}
