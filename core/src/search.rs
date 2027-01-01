use crate::fold::fold;
use crate::index::{Index, DEAD, DIR, NOISE, NONE};
use crate::query::{Kind, Query, Term};
use memchr::memmem::Finder;
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use std::cmp::Ordering;
use std::path::Path;
use unicode_normalization::{char::is_combining_mark, UnicodeNormalization};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Sort {
    /// Best match first, then most recently modified.
    #[default]
    Relevance,
    Name,
    Path,
    Size,
    Modified,
}

#[derive(Clone, Debug, Serialize)]
pub struct Hit {
    pub name: String,
    pub path: String,
    pub dir: bool,
    pub size: u64,
    pub mtime: i64,
    /// Matched parts of `name`, as UTF-16 offsets for JavaScript.
    pub marks: Vec<(usize, usize)>,
}

const CHUNK: usize = 32 * 1024;

enum Check<'a> {
    Name(Vec<Finder<'a>>),
    Bits(Vec<bool>),
    Other(&'a Kind),
}

struct Compiled<'a> {
    negate: bool,
    check: Check<'a>,
}

impl Compiled<'_> {
    fn matches(&self, ix: &Index, id: u32) -> bool {
        let i = id as usize;
        let hit = match &self.check {
            Check::Name(words) => words.iter().any(|w| w.find(ix.folded_name(id)).is_some()),
            Check::Bits(b) => b[i],
            Check::Other(k) => match k {
                Kind::Edge { text, start, end } => {
                    let (n, t) = (ix.folded_name(id), text.as_bytes());
                    (!start || n.starts_with(t)) && (!end || n.ends_with(t))
                }
                Kind::Glob(re) => re.is_match(ix.folded_name(id)),
                Kind::Regex(re) => {
                    let n = ix.name(id);
                    if n.is_ascii() {
                        re.is_match(n.as_bytes())
                    } else {
                        re.is_match(n.nfc().collect::<String>().as_bytes())
                    }
                }
                Kind::Ext(list) => {
                    let n = ix.folded_name(id);
                    ix.flags[i] & DIR == 0
                        && memchr::memrchr(b'.', n)
                            .is_some_and(|d| d > 0 && list.iter().any(|e| e.as_bytes() == &n[d + 1..]))
                }
                Kind::Size(lo, hi) => ix.flags[i] & DIR == 0 && (*lo..=*hi).contains(&ix.size[i]),
                Kind::Modified(lo, hi) => (*lo..*hi).contains(&ix.mtime[i]),
                Kind::Folder(want) => (ix.flags[i] & DIR != 0) == *want,
                Kind::Name { .. } | Kind::Path(_) | Kind::In(_) => unreachable!("compiled separately"),
            },
        };
        hit != self.negate
    }
}

fn compile<'a>(ix: &Index, t: &'a Term) -> Compiled<'a> {
    let check = match &t.kind {
        Kind::Name { needle, alt } => Check::Name([Some(needle), alt.as_ref()].into_iter().flatten().map(Finder::new).collect()),
        Kind::Path(p) => Check::Bits(path_bits(ix, p.as_bytes())),
        Kind::In(dir) => {
            let mut bits = vec![false; ix.slots()];
            if let Some(d) = ix.lookup(Path::new(dir)) {
                for i in d as usize + 1..ix.slots() {
                    let p = ix.parent[i];
                    bits[i] = p == d || (p != NONE && bits[p as usize]);
                }
            }
            Check::Bits(bits)
        }
        k => Check::Other(k),
    };
    Compiled { negate: t.negate, check }
}

/// For every entry: does its folded full path contain `needle`?
fn path_bits(ix: &Index, needle: &[u8]) -> Vec<bool> {
    let whole = Finder::new(needle);
    // A match that ends inside a name must begin that name with the part after the last '/'.
    let split = memchr::memrchr(b'/', needle).map(|s| (&needle[..=s], &needle[s + 1..]));
    let mut bits = vec![false; ix.slots()];
    // Siblings are mostly adjacent, so remembering one parent avoids most path building.
    let mut last = (NONE, false);
    for id in 0..ix.slots() as u32 {
        let p = ix.parent[id as usize];
        let name = ix.folded_name(id);
        bits[id as usize] = if p == NONE {
            whole.find(name).is_some()
        } else if bits[p as usize] {
            true
        } else if let Some((head, tail)) = split {
            name.starts_with(tail) && {
                if last.0 != p {
                    let mut path = ix.folded_path(p);
                    if path.last() != Some(&b'/') {
                        path.push(b'/');
                    }
                    last = (p, path.ends_with(head));
                }
                last.1
            }
        } else {
            whole.find(name).is_some()
        };
    }
    bits
}

