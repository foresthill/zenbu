//! Lab: finds files by meaning. "税金" suggests 確定申告.pdf.
//!
//! These are guesses, so they never mix with, delay or replace search results.
//! Everything runs on this computer; names are not sent anywhere.
//!
//! A phrase is read in three parts: when ("去年の"), what sort of file ("動画")
//! and the subject. Only the subject needs the model.

use crate::engine::Reader;
use crate::index::{Index, DEAD, NONE};
use crate::query;
use crate::search::{self, Hit};
use chrono::{Datelike, Local, NaiveDate};
use rayon::prelude::*;
use serde::Serialize;
use std::collections::{HashMap, HashSet};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};
use unicode_normalization::UnicodeNormalization;

/// Different subjects kept in the dictionary, newest files first.
const MAX_SUBJECTS: usize = 100_000;
const LIMIT: usize = 20;
/// Files shown per subject: fifty invoices should not hide everything else.
const PER_SUBJECT: usize = 3;
const SETTLE: Duration = Duration::from_secs(60);
const MAGIC: &[u8; 8] = b"ZVECS\x00\x00\x01";
/// Maps vector components, rarely beyond ±0.3, onto a byte.
const SCALE: f32 = 400.0;

/// Turns phrases into vectors of length 1.
pub trait Embed: Send + Sync {
    fn dim(&self) -> usize;
    fn subjects(&self, texts: &[String]) -> Vec<Vec<f32>>;
    fn question(&self, text: &str) -> Vec<f32>;
}

impl Embed for crate::model::Model {
    fn dim(&self) -> usize {
        self.dim()
    }
    fn subjects(&self, texts: &[String]) -> Vec<Vec<f32>> {
        let mut v = self.embed(&texts.iter().map(|t| format!("検索文書: {t}")).collect::<Vec<_>>());
        v.iter_mut().for_each(|v| apart(v, &self.centres[0]));
        v
    }
    fn question(&self, text: &str) -> Vec<f32> {
        let mut v = self.embed(&[format!("検索クエリ: {text}")]).remove(0);
        apart(&mut v, &self.centres[1]);
        v
    }
}

/// Takes out what every phrase shares, so that only the differences are compared.
fn apart(v: &mut [f32], centre: &[f32]) {
    v.iter_mut().zip(centre).for_each(|(a, c)| *a -= c);
    let length = v.iter().map(|a| a * a).sum::<f32>().sqrt().max(1e-6);
    v.iter_mut().for_each(|a| *a /= length);
}

// ---- What a file is about

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Sort {
    Photo,
    Video,
    Sound,
    Slides,
    Sheet,
    Code,
}

const SORTS: [(Sort, &[&str], &[&str]); 6] = [
    (
        Sort::Photo,
        &["写真", "画像", "イラスト", "スクショ"],
        &["jpg", "jpeg", "png", "heic", "heif", "gif", "webp", "tif", "tiff", "raw", "dng", "cr2", "nef", "arw", "svg", "psd", "ai", "bmp"],
    ),
    (Sort::Video, &["動画", "映像", "ビデオ", "ムービー"], &["mov", "mp4", "m4v", "avi", "mkv", "webm", "mts"]),
    (Sort::Sound, &["音楽", "音声", "録音", "音源", "曲"], &["mp3", "wav", "m4a", "aac", "aif", "aiff", "flac", "ogg", "mid", "logicx", "band"]),
    (Sort::Slides, &["プレゼン", "スライド"], &["key", "ppt", "pptx"]),
    (Sort::Sheet, &["エクセル", "表計算", "スプレッドシート"], &["xls", "xlsx", "numbers", "csv"]),
    (
        Sort::Code,
        &["ソースコード", "ソース", "プログラム", "コード"],
        &["rs", "py", "js", "ts", "tsx", "jsx", "go", "c", "h", "cpp", "swift", "java", "kt", "rb", "php", "sh", "html", "css", "json", "toml", "yaml", "yml", "sql"],
    ),
];

