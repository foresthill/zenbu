//! Folding: the one place that decides which spellings count as "the same".
//!
//! Both file names and queries go through [`fold`], so a match never depends on
//! NFC/NFD (macOS stores `が` as `か`+`゛` in many files), letter case,
//! full/half width, or hiragana/katakana.

use unicode_normalization::UnicodeNormalization;

pub fn fold(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    fold_into(s, &mut out);
    out
}

pub fn fold_into(s: &str, out: &mut String) {
    if s.is_ascii() {
        out.extend(s.bytes().map(|b| b.to_ascii_lowercase() as char));
        return;
    }
    let start = out.len();
    for c in s.nfkc().flat_map(char::to_lowercase) {
        out.push(fold_char(c));
    }
    // Lowercasing can decompose (İ -> i + U+0307), so normalise once more if needed.
    if !unicode_normalization::is_nfkc(&out[start..]) {
        let again: String = out[start..].nfkc().collect();
        out.truncate(start);
        out.push_str(&again);
    }
}

fn fold_char(c: char) -> char {
    match c {
        // Katakana -> hiragana (ァ..ヶ, ヽ, ヾ)
        '\u{30A1}'..='\u{30F6}' | '\u{30FD}' | '\u{30FE}' => {
            char::from_u32(c as u32 - 0x60).unwrap_or(c)
        }
        // Wave dash: Windows writes U+FF5E (NFKC: ~), macOS writes U+301C.
        '\u{301C}' => '~',
        _ => c,
    }
}

/// Romaji -> hiragana. `None` unless the whole word converts, so ordinary
/// English words rarely gain a kana alternative.
pub fn romaji_to_hiragana(word: &str) -> Option<String> {
    let w = word.as_bytes();
    if w.len() < 3 || !w.iter().all(|b| b.is_ascii_lowercase() || *b == b'-') {
        return None;
    }
    let mut out = String::new();
    let mut i = 0;
    while i < w.len() {
        let c = w[i];
        let next = w.get(i + 1).copied();
        if c == b'-' {
            if out.is_empty() {
                return None;
            }
            out.push('ー');
            i += 1;
            continue;
        }
        let vowel = |b: Option<u8>| matches!(b, Some(b'a' | b'i' | b'u' | b'e' | b'o'));
        if c == b'n' && !vowel(next) && next != Some(b'y') {
            out.push('ん');
            // "nn" is one ん unless a vowel follows (konna -> こんな).
            i += if next == Some(b'n') && !vowel(w.get(i + 2).copied()) { 2 } else { 1 };
            continue;
        }
        if (next == Some(c) && !vowel(Some(c))) || (c == b't' && w[i + 1..].starts_with(b"ch")) {
            out.push('っ');
            i += 1;
            continue;
        }
        let len = (1..=3.min(w.len() - i)).rev().find_map(|n| {
            kana(&word[i..i + n]).map(|k| {
                out.push_str(k);
                n
            })
        })?;
        i += len;
    }
    Some(out)
}