/// Returns the number of matches and the best `limit` of them, in order.
pub fn search(ix: &Index, q: &Query, sort: Sort, descending: bool, limit: usize) -> (usize, Vec<u32>) {
    let mut clauses: Vec<Vec<Compiled>> =
        q.clauses.iter().map(|c| c.iter().map(|t| compile(ix, t)).collect()).collect();

    // Scan the whole arena for the longest plain word, then test the rest on its hits only.
    let driver = q
        .clauses
        .iter()
        .enumerate()
        .filter_map(|(i, c)| match c.as_slice() {
            [Term { negate: false, kind: Kind::Name { needle, alt: None } }] => Some((needle.len(), i, needle)),
            _ => None,
        })
        .max();
    let driver = driver.map(|(_, i, needle)| {
        clauses.remove(i);
        Finder::new(needle)
    });

    let n = ix.slots();
    let ids: Vec<Vec<u32>> = (0..n.div_ceil(CHUNK))
        .into_par_iter()
        .map(|c| {
            let (a, b) = (c * CHUNK, ((c + 1) * CHUNK).min(n));
            let mut out = vec![];
            let mut test = |id: usize| {
                if ix.flags[id] & DEAD == 0
                    && ix.parent[id] != NONE
                    && clauses.iter().all(|c| c.iter().any(|t| t.matches(ix, id as u32)))
                {
                    out.push(id as u32);
                }
            };
            if let Some(f) = &driver {
                let end = ix.fold_off[b] as usize;
                let mut pos = ix.fold_off[a] as usize;
                let mut id = a;
                while let Some(h) = f.find(&ix.folded[pos..end]) {
                    let at = (pos + h) as u32;
                    // Hits are usually close together; fall back to bisection when not.
                    let near = ix.fold_off[id + 1..=b].iter().take(16).position(|o| *o > at);
                    id += near.unwrap_or_else(|| ix.fold_off[id + 1..=b].partition_point(|o| *o <= at));
                    test(id);
                    id += 1;
                    if id >= b {
                        break;
                    }
                    pos = ix.fold_off[id] as usize;
                }
            } else {
                (a..b).for_each(&mut test);
            }
            out
        })
        .collect();

    let total = ids.iter().map(Vec::len).sum();
    let needle = first_word(q);
    let ranks = if sort == Sort::Path { folder_ranks(ix) } else { vec![] };
    let key = |id: u32| -> u64 {
        let i = id as usize;
        match sort {
            Sort::Relevance => relevance(ix, id, needle),
            Sort::Size => ix.size[i],
            Sort::Modified => (ix.mtime[i] as u64) ^ (1 << 63),
            Sort::Path => ranks[ix.parent[i] as usize].into(),
            Sort::Name => {
                let f = ix.folded_name(id);
                let mut k = [0; 8];
                let l = f.len().min(8);
                k[..l].copy_from_slice(&f[..l]);
                u64::from_be_bytes(k)
            }
        }
    };
    let best = top(ids, limit, |id| (key(id), id), |a, b| {
        let tie = || ix.folded_name(a.1).cmp(ix.folded_name(b.1)).then(a.1.cmp(&b.1));
        // Relevance has one meaningful direction.
        directed(a.0.cmp(&b.0).then_with(tie), descending && sort != Sort::Relevance)
    });
    (total, best)
}