const DOCUMENTS: [&str; 19] = [
    "pdf", "doc", "docx", "pages", "txt", "md", "rtf", "odt", "epub", "eml", "zip", "graffle", "sketch", "fig", "xd", "indd", "drawio", "ics", "vcf",
];

fn sort_of(ext: &str) -> Option<Sort> {
    SORTS.iter().find(|s| s.2.contains(&ext)).map(|s| s.0)
}

fn split(name: &str) -> (&str, String) {
    match name.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() && ext.len() <= 8 => (stem, ext.to_ascii_lowercase()),
        _ => (name, String::new()),
    }
}

/// The words of a name, without numbers, versions and what cameras make up.
/// Names that say nothing ("IMG_2041") give `None`.
fn subject(name: &str, dir: bool) -> Option<String> {
    let (stem, ext) = if dir { (name, String::new()) } else { split(name) };
    // Code is found by sort only: its names rarely describe anything in words.
    if !dir && !DOCUMENTS.contains(&ext.as_str()) && sort_of(&ext).is_none_or(|s| s == Sort::Code) {
        return None;
    }
    let text: String = stem.nfkc().map(|c| if c.is_alphabetic() || c == 'ー' || c == '々' { c } else { ' ' }).collect();
    let made_up = ["img", "dsc", "dscf", "dscn", "pxl", "mvi", "gopr", "mov", "vid", "image", "copy", "final", "ver", "v", "rev", "untitled", "のコピー"];
    let words: Vec<&str> = text
        .split_whitespace()
        .filter(|w| !made_up.contains(&w.to_lowercase().as_str()))
        // Left over from a date such as 2026年12月3日.
        .filter(|w| !matches!(*w, "年" | "月" | "日" | "時" | "分" | "秒" | "版"))
        .collect();
    let text = words.join(" ");
    // One kanji can be a word; one or two Latin letters are not.
    let weight: usize = text.chars().map(|c| if c.is_ascii() { 1 } else { 3 }).sum();
    (weight >= 3 && text.len() <= 200).then_some(text)
}

// ---- What a phrase asks for

#[derive(Debug, Default, PartialEq)]
struct Wish {
    when: Option<(i64, i64)>,
    sort: Option<Sort>,
    subject: String,
    /// The conditions in words, to show on screen.
    notes: Vec<String>,
}

fn read_wish(phrase: &str, today: NaiveDate) -> Wish {
    let mut w = Wish::default();
    let mut s: String = phrase.nfkc().collect();
    for filler in ["えーっと", "えーと", "えっと", "ええと", "あのー", "たしか", "確か"] {
        if let Some(rest) = s.trim_start().strip_prefix(filler) {
            s = rest.trim_start_matches(['、', ',', ' ', '。']).to_string();
        }
    }

    for (word, filter) in [
        ("一昨年", format!("{}", today.year() - 2)),
        ("おととし", format!("{}", today.year() - 2)),
        ("昨年", "去年".into()),
        ("去年", "去年".into()),
        ("今年", "今年".into()),
        ("先月", "先月".into()),
        ("今月", "今月".into()),
        ("先週", "先週".into()),
        ("今週", "今週".into()),
        ("昨日", "昨日".into()),
        ("きのう", "昨日".into()),
        ("今日", "今日".into()),
        ("最近", "last30days".into()),
        ("この前", "last30days".into()),
    ] {
        if let Some(at) = s.find(word) {
            w.when = query::date(&filter, today).ok().flatten();
            w.notes.push(word.into());
            cut(&mut s, at, word.len());
            break;
        }
    }
    if w.when.is_none() {
        if let Some((at, len, filter)) = numbered_date(&s, today) {
            w.when = query::date(&filter, today).ok().flatten();
            if w.when.is_some() {
                w.notes.push(s[at..at + len].into());
                cut(&mut s, at, len);
            }
        }
    }

    // Only at the end, as in "運動会の動画"; "写真の整理メモ" is not about a photo.
    let end = s.trim_end().trim_end_matches("ファイル").trim_end_matches("データ").trim_end_matches('の').to_string();
    for (sort, words, _) in SORTS {
        if let Some(word) = words.iter().find(|x| end.ends_with(**x)) {
            w.sort = Some(sort);
            w.notes.push((*word).into());
            s = end[..end.len() - word.len()].trim_end().trim_end_matches('の').into();
            break;
        }
    }
    w.subject = s.trim().into();
    w
}