fn kana(s: &str) -> Option<&'static str> {
    const T: &[(&str, &str)] = &[
        ("a", "あ"), ("i", "い"), ("u", "う"), ("e", "え"), ("o", "お"),
        ("ka", "か"), ("ki", "き"), ("ku", "く"), ("ke", "け"), ("ko", "こ"),
        ("sa", "さ"), ("si", "し"), ("shi", "し"), ("su", "す"), ("se", "せ"), ("so", "そ"),
        ("ta", "た"), ("ti", "ち"), ("chi", "ち"), ("tu", "つ"), ("tsu", "つ"), ("te", "て"), ("to", "と"),
        ("na", "な"), ("ni", "に"), ("nu", "ぬ"), ("ne", "ね"), ("no", "の"),
        ("ha", "は"), ("hi", "ひ"), ("hu", "ふ"), ("fu", "ふ"), ("he", "へ"), ("ho", "ほ"),
        ("ma", "ま"), ("mi", "み"), ("mu", "む"), ("me", "め"), ("mo", "も"),
        ("ya", "や"), ("yu", "ゆ"), ("yo", "よ"),
        ("ra", "ら"), ("ri", "り"), ("ru", "る"), ("re", "れ"), ("ro", "ろ"),
        ("wa", "わ"), ("wo", "を"),
        ("ga", "が"), ("gi", "ぎ"), ("gu", "ぐ"), ("ge", "げ"), ("go", "ご"),
        ("za", "ざ"), ("zi", "じ"), ("ji", "じ"), ("zu", "ず"), ("ze", "ぜ"), ("zo", "ぞ"),
        ("da", "だ"), ("di", "ぢ"), ("du", "づ"), ("de", "で"), ("do", "ど"),
        ("ba", "ば"), ("bi", "び"), ("bu", "ぶ"), ("be", "べ"), ("bo", "ぼ"),
        ("pa", "ぱ"), ("pi", "ぴ"), ("pu", "ぷ"), ("pe", "ぺ"), ("po", "ぽ"),
        ("kya", "きゃ"), ("kyu", "きゅ"), ("kyo", "きょ"),
        ("sya", "しゃ"), ("syu", "しゅ"), ("syo", "しょ"),
        ("sha", "しゃ"), ("shu", "しゅ"), ("sho", "しょ"), ("she", "しぇ"),
        ("tya", "ちゃ"), ("tyu", "ちゅ"), ("tyo", "ちょ"),
        ("cha", "ちゃ"), ("chu", "ちゅ"), ("cho", "ちょ"), ("che", "ちぇ"),
        ("nya", "にゃ"), ("nyu", "にゅ"), ("nyo", "にょ"),
        ("hya", "ひゃ"), ("hyu", "ひゅ"), ("hyo", "ひょ"),
        ("mya", "みゃ"), ("myu", "みゅ"), ("myo", "みょ"),
        ("rya", "りゃ"), ("ryu", "りゅ"), ("ryo", "りょ"),
        ("gya", "ぎゃ"), ("gyu", "ぎゅ"), ("gyo", "ぎょ"),
        ("zya", "じゃ"), ("zyu", "じゅ"), ("zyo", "じょ"),
        ("ja", "じゃ"), ("ju", "じゅ"), ("jo", "じょ"), ("je", "じぇ"),
        ("bya", "びゃ"), ("byu", "びゅ"), ("byo", "びょ"),
        ("pya", "ぴゃ"), ("pyu", "ぴゅ"), ("pyo", "ぴょ"),
        ("fa", "ふぁ"), ("fi", "ふぃ"), ("fe", "ふぇ"), ("fo", "ふぉ"),
        ("va", "ゔぁ"), ("vi", "ゔぃ"), ("vu", "ゔ"), ("ve", "ゔぇ"), ("vo", "ゔぉ"),
        ("thi", "てぃ"), ("dhi", "でぃ"),
    ];
    T.iter().find(|(r, _)| *r == s).map(|(_, k)| *k)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spellings_that_must_be_equal() {
        for (a, b) in [
            ("がぎぐ", "か\u{3099}き\u{3099}く\u{3099}"), // NFC vs NFD
            ("ガイド", "がいど"),
            ("ｶﾞｲﾄﾞ", "ガイド"),
            ("ＲＥＰＯＲＴ２０２６", "report2026"),
            ("議事録〜最終", "議事録～最終"),
            ("ヴァイオリン", "ゔぁいおりん"),
            ("CAFÉ", "cafe\u{301}"),
        ] {
            assert_eq!(fold(a), fold(b), "{a} / {b}");
        }
        // Voicing is meaning, not spelling: ハ is not バ.
        assert_ne!(fold("ハス"), fold("バス"));
    }

    #[test]
    fn fold_is_idempotent() {
        for s in ["İstanbul", "ǅ", "㌔㍍", "ﾊﾟｿｺﾝ", "ẞ", "が", "ヷ"] {
            assert_eq!(fold(&fold(s)), fold(s), "{s}");
        }
    }

    #[test]
    fn romaji() {
        for (r, k) in [
            ("mitsumori", Some("みつもり")),
            ("ripo-to", Some("りぽーと")),
            ("shashin", Some("しゃしん")),
            ("kitte", Some("きって")),
            ("matcha", Some("まっちゃ")),
            ("konna", Some("こんな")),
            ("onna", Some("おんな")),
            ("hon", Some("ほん")),
            ("report", None),
            ("to", None),
        ] {
            assert_eq!(romaji_to_hiragana(r).as_deref(), k, "{r}");
        }
    }
}