/// Position of every folder when folders are ordered by path. Sorting siblings
/// and walking the tree avoids building and comparing full paths.
fn folder_ranks(ix: &Index) -> Vec<u32> {
    let mut dirs: Vec<u32> =
        (0..ix.slots() as u32).into_par_iter().filter(|id| ix.flags[*id as usize] & (DIR | DEAD) == DIR).collect();
    // Grouped by parent; reversed names, because the stack below pops from the end.
    dirs.par_sort_unstable_by(|a, b| {
        let p = |id: u32| ix.parent[id as usize];
        p(*a).cmp(&p(*b)).then_with(|| ix.folded_name(*b).cmp(ix.folded_name(*a)))
    });
    let mut group = vec![(0, 0); ix.slots()];
    let mut stack: Vec<u32> = vec![];
    let mut at = 0;
    for g in dirs.chunk_by(|a, b| ix.parent[*a as usize] == ix.parent[*b as usize]) {
        match ix.parent[g[0] as usize] {
            NONE => stack.extend(g),
            p => group[p as usize] = (at, at + g.len()),
        }
        at += g.len();
    }
    let mut ranks = vec![0; ix.slots()];
    let mut rank = 0;
    while let Some(id) = stack.pop() {
        ranks[id as usize] = rank;
        rank += 1;
        let (a, b) = group[id as usize];
        stack.extend(&dirs[a..b]);
    }
    ranks
}

fn directed(o: Ordering, descending: bool) -> Ordering {
    if descending {
        o.reverse()
    } else {
        o
    }
}

/// Keeps the best `limit` per chunk, then of the survivors.
fn top<K: Send + Sync>(
    ids: Vec<Vec<u32>>,
    limit: usize,
    key: impl Fn(u32) -> K + Sync,
    cmp: impl Fn(&K, &K) -> Ordering + Sync,
) -> Vec<u32> {
    let keep = |v: &mut Vec<(K, u32)>| {
        if limit == 0 {
            v.clear();
        } else if v.len() > limit {
            v.select_nth_unstable_by(limit, |a, b| cmp(&a.0, &b.0));
            v.truncate(limit);
        }
    };
    let mut all: Vec<(K, u32)> = ids
        .into_par_iter()
        .map(|c| {
            let mut v: Vec<_> = c.into_iter().map(|id| (key(id), id)).collect();
            keep(&mut v);
            v
        })
        .flatten_iter()
        .collect();
    keep(&mut all);
    all.par_sort_unstable_by(|a, b| cmp(&a.0, &b.0));
    all.into_iter().map(|(_, id)| id).collect()
}

fn first_word(q: &Query) -> Option<(&[u8], Option<&[u8]>)> {
    q.clauses.iter().flatten().find_map(|t| match &t.kind {
        Kind::Name { needle, alt } if !t.negate => Some((needle.as_bytes(), alt.as_deref().map(str::as_bytes))),
        _ => None,
    })
}

/// Smaller is better: noise, then match quality, then age.
fn relevance(ix: &Index, id: u32, word: Option<(&[u8], Option<&[u8]>)>) -> u64 {
    let name = ix.folded_name(id);
    let quality = |w: &[u8]| -> u64 {
        match name.strip_prefix(w) {
            Some([]) => 0,
            // `report` is the whole stem of `report.pdf`.
            Some([b'.', ext @ ..]) if !ext.contains(&b'.') => 0,
            Some(_) => 1,
            None => 2,
        }
    };
    let q = word.map_or(0, |(w, alt)| quality(w).min(alt.map_or(3, quality)));
    let noise = u64::from(ix.flags[id as usize] & NOISE != 0);
    let age = (1u64 << 40) - ix.mtime[id as usize].clamp(0, 1 << 40) as u64;
    noise << 60 | q << 56 | age
}

pub fn hit(ix: &Index, q: &Query, id: u32) -> Hit {
    let m = ix.meta(id);
    let name = ix.name(id).to_string();
    let marks = marks(&name, q);
    Hit { path: ix.path(id), dir: m.dir, size: m.size, mtime: m.mtime, marks, name }
}