/// Removes a word and the particle that tied it to the rest.
fn cut(s: &mut String, at: usize, len: usize) {
    let rest = s[at + len..].trim_start();
    let rest = ["の", "に", "、"].iter().find_map(|p| rest.strip_prefix(p)).unwrap_or(rest);
    *s = format!("{}{}", &s[..at], rest);
}

/// 2025年 / 2025年3月 / 3月 (the latest one) / 2年前 / 3ヶ月前.
fn numbered_date(s: &str, today: NaiveDate) -> Option<(usize, usize, String)> {
    let at = s.find(|c: char| c.is_ascii_digit())?;
    let number = |s: &str| -> Option<(i32, usize)> {
        let n = s.find(|c: char| !c.is_ascii_digit()).unwrap_or(s.len());
        Some((s[..n].parse().ok()?, n))
    };
    let (n, used) = number(&s[at..])?;
    let rest = &s[at + used..];
    let found = |unit: &str, filter: String| Some((at, used + unit.len(), filter));
    let (year, month) = (today.year(), today.month() as i32);
    if rest.starts_with("年前") {
        return found("年前", format!("{}", year - n));
    }
    if let Some(unit) = ["ヶ月前", "か月前", "カ月前", "ケ月前"].iter().find(|u| rest.starts_with(**u)) {
        let m = year * 12 + month - 1 - n;
        return found(unit, format!("{}-{}", m.div_euclid(12), m.rem_euclid(12) + 1));
    }
    if let (Some(after), 1900..=9999) = (rest.strip_prefix('年'), n) {
        if let Some((m, digits)) = number(after) {
            if after[digits..].starts_with('月') {
                return Some((at, used + "年月".len() + digits, format!("{n}-{m}")));
            }
        }
        return found("年", format!("{n}"));
    }
    if rest.starts_with('月') && (1..=12).contains(&n) {
        return found("月", format!("{}-{n}", if n > month { year - 1 } else { year }));
    }
    None
}

// ---- The dictionary

fn hash(text: &str) -> u64 {
    // FNV-1a: fixed for ever, unlike the standard library's, because it is saved.
    text.bytes().fold(0xcbf2_9ce4_8422_2325, |h, b| (h ^ u64::from(b)).wrapping_mul(0x100_0000_01b3))
}

/// Vectors by subject. Holds hashes, not names.
#[derive(Default)]
struct Vectors {
    dim: usize,
    at: HashMap<u64, u32>,
    data: Vec<i8>,
}

impl Vectors {
    fn insert(&mut self, key: u64, v: &[f32]) {
        if let std::collections::hash_map::Entry::Vacant(e) = self.at.entry(key) {
            e.insert((self.data.len() / self.dim) as u32);
            self.data.extend(v.iter().map(|x| (x * SCALE).round().clamp(-127.0, 127.0) as i8));
        }
    }

    fn get(&self, key: u64) -> Option<&[i8]> {
        self.at.get(&key).map(|i| &self.data[*i as usize * self.dim..][..self.dim])
    }

    fn keep(&mut self, wanted: &HashSet<u64>) {
        let mut out = Vectors { dim: self.dim, ..Default::default() };
        for k in wanted {
            if let Some(v) = self.get(*k) {
                out.at.insert(*k, (out.data.len() / self.dim) as u32);
                out.data.extend_from_slice(v);
            }
        }
        *self = out;
    }

