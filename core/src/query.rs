//! Query language: a practical subset of Everything's.
//!
//! `a b` = AND, `a|b` = OR (binds tighter than AND), `!a` = NOT, `"a b"` = literal.

use crate::fold::{fold, romaji_to_hiragana};
use chrono::{Datelike, Days, Local, Months, NaiveDate, TimeZone};
use regex::bytes::Regex;

#[derive(Debug)]
pub struct Term {
    pub negate: bool,
    pub kind: Kind,
}

#[derive(Debug)]
pub enum Kind {
    /// Substring of the folded name, with an optional kana reading of romaji.
    Name { needle: String, alt: Option<String> },
    /// `report*` / `*.pdf`: the common globs, without a regex.
    Edge { text: String, start: bool, end: bool },
    /// Whole folded name.
    Glob(Regex),
    /// Substring of the folded full path.
    Path(String),
    Regex(Regex),
    Ext(Vec<String>),
    /// Inclusive byte range.
    Size(u64, u64),
    /// Half-open range of Unix seconds.
    Modified(i64, i64),
    Folder(bool),
    /// Anywhere below this directory.
    In(String),
}

/// AND of ORs.
#[derive(Debug, Default)]
pub struct Query {
    pub clauses: Vec<Vec<Term>>,
}

struct Token {
    text: String,
    /// Byte position in `text` where quoted text begins.
    quote_at: Option<usize>,
    negate: bool,
    or_next: bool,
}

fn tokenize(s: &str) -> Vec<Token> {
    let new = || Token { text: String::new(), quote_at: None, negate: false, or_next: false };
    let mut out: Vec<Token> = vec![];
    let mut cur = new();
    let mut quoted = false;
    let flush = |cur: &mut Token, out: &mut Vec<Token>| {
        let t = std::mem::replace(cur, new());
        if !t.text.is_empty() {
            out.push(t);
        }
    };
    for c in s.chars() {
        match c {
            '"' => {
                quoted = !quoted;
                cur.quote_at.get_or_insert(cur.text.len());
            }
            _ if quoted => cur.text.push(c),
            // Includes U+3000, which Japanese input methods type for a space.
            c if c.is_whitespace() => flush(&mut cur, &mut out),
            '|' if !cur.text.starts_with("regex:") => {
                flush(&mut cur, &mut out);
                if let Some(last) = out.last_mut() {
                    last.or_next = true;
                }
            }
            '!' if cur.text.is_empty() && cur.quote_at.is_none() => cur.negate = !cur.negate,
            _ => cur.text.push(c),
        }
    }
    flush(&mut cur, &mut out);
    out
}

pub fn parse(s: &str, home: &str) -> Result<Query, String> {
    parse_at(s, home, Local::now().date_naive())
}

fn parse_at(s: &str, home: &str, today: NaiveDate) -> Result<Query, String> {
    let mut q = Query::default();
    let mut join = false;
    for t in tokenize(s) {
        let or_next = t.or_next;
        // A half-typed filter such as `size:` does not restrict anything yet.
        if let Some(kind) = term(&t, home, today)? {
            let term = Term { negate: t.negate, kind };
            match q.clauses.last_mut() {
                Some(c) if join => c.push(term),
                _ => q.clauses.push(vec![term]),
            }
            join = or_next;
        }
    }
    Ok(q)
}

fn term(t: &Token, home: &str, today: NaiveDate) -> Result<Option<Kind>, String> {
    let text = t.text.as_str();
    if let Some((key, val)) = text.split_once(':') {
        if t.quote_at.is_none_or(|q| q > key.len()) {
            let key = key.to_ascii_lowercase();
            let known = ["file", "folder", "ext", "size", "dm", "path", "regex", "in"];
            if known.contains(&key.as_str()) {
                if val.is_empty() && !matches!(key.as_str(), "file" | "folder") {
                    return Ok(None);
                }
                return Ok(match key.as_str() {
                    "file" => Some(Kind::Folder(false)),
                    "folder" => Some(Kind::Folder(true)),
                    "ext" => Some(Kind::Ext(
                        val.split([';', ',']).map(|e| fold(e.trim_start_matches('.'))).filter(|e| !e.is_empty()).collect(),
                    )),
                    "size" => size(val)?.map(|(a, b)| Kind::Size(a, b)),
                    "dm" => date(val, today)?.map(|(a, b)| Kind::Modified(a, b)),
                    "path" => Some(Kind::Path(fold(val))),
                    "in" => Some(Kind::In(expand(val, home))),
                    _ => Some(Kind::Regex(
                        regex::bytes::RegexBuilder::new(val)
                            .case_insensitive(true)
                            .size_limit(1 << 20)
                            .build()
                            .map_err(|_| format!("正規表現が正しくありません: {val}"))?,
                    )),
                });
            }
        }
    }
    if t.quote_at.is_none() && text.contains(['*', '?']) {
        return Ok(Some(glob(&fold(text))));
    }
    if text.contains('/') {
        return Ok(Some(Kind::Path(fold(&expand(text, home)))));
    }
    let needle = fold(text);
    let alt = if t.quote_at.is_none() { romaji_to_hiragana(&needle) } else { None };
    Ok(Some(Kind::Name { needle, alt }))
}