/// Maps matches in the folded name back to the spelling on disk.
fn marks(name: &str, q: &Query) -> Vec<(usize, usize)> {
    let folded = fold(name);
    // Per cluster (base + combining marks): end in folded bytes, end in UTF-16.
    let mut ends: Vec<(usize, usize)> = vec![];
    let mut rebuilt = String::new();
    let mut utf16 = 0;
    let mut chars = name.char_indices().peekable();
    while let Some((start, c)) = chars.next() {
        let mut end = start + c.len_utf8();
        // U+FF9E/U+FF9F are the half-width voicing marks.
        while let Some((i, n)) = chars.next_if(|(_, n)| is_combining_mark(*n) || matches!(n, '\u{FF9E}' | '\u{FF9F}')) {
            end = i + n.len_utf8();
        }
        let cluster = &name[start..end];
        rebuilt.push_str(&fold(cluster));
        utf16 += cluster.encode_utf16().count();
        ends.push((rebuilt.len(), utf16));
    }
    if rebuilt != folded {
        return vec![]; // Better no highlight than a wrong one.
    }
    let mut out: Vec<(usize, usize)> = vec![];
    for t in q.clauses.iter().flatten().filter(|t| !t.negate) {
        let Kind::Name { needle, alt } = &t.kind else { continue };
        for w in [Some(needle), alt.as_ref()].into_iter().flatten() {
            for (a, m) in folded.match_indices(w.as_str()) {
                let first = ends.partition_point(|e| e.0 <= a);
                let last = ends.partition_point(|e| e.0 < a + m.len());
                let from = if first == 0 { 0 } else { ends[first - 1].1 };
                out.push((from, ends[last].1));
            }
        }
    }
    out.sort_unstable();
    out.dedup_by(|b, a| {
        let overlap = b.0 <= a.1;
        if overlap {
            a.1 = a.1.max(b.1);
        }
        overlap
    });
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::index::Meta;
    use crate::query::parse;

    fn sample() -> Index {
        let mut ix = Index::new();
        let r = ix.add_root("/").unwrap();
        let mut add = |p: u32, n: &str, dir: bool, size: u64, mtime: i64| {
            ix.insert(p, n, Meta { dir, size, mtime }).unwrap()
        };
        let users = add(r, "Users", true, 0, 0);
        let docs = add(users, "Documents", true, 0, 0);
        add(docs, "御見積書_ガイト\u{3099}ライン.pdf", false, 2_000_000, 50);
        add(docs, "report.pdf", false, 10, 10);
        add(docs, "my report final.docx", false, 20, 90);
        add(docs, "Report 2026.PDF", false, 30, 20);
        let lib = add(users, "Library", true, 0, 0);
        add(lib, "report.pdf", false, 10, 99);
        let app = add(docs, "Application Support", true, 0, 0);
        add(app, "ミツモリ.txt", false, 1, 1);
        ix
    }

    fn run(ix: &Index, s: &str) -> Vec<String> {
        let q = parse(s, "/Users").unwrap();
        search(ix, &q, Sort::Relevance, false, 100).1.into_iter().map(|i| ix.path(i)).collect()
    }

    #[test]
    fn matching() {
        let ix = sample();
        let n = |s: &str| run(&ix, s).len();
        assert_eq!(n(""), ix.len() - 1);
        assert_eq!(n("がいどらいん"), 1);
        assert_eq!(n("ｶﾞｲﾄﾞ　見積"), 1);
        assert_eq!(n("mitsumori"), 1);
        assert_eq!(n("\"mitsumori\""), 0);
        assert_eq!(n("report"), 4);
        assert_eq!(n("report !final"), 3);
        assert_eq!(n("ext:pdf"), 4);
        assert_eq!(n("ext:pdf;docx report"), 4);
        assert_eq!(n("final|2026 report"), 2);
        assert_eq!(n("*.pdf"), 4);
        assert_eq!(n("report*"), 3);
        assert_eq!(n("*report*"), 4);
        assert_eq!(n("*"), ix.len() - 1);
        assert_eq!(n("report.???"), 2);
        assert_eq!(n("size:>1mb"), 1);
        assert_eq!(n("folder:"), 4);
        assert_eq!(n("regex:^report\\s\\d+"), 1);
        assert_eq!(n("path:documents report"), 3);
        assert_eq!(n("in:~/Documents"), 6);
        assert_eq!(n("in:/nope"), 0);
        assert_eq!(n("ments/rep"), 2);
        assert_eq!(n("users/documents/report.pdf"), 1);
        assert_eq!(n("documents/"), 6);
        assert_eq!(n("/users/lib"), 2);
        assert_eq!(n("!folder: !report"), 2);
    }

    #[test]
    fn ranking() {
        let ix = sample();
        assert_eq!(
            run(&ix, "report"),
            [
                "/Users/Documents/report.pdf",
                "/Users/Documents/Report 2026.PDF",
                "/Users/Documents/my report final.docx",
                "/Users/Library/report.pdf",
            ]
        );
    }

    #[test]
    fn sorting_and_limit() {
        let ix = sample();
        let q = parse("file:", "").unwrap();
        for sort in [Sort::Relevance, Sort::Name, Sort::Path, Sort::Size, Sort::Modified] {
            for desc in [false, true] {
                let (total, all) = search(&ix, &q, sort, desc, 100);
                assert_eq!((total, all.len()), (6, 6));
                for k in 0..6 {
                    assert_eq!(search(&ix, &q, sort, desc, k), (6, all[..k].to_vec()));
                }
            }
        }
        let (_, by_size) = search(&ix, &q, Sort::Size, true, 1);
        assert_eq!(ix.meta(by_size[0]).size, 2_000_000);
    }

    #[test]
    fn path_order_is_folder_then_name() {
        let ix = sample();
        let (_, ids) = search(&ix, &parse("", "").unwrap(), Sort::Path, false, 100);
        let key = |id: &u32| {
            let p = ix.path(*id);
            let (dir, name) = p.rsplit_once('/').unwrap();
            (dir.split('/').map(fold).collect::<Vec<_>>(), fold(name))
        };
        assert_eq!(ids.len(), ix.len() - 1);
        assert!(ids.is_sorted_by_key(key), "{:?}", ids.iter().map(|i| ix.path(*i)).collect::<Vec<_>>());
    }

    #[test]
    fn deleted_entries_vanish() {
        let mut ix = sample();
        let id = ix.lookup(Path::new("/Users/Documents")).unwrap();
        ix.remove(id);
        assert_eq!(run(&ix, "report"), ["/Users/Library/report.pdf"]);
    }

    #[test]
    fn highlights_map_to_disk_spelling() {
        let m = |name: &str, q: &str| {
            let u: Vec<u16> = name.encode_utf16().collect();
            marks(name, &parse(q, "").unwrap())
                .into_iter()
                .map(|(a, b)| String::from_utf16(&u[a..b]).unwrap())
                .collect::<Vec<_>>()
        };
        assert_eq!(m("😀ガイト\u{3099}ライン.pdf", "ど"), ["ト\u{3099}"]);
        assert_eq!(m("ﾊﾟｿｺﾝ.txt", "ぱそこん"), ["ﾊﾟｿｺﾝ"]);
        assert_eq!(m("Report report", "REPORT"), ["Report", "report"]);
        assert_eq!(m("abcd", "abc bcd"), ["abcd"]);
        assert_eq!(m("㍿zenbu", "株式"), ["㍿"]);
        assert!(m("abc", "!abc").is_empty());
    }

    /// The arena scan must agree with the obvious implementation.
    #[test]
    fn arena_scan_equals_naive() {
        let words = ["a", "ab", "ba", "ガ", "か", "x.y", "abab"];
        let mut ix = Index::new();
        let r = ix.add_root("/r").unwrap();
        let mut seed = 1u32;
        let mut names = vec![];
        for _ in 0..CHUNK * 2 + 7 {
            let mut name = String::new();
            for _ in 0..3 {
                seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                name.push_str(words[(seed >> 16) as usize % words.len()]);
            }
            ix.insert(r, &name, Meta { dir: false, size: 0, mtime: 0 }).unwrap();
            names.push(name);
        }
        for w in ["a", "ab", "が", "babab", "x.yx.y", "zz"] {
            let want = names.iter().filter(|n| fold(n).contains(w)).count();
            assert_eq!(search(&ix, &parse(w, "").unwrap(), Sort::Name, false, 10).0, want, "{w}");
        }
    }
}