    fn save(&self, file: &Path, model: u32) -> io::Result<()> {
        use std::os::unix::fs::OpenOptionsExt;
        let mut b = MAGIC.to_vec();
        for n in [model, self.dim as u32, self.at.len() as u32] {
            b.extend(n.to_le_bytes());
        }
        let mut keys = vec![0; self.at.len()];
        self.at.iter().for_each(|(k, i)| keys[*i as usize] = *k);
        keys.iter().for_each(|k: &u64| b.extend(k.to_le_bytes()));
        b.extend(self.data.iter().map(|x| *x as u8));
        b.extend(crc32fast::hash(&b).to_le_bytes());
        let tmp = file.with_extension("tmp");
        let _ = std::fs::remove_file(&tmp);
        let mut f = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&tmp)?;
        f.write_all(&b)?;
        std::fs::rename(tmp, file)
    }

    /// Anything unexpected means starting over, which only costs time.
    fn load(file: &Path, model: u32, dim: usize) -> Option<Vectors> {
        let data = std::fs::read(file).ok()?;
        let (body, crc) = data.split_at_checked(data.len().checked_sub(4)?)?;
        let rest = body.strip_prefix(MAGIC)?;
        if crc32fast::hash(body).to_le_bytes() != crc || rest.len() < 12 {
            return None;
        }
        let n = |i: usize| u32::from_le_bytes(rest[i * 4..][..4].try_into().unwrap());
        let count = n(2) as usize;
        if n(0) != model || n(1) as usize != dim || rest.len() - 12 != count.checked_mul(8 + dim)? {
            return None;
        }
        let (keys, data) = rest[12..].split_at(count * 8);
        let at = keys.as_chunks().0.iter().enumerate().map(|(i, k)| (u64::from_le_bytes(*k), i as u32)).collect();
        Some(Vectors { dim, at, data: data.iter().map(|x| *x as i8).collect() })
    }
}

fn close(a: &[i8], b: &[i8]) -> f32 {
    let sum: i32 = a.iter().zip(b).map(|(x, y)| i32::from(*x) * i32::from(*y)).sum();
    sum as f32 / (SCALE * SCALE)
}