fn expand(p: &str, home: &str) -> String {
    match p.strip_prefix('~') {
        Some(rest) if rest.is_empty() || rest.starts_with('/') => format!("{home}{rest}"),
        _ => p.to_string(),
    }
}

fn glob(g: &str) -> Kind {
    let plain = |s: &str| !s.contains(['*', '?']);
    match (g.strip_prefix('*'), g.strip_suffix('*')) {
        (Some(t), _) if plain(t) => return Kind::Edge { text: t.into(), start: false, end: true },
        (_, Some(t)) if plain(t) => return Kind::Edge { text: t.into(), start: true, end: false },
        _ => {}
    }
    let mut re = String::from("^(?s:");
    for c in g.chars() {
        match c {
            '*' => re.push_str(".*"),
            '?' => re.push('.'),
            c => re.push_str(&regex::escape(c.encode_utf8(&mut [0; 4]))),
        }
    }
    re.push_str(")$");
    Kind::Glob(Regex::new(&re).expect("escaped pattern is valid"))
}

fn split_op(v: &str) -> (&str, &str) {
    for op in [">=", "<=", ">", "<", "="] {
        if let Some(r) = v.strip_prefix(op) {
            return (op, r);
        }
    }
    ("", v)
}

/// Units are decimal, as in Finder.
fn size(v: &str) -> Result<Option<(u64, u64)>, String> {
    let v = v.to_ascii_lowercase();
    if v == "empty" {
        return Ok(Some((0, 0)));
    }
    // Value and the last byte count that still displays as that value.
    let one = |s: &str| -> Result<(u64, u64), String> {
        let err = || format!("サイズが正しくありません: {s}（例: size:>10mb）");
        let split = s.find(|c: char| !c.is_ascii_digit() && c != '.').unwrap_or(s.len());
        let n: f64 = s[..split].parse().map_err(|_| err())?;
        let unit: f64 = match s[split..].trim_end_matches('b') {
            "" => 1.0,
            "k" => 1e3,
            "m" => 1e6,
            "g" => 1e9,
            "t" => 1e12,
            _ => return Err(err()),
        };
        Ok(((n * unit) as u64, ((n + 1.0) * unit) as u64 - 1))
    };
    let (op, rest) = split_op(&v);
    if rest.is_empty() {
        return Ok(None);
    }
    if let Some((a, b)) = rest.split_once("..") {
        let lo = if a.is_empty() { 0 } else { one(a)?.0 };
        let hi = if b.is_empty() { u64::MAX } else { one(b)?.0 };
        return Ok(Some((lo, hi)));
    }
    let (n, last) = one(rest)?;
    Ok(Some(match op {
        ">" => (n.saturating_add(1), u64::MAX),
        ">=" => (n, u64::MAX),
        // `size:<0` is empty: an inverted range matches nothing.
        "<" if n == 0 => (1, 0),
        "<" => (0, n - 1),
        "<=" => (0, n),
        _ => (n, last),
    }))
}

pub(crate) fn date(v: &str, today: NaiveDate) -> Result<Option<(i64, i64)>, String> {
    let ts = |d: NaiveDate| -> i64 {
        let t = d.and_hms_opt(0, 0, 0).unwrap();
        // Midnight may not exist on a DST change; the next hour does.
        Local
            .from_local_datetime(&t)
            .earliest()
            .or_else(|| Local.from_local_datetime(&(t + chrono::TimeDelta::hours(1))).earliest())
            .map_or(0, |x| x.timestamp())
    };
    let span = |s: &str| -> Result<(i64, i64), String> {
        days(s, today)
            .map(|(a, b)| (ts(a), ts(b)))
            .ok_or_else(|| format!("日付が正しくありません: {s}（例: dm:today, dm:2026-12, dm:last7days）"))
    };
    let v = v.to_lowercase();
    let (op, rest) = split_op(&v);
    if rest.is_empty() {
        return Ok(None);
    }
    if let Some((a, b)) = rest.split_once("..") {
        let lo = if a.is_empty() { i64::MIN } else { span(a)?.0 };
        let hi = if b.is_empty() { i64::MAX } else { span(b)?.1 };
        return Ok(Some((lo, hi)));
    }
    let (a, b) = span(rest)?;
    Ok(Some(match op {
        ">" => (b, i64::MAX),
        ">=" => (a, i64::MAX),
        "<" => (i64::MIN, a),
        "<=" => (i64::MIN, b),
        _ => (a, b),
    }))
}