/// Entries worth guessing: what people keep in their home folder, without
/// hidden places, app internals and development folders.
fn places(ix: &Index, home: &Path) -> Vec<u32> {
    let mut ok = vec![false; ix.slots()];
    let Some(home) = ix.lookup(home).or_else(|| ix.roots().find(|r| Path::new(ix.name(*r)).starts_with(home))) else {
        return vec![];
    };
    ok[home as usize] = true;
    let library = ix.children(home).find(|c| ix.name(*c) == "Library");
    let mut out = vec![];
    // Parents come first in the index, so one pass is enough.
    for id in home + 1..ix.slots() as u32 {
        let p = ix.parent[id as usize];
        if p == NONE || ix.flags[id as usize] & DEAD != 0 {
            continue;
        }
        let name = ix.name(id);
        // iCloud Drive lives inside Library, which is otherwise skipped.
        let cloud = Some(p) == library && name == "Mobile Documents";
        let inside = |ends: &[&str]| ends.iter().any(|e| ix.name(p).ends_with(e));
        let skip = name.starts_with('.')
            || matches!(name, "Library" | "node_modules" | "__pycache__" | "DerivedData" | "target" | "vendor" | "venv" | "Pods")
            || inside(&[".app", ".framework", ".bundle", ".photoslibrary", ".xcodeproj", ".logicx", ".band", ".key", ".pages", ".numbers"]);
        ok[id as usize] = cloud || (ok[p as usize] && !skip);
        if ok[id as usize] && !cloud {
            out.push(id);
        }
    }
    out
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct Guesses {
    pub hits: Vec<Hit>,
    /// How the phrase was read, e.g. "去年・動画".
    pub note: String,
    pub micros: u64,
}

#[derive(Clone, Copy, Debug, Default, Serialize)]
pub struct Progress {
    pub done: usize,
    pub total: usize,
    /// Left out because the dictionary is full.
    pub skipped: usize,
}

struct State {
    reader: Reader,
    home: PathBuf,
    model: Box<dyn Embed>,
    vectors: RwLock<Vectors>,
    /// (subject, entry). An id may be stale; the hash is checked again when used.
    files: RwLock<Vec<(u64, u32)>>,
    done: AtomicUsize,
    total: AtomicUsize,
    skipped: AtomicUsize,
    stop: AtomicBool,
}

pub struct Guesser {
    state: Arc<State>,
    worker: Option<std::thread::JoinHandle<()>>,
}

impl Guesser {
    /// `tag` identifies the model; vectors made by another one are discarded.
    pub fn start(reader: Reader, home: PathBuf, model: Box<dyn Embed>, tag: u32, file: PathBuf) -> Guesser {
        let dim = model.dim();
        let vectors = Vectors::load(&file, tag, dim).unwrap_or(Vectors { dim, ..Default::default() });
        let state = Arc::new(State {
            reader,
            home,
            model,
            vectors: RwLock::new(vectors),
            files: RwLock::default(),
            done: AtomicUsize::new(0),
            total: AtomicUsize::new(0),
            skipped: AtomicUsize::new(0),
            stop: AtomicBool::new(false),
        });
        let s = state.clone();
        let worker = std::thread::Builder::new().name("zenbu-guess".into()).spawn(move || s.run(&file, tag)).ok();
        Guesser { state, worker }
    }

    pub fn progress(&self) -> Progress {
        let n = |a: &AtomicUsize| a.load(Ordering::Relaxed);
        Progress { done: n(&self.state.done), total: n(&self.state.total), skipped: n(&self.state.skipped) }
    }

    pub fn guess(&self, phrase: &str) -> Guesses {
        self.state.guess(phrase, Local::now().date_naive())
    }
}

impl Drop for Guesser {
    fn drop(&mut self) {
        self.state.stop.store(true, Ordering::Relaxed);
        if let Some(w) = self.worker.take() {
            let _ = w.join();
        }
    }
}

impl State {
    fn stopped(&self) -> bool {
        self.stop.load(Ordering::Relaxed)
    }

    fn run(&self, file: &Path, tag: u32) {
        // Two threads: this is never urgent, and the computer is in use.
        let Ok(pool) = rayon::ThreadPoolBuilder::new().num_threads(2).build() else { return };
        let (mut seen, mut last) = (0, None::<Instant>);
        while !self.stopped() {
            let revision = self.reader.revision();
            let due = last.is_none_or(|t| t.elapsed() >= SETTLE);
            if revision == seen || !due || self.reader.is_scanning() {
                std::thread::sleep(Duration::from_millis(200));
                continue;
            }
            (seen, last) = (revision, Some(Instant::now()));
            if self.follow(&pool) {
                let _ = self.vectors.read().unwrap().save(file, tag); // Made again next time if this fails.
            }
        }
    }

    /// Brings the dictionary in step with the index. True if it changed.
    fn follow(&self, pool: &rayon::ThreadPool) -> bool {
        let mut files: Vec<(u64, u32)> = vec![];
        let mut subjects: HashMap<u64, (i64, String)> = HashMap::new();
        self.reader.read(|ix| {
            for id in places(ix, &self.home) {
                let Some(text) = subject(ix.name(id), ix.is_dir(id)) else { continue };
                let (key, mtime) = (hash(&text), ix.mtime[id as usize]);
                files.push((key, id));
                let e = subjects.entry(key).or_insert((mtime, text));
                e.0 = e.0.max(mtime);
            }
        });
        let mut newest: Vec<(i64, u64, String)> = subjects.into_iter().map(|(k, (t, s))| (t, k, s)).collect();
        newest.sort_unstable_by(|a, b| b.cmp(a));
        self.skipped.store(newest.len().saturating_sub(MAX_SUBJECTS), Ordering::Relaxed);
        newest.truncate(MAX_SUBJECTS);

        let missing: Vec<(u64, String)> = {
            let v = self.vectors.read().unwrap();
            newest.iter().filter(|n| !v.at.contains_key(&n.1)).map(|n| (n.1, n.2.clone())).collect()
        };
        self.total.store(newest.len(), Ordering::Relaxed);
        self.done.store(newest.len() - missing.len(), Ordering::Relaxed);
        *self.files.write().unwrap() = files;

        for (i, group) in missing.chunks(64).enumerate() {
            if self.stopped() {
                return i > 0;
            }
            let made: Vec<(u64, Vec<f32>)> = pool.install(|| {
                group
                    .par_chunks(16)
                    .flat_map_iter(|c| {
                        let texts: Vec<String> = c.iter().map(|x| x.1.clone()).collect();
                        c.iter().map(|x| x.0).zip(self.model.subjects(&texts)).collect::<Vec<_>>()
                    })
                    .collect()
            });
            let mut v = self.vectors.write().unwrap();
            made.iter().for_each(|(k, x)| v.insert(*k, x));
            self.done.fetch_add(made.len(), Ordering::Relaxed);
        }

        let mut v = self.vectors.write().unwrap();
        let stale = v.at.len() > newest.len() * 2;
        if stale {
            v.keep(&newest.iter().map(|n| n.1).collect());
        }
        stale || !missing.is_empty()
    }

    fn guess(&self, phrase: &str, today: NaiveDate) -> Guesses {
        let t = Instant::now();
        let wish = read_wish(phrase, today);
        let note = wish.notes.join("・");
        let done = |hits| Guesses { hits, note: note.clone(), micros: t.elapsed().as_micros() as u64 };
        if wish.subject.is_empty() && wish.sort.is_none() {
            return done(vec![]); // "去年" alone is a job for dm:.
        }
        let fits = |ix: &Index, id: u32| {
            wish.when.is_none_or(|(a, b)| (a..b).contains(&ix.mtime[id as usize]))
                && wish.sort.is_none_or(|s| !ix.is_dir(id) && sort_of(&split(ix.name(id)).1) == Some(s))
        };

        let ids: Vec<u32> = if wish.subject.is_empty() {
            // "写真": nothing to guess, just the newest ones.
            self.reader.read(|ix| {
                let mut ids: Vec<u32> = places(ix, &self.home).into_iter().filter(|id| fits(ix, *id)).collect();
                ids.sort_unstable_by_key(|id| std::cmp::Reverse(ix.mtime[*id as usize]));
                ids.truncate(LIMIT);
                ids
            })
        } else {
            let q: Vec<i8> = self
                .model
                .question(&wish.subject)
                .iter()
                .map(|x| (x * SCALE).round().clamp(-127.0, 127.0) as i8)
                .collect();
            let score: HashMap<u64, f32> = {
                let v = self.vectors.read().unwrap();
                let mut all: Vec<(u64, f32)> =
                    v.at.par_iter().map(|(k, i)| (*k, close(&q, &v.data[*i as usize * v.dim..][..v.dim]))).collect();
                all.sort_unstable_by(|a, b| b.1.total_cmp(&a.1));
                // Conditions remove many, so start from more than will be shown.
                all.truncate(if wish.when.is_some() || wish.sort.is_some() { usize::MAX } else { 400 });
                all.into_iter().collect()
            };
            let files = self.files.read().unwrap();
            self.reader.read(|ix| {
                let mut found: Vec<(f32, i64, u64, u32)> = files
                    .iter()
                    .filter_map(|(k, id)| {
                        let s = *score.get(k)?;
                        // The index may have changed since the list was made.
                        let i = *id as usize;
                        let valid = i < ix.slots()
                            && ix.flags[i] & DEAD == 0
                            && subject(ix.name(*id), ix.is_dir(*id)).is_some_and(|t| hash(&t) == *k)
                            && fits(ix, *id);
                        valid.then(|| (s, ix.mtime[i], *k, *id))
                    })
                    .collect();
                found.sort_unstable_by(|a, b| b.0.total_cmp(&a.0).then(b.1.cmp(&a.1)));
                let mut shown: HashMap<u64, usize> = HashMap::new();
                let best = found.first().map_or(0.0, |f| f.0);
                found
                    .into_iter()
                    .take_while(|f| f.0 >= best - SPREAD && f.0 >= LEAST)
                    .filter(|f| {
                        let n = shown.entry(f.2).or_default();
                        *n += 1;
                        *n <= PER_SUBJECT
                    })
                    .take(LIMIT)
                    .map(|f| f.3)
                    .collect()
            })
        };
        let plain = query::Query::default();
        done(self.reader.read(|ix| {
            ids.iter().filter(|id| (**id as usize) < ix.slots()).map(|id| search::hit(ix, &plain, *id)).collect()
        }))
    }
}

/// Guesses further than this from the best one are noise (see lab/README.md).
const SPREAD: f32 = 0.15;
const LEAST: f32 = 0.2;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn subjects() {
        let s = |n| subject(n, false);
        assert_eq!(s("請求書_2026-12.pdf").as_deref(), Some("請求書"));
        assert_eq!(s("か\u{3099}いど_v3_final.pdf").as_deref(), Some("がいど"));
        assert_eq!(s("invoice_template.xlsx").as_deref(), Some("invoice template"));
        assert_eq!(s("スクリーンショット 2026-12-28 10.11.12.png").as_deref(), Some("スクリーンショット"));
        for none in ["IMG_2041.HEIC", "DSC00123.JPG", "main.rs", "a.pdf", "2026年12月3日.pdf", "x.unknown", ".pdf"] {
            assert_eq!(s(none), None, "{none}");
        }
        assert_eq!(subject("京都旅行.2025", true).as_deref(), Some("京都旅行"));
    }

    #[test]
    fn wishes() {
        let today = NaiveDate::from_ymd_opt(2027, 1, 15).unwrap();
        let read = |s: &str| {
            let w = read_wish(s, today);
            (w.subject, w.sort, w.notes.join("・"))
        };
        let want = |s: &str, sort, n: &str| (s.to_string(), sort, n.to_string());
        assert_eq!(read("税金"), want("税金", None, ""));
        assert_eq!(read("えーっと、子どもが走ってる動画"), want("子どもが走ってる", Some(Sort::Video), "動画"));
        assert_eq!(read("去年の京都旅行の写真"), want("京都旅行", Some(Sort::Photo), "去年・写真"));
        assert_eq!(read("写真"), want("", Some(Sort::Photo), "写真"));
        assert_eq!(read("写真の整理メモ"), want("写真の整理メモ", None, ""));
        assert_eq!(read("3月に作った見積"), want("作った見積", None, "3月"));
        assert_eq!(read("2025年12月の請求書"), want("請求書", None, "2025年12月"));
        assert_eq!(read("４月会議"), want("会議", None, "4月"));
        assert_eq!(read("99999999999年"), want("99999999999年", None, ""));

        let when = |s: &str| read_wish(s, today).when;
        let date = |s: &str| query::date(s, today).unwrap();
        assert_eq!(when("3月の見積"), date("2026-3"));
        assert_eq!(when("1月の見積"), date("2027-1"));
        assert_eq!(when("2年前の写真"), date("2025"));
        assert_eq!(when("3ヶ月前の資料"), date("2026-10"));
        assert_eq!(when("おととしの資料"), date("2025"));
        assert_eq!(when("13月の資料"), None);
    }

    /// Closeness by shared letters, which is enough to test everything around the model.
    struct Letters;
    impl Embed for Letters {
        fn dim(&self) -> usize {
            256
        }
        fn subjects(&self, texts: &[String]) -> Vec<Vec<f32>> {
            texts.iter().map(|t| self.question(t)).collect()
        }
        fn question(&self, text: &str) -> Vec<f32> {
            // Every letter has its own pattern of ±1, spread over all components like the real thing.
            let mut v = vec![0.0f32; 256];
            for c in text.chars() {
                let mut x = hash(&c.to_string());
                for a in &mut v {
                    x = x.wrapping_mul(0x5851_f42d_4c95_7f2d).wrapping_add(1);
                    *a += if x >> 63 == 1 { 1.0 } else { -1.0 };
                }
            }
            let length = v.iter().map(|a| a * a).sum::<f32>().sqrt();
            v.iter().map(|a| a / length).collect()
        }
    }

    #[test]
    fn follows_the_index() {
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path().canonicalize().unwrap();
        let home = base.join("home");
        let put = |p: &str, days_ago: u64| {
            let f = home.join(p);
            std::fs::create_dir_all(f.parent().unwrap()).unwrap();
            let file = std::fs::File::create(f).unwrap();
            file.set_modified(std::time::SystemTime::now() - Duration::from_secs(days_ago * 86400)).unwrap();
        };
        for i in 0..6 {
            put(&format!("書類/旅行_{i}.pdf"), i);
        }
        put("旅行計画.mov", 800);
        put("Library/旅行A.pdf", 0);
        put("Library/Mobile Documents/旅行B.pdf", 0);
        put("app/node_modules/旅行C.pdf", 0);
        put(".secret/旅行D.pdf", 0);
        put("../旅行E.pdf", 0);
        put("会議.pdf", 0);

        let config = crate::Config { roots: vec![base.clone()], data_dir: base.join("data"), ..Default::default() };
        let engine = crate::Engine::start(config).unwrap();
        let wait = |ok: &dyn Fn() -> bool| {
            let until = Instant::now() + Duration::from_secs(20);
            while !ok() {
                assert!(Instant::now() < until, "timed out");
                std::thread::sleep(Duration::from_millis(20));
            }
        };
        let g = Guesser::start(engine.reader(), home.clone(), Box::new(Letters), 1, base.join("data/v.bin"));
        wait(&|| g.progress().total > 0 && g.progress().done == g.progress().total);
        let names = |q: &str| g.guess(q).hits.into_iter().map(|h| h.name).collect::<Vec<_>>();

        let got = names("旅行");
        assert_eq!(got[..3], ["旅行_0.pdf", "旅行_1.pdf", "旅行_2.pdf"]); // The newest three of six.
        assert_eq!(names("旅行B")[0], "旅行B.pdf"); // iCloud Drive
        for hidden in ["旅行_3.pdf", "旅行A.pdf", "旅行C.pdf", "旅行D.pdf", "旅行E.pdf", "会議.pdf"] {
            assert!(!got.contains(&hidden.into()), "{hidden}");
        }
        assert_eq!(names("旅行計画の動画"), ["旅行計画.mov"]);
        assert_eq!(names("今年の旅行計画の動画"), [""; 0]);
        assert_eq!(names("動画"), ["旅行計画.mov"]);
        assert_eq!(names("去年"), [""; 0]);

        // A deleted file disappears at once; a new one after the next round.
        std::fs::remove_file(home.join("書類/旅行_0.pdf")).unwrap();
        put("海外旅行.pdf", 0);
        wait(&|| engine.reader().read(|ix| ix.lookup(&home.join("海外旅行.pdf")).is_some()));
        wait(&|| !names("旅行").contains(&"旅行_0.pdf".into()));
        g.state.follow(&rayon::ThreadPoolBuilder::new().num_threads(1).build().unwrap());
        assert!(names("海外旅行").contains(&"海外旅行.pdf".into()));
        drop(g);
        assert!(base.join("data/v.bin").exists());
        engine.stop();
    }

    #[test]
    fn vectors_survive_a_restart_and_reject_damage() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("v.bin");
        let mut v = Vectors { dim: 2, ..Default::default() };
        v.insert(7, &[0.1, -0.2]);
        v.insert(9, &[0.0, 5.0]);
        v.save(&file, 1).unwrap();
        let back = Vectors::load(&file, 1, 2).unwrap();
        assert_eq!((back.get(7), back.get(9), back.get(8)), (v.get(7), v.get(9), None));
        assert!(Vectors::load(&file, 2, 2).is_none());
        assert!(Vectors::load(&file, 1, 3).is_none());
        let good = std::fs::read(&file).unwrap();
        for i in 0..good.len() {
            let mut b = good.clone();
            b[i] ^= 1;
            std::fs::write(&file, &b).unwrap();
            assert!(Vectors::load(&file, 1, 2).is_none());
            std::fs::write(&file, &good[..i]).unwrap();
            assert!(Vectors::load(&file, 1, 2).is_none());
        }
        v.keep(&HashSet::from([9]));
        assert_eq!((v.get(7), v.get(9)), (None, Some(&[0, 127][..])));
    }
}