/// Half-open range of days named by `s`.
fn days(s: &str, today: NaiveDate) -> Option<(NaiveDate, NaiveDate)> {
    let tomorrow = today.succ_opt()?;
    let monday = today.checked_sub_days(Days::new(today.weekday().num_days_from_monday().into()))?;
    let month = today.with_day(1)?;
    let year = month.with_month(1)?;
    let (d7, m1, y1) = (Days::new(7), Months::new(1), Months::new(12));
    Some(match s {
        "today" | "今日" => (today, tomorrow),
        "yesterday" | "昨日" => (today.pred_opt()?, today),
        "thisweek" | "今週" => (monday, monday.checked_add_days(d7)?),
        "lastweek" | "先週" => (monday.checked_sub_days(d7)?, monday),
        "thismonth" | "今月" => (month, month.checked_add_months(m1)?),
        "lastmonth" | "先月" => (month.checked_sub_months(m1)?, month),
        "thisyear" | "今年" => (year, year.checked_add_months(y1)?),
        "lastyear" | "去年" => (year.checked_sub_months(y1)?, year),
        _ => {
            if let Some(n) = s.strip_prefix("last").and_then(|r| r.strip_suffix("days")) {
                return Some((tomorrow.checked_sub_days(Days::new(n.parse().ok()?))?, tomorrow));
            }
            let p: Vec<u32> = s.split(['-', '/']).map(|x| x.parse().ok()).collect::<Option<_>>()?;
            let y = i32::try_from(*p.first()?).ok().filter(|y| (1900..=9999).contains(y))?;
            match p[..] {
                [_] => {
                    let a = NaiveDate::from_ymd_opt(y, 1, 1)?;
                    (a, a.checked_add_months(y1)?)
                }
                [_, m] => {
                    let a = NaiveDate::from_ymd_opt(y, m, 1)?;
                    (a, a.checked_add_months(m1)?)
                }
                [_, m, d] => {
                    let a = NaiveDate::from_ymd_opt(y, m, d)?;
                    (a, a.succ_opt()?)
                }
                _ => return None,
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn structure() {
        let q = parse("a b|c !d　\"e | f\"", "/h").unwrap();
        let shape: Vec<usize> = q.clauses.iter().map(Vec::len).collect();
        assert_eq!(shape, [1, 2, 1, 1]);
        assert!(q.clauses[2][0].negate);
        assert!(matches!(&q.clauses[3][0].kind, Kind::Name { needle, .. } if needle == "e | f"));
        for s in ["", "|", "!", "\"", "a |", "| a", "size:", "size:>", "dm:", "a | | b"] {
            parse(s, "/h").unwrap();
        }
        assert!(matches!(&parse("foo:bar", "").unwrap().clauses[0][0].kind, Kind::Name { needle, .. } if needle == "foo:bar"));
        assert!(matches!(&parse("~/doc", "/h").unwrap().clauses[0][0].kind, Kind::Path(p) if p == "/h/doc"));
    }

    #[test]
    fn sizes() {
        assert_eq!(size(">10mb"), Ok(Some((10_000_001, u64::MAX))));
        assert_eq!(size("1k..2k"), Ok(Some((1000, 2000))));
        assert_eq!(size("1kb"), Ok(Some((1000, 1999))));
        assert_eq!(size("0"), Ok(Some((0, 0))));
        assert!(size("abc").is_err());
    }

    #[test]
    fn dates() {
        let d = |m, d| NaiveDate::from_ymd_opt(2026, m, d).unwrap();
        let t = d(12, 29); // Tuesday
        assert_eq!(days("today", t), Some((t, d(12, 30))));
        assert_eq!(days("先週", t), Some((d(12, 21), d(12, 28))));
        assert_eq!(days("last7days", t), Some((d(12, 23), d(12, 30))));
        assert_eq!(days("2026-11", t), Some((d(11, 1), d(12, 1))));
        assert_eq!(days("2026-13", t), None);
        assert_eq!(days("last99999999999days", t), None);
        assert!(date("zzz", t).is_err());
    }
}
