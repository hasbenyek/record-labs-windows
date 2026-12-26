//! Lyrics romanization and Simplified->Traditional Chinese conversion, ported from
//! `shared/src/commonMain/kotlin/com/recordlabs/desktop/data/WindowsRomanizer.kt`
//! and `shared/src/jvmSharedMain/kotlin/com/recordlabs/desktop/data/WindowsRomanizer.jvm.kt`.

use std::borrow::Cow;
use std::sync::LazyLock;

use lindera::dictionary::load_dictionary;
use lindera::mode::Mode;
use lindera::segmenter::Segmenter;
use pinyin::ToPinyin as _;
use regex::Regex;
use serde::Serialize;
use unicode_normalization::UnicodeNormalization as _;
use unicode_script::{Script, UnicodeScript as _};

use crate::jvm;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RomanWord {
    pub start: usize,
    pub end: usize,
    pub latin: String,
}

static SEGMENTER: LazyLock<Option<Segmenter>> = LazyLock::new(|| {
    let dict = load_dictionary("embedded://ipadic").ok()?;
    Some(Segmenter::new(Mode::Normal, dict, None))
});

static MARKS_RE: LazyLock<Regex> = LazyLock::new(|| {
    // INFALLIBLE: constant Unicode mark pattern.
    Regex::new(r"\p{M}+").expect("constant regex")
});

static PUNCT_SPACE_RE: LazyLock<Regex> = LazyLock::new(|| {
    // INFALLIBLE: constant punctuation spacing pattern from WindowsRomanizer.jvm.kt.
    Regex::new(r"[\t\n\x0B\f\r ]+([、。！？,.!?])").expect("constant regex")
});

static SPACE_RUN_RE: LazyLock<Regex> = LazyLock::new(|| {
    // INFALLIBLE: constant ASCII whitespace pattern matching Java `\s+`.
    Regex::new(r"[\t\n\x0B\f\r ]+").expect("constant regex")
});

static NON_SPACE_RE: LazyLock<Regex> = LazyLock::new(|| {
    // INFALLIBLE: constant ASCII non-whitespace pattern matching Java `\S+`.
    Regex::new(r"[^\t\n\x0B\f\r ]+").expect("constant regex")
});

pub(crate) fn has_non_latin_letter(text: &str) -> bool {
    text.chars()
        .any(|c| c.is_alphabetic() && c.script() != Script::Latin)
}

fn has_kana(text: &str) -> bool {
    text.chars()
        .any(|c| matches!(c.script(), Script::Hiragana | Script::Katakana))
}

pub(crate) fn has_han(text: &str) -> bool {
    text.chars().any(|c| c.script() == Script::Han)
}

fn strip_combining_marks(text: &str) -> String {
    let nfd: String = text.nfd().collect();
    let stripped = MARKS_RE.replace_all(&nfd, "");
    stripped.nfc().collect()
}

/// Romanizes a line of lyrics (`None` when text has no non-Latin letters or equals input).
pub fn romanize(text: &str) -> Option<String> {
    if !has_non_latin_letter(text) {
        return None;
    }
    let out = if has_kana(text) {
        romanize_japanese(text)
    } else {
        jvm::trim(&generic_transliterate(text)).to_string()
    };
    if jvm::is_blank(&out) || out.eq_ignore_ascii_case(jvm::trim(text)) {
        None
    } else {
        Some(out)
    }
}

/// Returns per-word romanizations with UTF-16 code unit `[start, end)` offsets.
pub fn romanize_words(text: &str) -> Option<Vec<RomanWord>> {
    if !has_non_latin_letter(text) {
        return None;
    }
    let words = if has_kana(text) {
        japanese_words(text)
    } else {
        roman_words_of(text)
    };
    if words.is_empty() { None } else { Some(words) }
}

/// Simplified Chinese -> Traditional Chinese (`Hans-Hant`).
pub fn chinese_to_traditional(text: &str) -> String {
    hanconv::s2t(text)
}

fn romanize_japanese(text: &str) -> String {
    let Some(segmenter) = SEGMENTER.as_ref() else {
        return kana_to_latin(text);
    };
    let Ok(mut tokens) = segmenter.segment(Cow::Borrowed(text)) else {
        return kana_to_latin(text);
    };
    let mut pieces = Vec::with_capacity(tokens.len());
    for token in tokens.iter_mut() {
        let surface = token.surface.as_ref().to_string();
        let details = token.details();
        let reading = details
            .get(7)
            .copied()
            .filter(|r| !jvm::is_blank(r) && *r != "*");
        let latin = match reading {
            Some(r) => kana_to_latin(r),
            None => kana_to_latin(&surface),
        };
        pieces.push(latin);
    }
    let joined = pieces.join(" ");
    let no_punct_space = PUNCT_SPACE_RE.replace_all(&joined, "$1");
    let collapsed = SPACE_RUN_RE.replace_all(&no_punct_space, " ");
    jvm::trim(&collapsed).to_string()
}

fn japanese_words(text: &str) -> Vec<RomanWord> {
    let Some(segmenter) = SEGMENTER.as_ref() else {
        return Vec::new();
    };
    let Ok(mut tokens) = segmenter.segment(Cow::Borrowed(text)) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for token in tokens.iter_mut() {
        let byte_start = token.byte_start;
        let byte_end = token.byte_end;
        let surface = token.surface.as_ref().to_string();
        if byte_end > text.len() || !has_non_latin_letter(&surface) {
            continue;
        }
        let details = token.details();
        let reading = details
            .get(7)
            .copied()
            .filter(|r| !jvm::is_blank(r) && *r != "*");
        let source = reading.unwrap_or(&surface);
        let latin = jvm::trim(&kana_to_latin(source))
            .to_lowercase()
            .replace("~tsu", "t")
            .replace('~', "");
        if !jvm::is_blank(&latin) && latin != surface {
            let start = byte_to_utf16_offset(text, byte_start);
            let end = byte_to_utf16_offset(text, byte_end);
            out.push(RomanWord { start, end, latin });
        }
    }
    out
}

fn roman_words_of(text: &str) -> Vec<RomanWord> {
    let mut out = Vec::new();
    let mut push_word = |byte_start: usize, byte_end: usize| {
        let word = &text[byte_start..byte_end];
        if !has_non_latin_letter(word) {
            return;
        }
        let latin = jvm::trim(&generic_transliterate(word)).to_lowercase();
        if !jvm::is_blank(&latin) && !latin.eq_ignore_ascii_case(jvm::trim(word)) {
            out.push(RomanWord {
                start: byte_to_utf16_offset(text, byte_start),
                end: byte_to_utf16_offset(text, byte_end),
                latin,
            });
        }
    };

    for m in NON_SPACE_RE.find_iter(text) {
        let word = m.as_str();
        if !has_han(word) {
            push_word(m.start(), m.end());
            continue;
        }
        for (rel_idx, ch) in word.char_indices() {
            let char_start = m.start() + rel_idx;
            let char_end = char_start + ch.len_utf8();
            if ch.script() == Script::Han {
                push_word(char_start, char_end);
            }
        }
    }
    out
}

fn byte_to_utf16_offset(text: &str, byte_offset: usize) -> usize {
    text[..byte_offset.min(text.len())].encode_utf16().count()
}

fn generic_transliterate(text: &str) -> String {
    let cleaned = strip_combining_marks(text);
    let chars: Vec<char> = cleaned.chars().collect();
    let mut out = String::with_capacity(cleaned.len() * 2);
    let mut i = 0_usize;
    let mut prev_was_han = false;

    while i < chars.len() {
        let ch = chars[i];
        if let Some(syllable) = hangul_to_latin(ch) {
            out.push_str(&syllable);
            prev_was_han = false;
            i += 1;
            continue;
        }
        if ch.script() == Script::Han {
            if prev_was_han {
                out.push(' ');
            }
            if let Some(py) = ch.to_pinyin() {
                out.push_str(py.plain());
            } else {
                out.push_str(any_ascii::any_ascii_char(ch));
            }
            prev_was_han = true;
            i += 1;
            continue;
        }
        prev_was_han = false;
        if let Some((latin, step)) = greek_to_latin(&chars[i..]) {
            out.push_str(&latin);
            i += step;
            continue;
        }
        if let Some(latin) = cyrillic_to_latin(ch) {
            out.push_str(latin);
            i += 1;
            continue;
        }
        if matches!(ch.script(), Script::Hiragana | Script::Katakana) {
            let rest: String = chars[i..].iter().collect();
            out.push_str(&kana_to_latin(&rest));
            break;
        }
        if ch.is_ascii() {
            out.push(ch);
        } else {
            out.push_str(any_ascii::any_ascii_char(ch));
        }
        i += 1;
    }

    strip_combining_marks(&out)
}

fn hangul_to_latin(ch: char) -> Option<String> {
    const BASE: u32 = 0xAC00;
    const LAST: u32 = 0xD7A3;
    const INITIALS: [&str; 19] = [
        "g", "kk", "n", "d", "tt", "l", "m", "b", "pp", "s", "ss", "", "j", "jj", "ch", "k", "t",
        "p", "h",
    ];
    const MEDIALS: [&str; 21] = [
        "a", "ae", "ya", "yae", "eo", "e", "yeo", "ye", "o", "wa", "wae", "oe", "yo", "u", "wo",
        "we", "wi", "yu", "eu", "ui", "i",
    ];
    const FINALS: [&str; 28] = [
        "", "k", "kk", "ks", "n", "nj", "nh", "d", "l", "lg", "lm", "lb", "ls", "lt", "lp", "lh",
        "m", "b", "bs", "s", "ss", "ng", "j", "ch", "k", "t", "p", "h",
    ];
    let code = u32::from(ch);
    if !(BASE..=LAST).contains(&code) {
        return None;
    }
    let offset = code - BASE;
    let l = (offset / (21 * 28)) as usize;
    let v = ((offset % (21 * 28)) / 28) as usize;
    let t = (offset % 28) as usize;
    Some(format!("{}{}{}", INITIALS[l], MEDIALS[v], FINALS[t]))
}

fn greek_to_latin(slice: &[char]) -> Option<(String, usize)> {
    let ch = slice[0];
    if ch.script() != Script::Greek {
        return None;
    }
    let is_upper = ch.is_uppercase();
    let lower = ch.to_lowercase().next().unwrap_or(ch);
    let mapped = match lower {
        'α' => "a",
        'β' => "b",
        'γ' => "g",
        'δ' => "d",
        'ε' => "e",
        'ζ' => "z",
        'η' => "e",
        'θ' => "th",
        'ι' => "i",
        'κ' => "k",
        'λ' => "l",
        'μ' => "m",
        'ν' => "n",
        'ξ' => "x",
        'ο' => "o",
        'π' => "p",
        'ρ' => "r",
        'σ' | 'ς' => "s",
        'τ' => "t",
        'υ' => "y",
        'φ' => "ph",
        'χ' => "ch",
        'ψ' => "ps",
        'ω' => "o",
        _ => return None,
    };
    let out = if is_upper {
        let mut chars = mapped.chars();
        match chars.next() {
            Some(first) => format!("{}{}", first.to_uppercase(), chars.as_str()),
            None => String::new(),
        }
    } else {
        mapped.to_string()
    };
    Some((out, 1))
}

fn cyrillic_to_latin(ch: char) -> Option<&'static str> {
    if ch.script() != Script::Cyrillic {
        return None;
    }
    Some(match ch {
        'А' => "A",
        'а' => "a",
        'Б' => "B",
        'б' => "b",
        'В' => "V",
        'в' => "v",
        'Г' => "G",
        'г' => "g",
        'Д' => "D",
        'д' => "d",
        'Е' | 'Ё' | 'Э' => "E",
        'е' | 'ё' | 'э' => "e",
        'Ж' => "Zh",
        'ж' => "zh",
        'З' => "Z",
        'з' => "z",
        'И' | 'Й' => "I",
        'и' | 'й' => "i",
        'К' => "K",
        'к' => "k",
        'Л' => "L",
        'л' => "l",
        'М' => "M",
        'м' => "m",
        'Н' => "N",
        'н' => "n",
        'О' => "O",
        'о' => "o",
        'П' => "P",
        'п' => "p",
        'Р' => "R",
        'р' => "r",
        'С' => "S",
        'с' => "s",
        'Т' => "T",
        'т' => "t",
        'У' => "U",
        'у' => "u",
        'Ф' => "F",
        'ф' => "f",
        'Х' => "Kh",
        'х' => "kh",
        'Ц' => "Ts",
        'ц' => "ts",
        'Ч' => "Ch",
        'ч' => "ch",
        'Ш' => "Sh",
        'ш' => "sh",
        'Щ' => "Shch",
        'щ' => "shch",
        'Ы' => "Y",
        'ы' => "y",
        'Ю' => "Yu",
        'ю' => "yu",
        'Я' => "Ya",
        'я' => "ya",
        'Ъ' | 'ъ' | 'Ь' | 'ь' => "",
        _ => return None,
    })
}

/// Converts Hiragana/Katakana to Latin matching ICU4J `Katakana-Latin; Hiragana-Latin; NFD; [:Nonspacing Mark:] Remove; NFC`.
fn kana_to_latin(input: &str) -> String {
    let normalized: Vec<char> = input
        .chars()
        .map(|c| {
            let code = u32::from(c);
            if (0x30A1..=0x30F6).contains(&code) {
                char::from_u32(code - 0x60).unwrap_or(c)
            } else {
                c
            }
        })
        .collect();

    let mut out = String::with_capacity(input.len() * 2);
    let mut i = 0_usize;
    while i < normalized.len() {
        let ch = normalized[i];
        if ch == 'っ' {
            if let Some((next_roman, _)) = kana_unit(&normalized[i + 1..])
                && let Some(first) = next_roman.chars().next()
                && matches!(
                    first,
                    'k' | 's'
                        | 't'
                        | 'c'
                        | 'h'
                        | 'f'
                        | 'm'
                        | 'p'
                        | 'r'
                        | 'w'
                        | 'y'
                        | 'g'
                        | 'z'
                        | 'j'
                        | 'd'
                        | 'b'
                        | 'v'
                )
            {
                out.push(first);
                i += 1;
                continue;
            }
            out.push_str("~tsu");
            i += 1;
            continue;
        }
        if ch == 'ー' {
            i += 1;
            continue;
        }
        if let Some((roman, consumed)) = kana_unit(&normalized[i..]) {
            out.push_str(roman);
            i += consumed;
        } else {
            out.push(ch);
            i += 1;
        }
    }
    strip_combining_marks(&out)
}

fn kana_unit(s: &[char]) -> Option<(&'static str, usize)> {
    if s.is_empty() {
        return None;
    }
    if s.len() >= 2 {
        let pair = (s[0], s[1]);
        let digraph = match pair {
            ('き', 'ゃ') => Some("kya"),
            ('き', 'ゅ') => Some("kyu"),
            ('き', 'ょ') => Some("kyo"),
            ('し', 'ゃ') => Some("sha"),
            ('し', 'ゅ') => Some("shu"),
            ('し', 'ょ') => Some("sho"),
            ('し', 'ぇ') => Some("she"),
            ('ち', 'ゃ') => Some("cha"),
            ('ち', 'ゅ') => Some("chu"),
            ('ち', 'ょ') => Some("cho"),
            ('ち', 'ぇ') => Some("che"),
            ('に', 'ゃ') => Some("nya"),
            ('に', 'ゅ') => Some("nyu"),
            ('に', 'ょ') => Some("nyo"),
            ('ひ', 'ゃ') => Some("hya"),
            ('ひ', 'ゅ') => Some("hyu"),
            ('ひ', 'ょ') => Some("hyo"),
            ('み', 'ゃ') => Some("mya"),
            ('み', 'ゅ') => Some("myu"),
            ('み', 'ょ') => Some("myo"),
            ('り', 'ゃ') => Some("rya"),
            ('り', 'ゅ') => Some("ryu"),
            ('り', 'ょ') => Some("ryo"),
            ('ぎ', 'ゃ') => Some("gya"),
            ('ぎ', 'ゅ') => Some("gyu"),
            ('ぎ', 'ょ') => Some("gyo"),
            ('じ', 'ゃ') => Some("ja"),
            ('じ', 'ゅ') => Some("ju"),
            ('じ', 'ょ') => Some("jo"),
            ('じ', 'ぇ') => Some("je"),
            ('び', 'ゃ') => Some("bya"),
            ('び', 'ゅ') => Some("byu"),
            ('び', 'ょ') => Some("byo"),
            ('ぴ', 'ゃ') => Some("pya"),
            ('ぴ', 'ゅ') => Some("pyu"),
            ('ぴ', 'ょ') => Some("pyo"),
            ('て', 'ぃ') => Some("ti"),
            ('て', 'ゅ') => Some("tyu"),
            ('で', 'ぃ') => Some("di"),
            ('で', 'ゅ') => Some("dyu"),
            ('と', 'ぅ') => Some("tu"),
            ('ど', 'ぅ') => Some("du"),
            ('ふ', 'ぁ') => Some("fa"),
            ('ふ', 'ぃ') => Some("fi"),
            ('ふ', 'ぇ') => Some("fe"),
            ('ふ', 'ぉ') => Some("fo"),
            ('ふ', 'ゅ') => Some("fyu"),
            ('う', 'ぃ') => Some("wi"),
            ('う', 'ぇ') => Some("we"),
            ('う', 'ぉ') => Some("wo"),
            ('ヴ', 'ぁ') => Some("va"),
            ('ヴ', 'ぃ') => Some("vi"),
            ('ヴ', 'ぇ') => Some("ve"),
            ('ヴ', 'ぉ') => Some("vo"),
            ('つ', 'ぁ') => Some("tsa"),
            ('つ', 'ぃ') => Some("tsi"),
            ('つ', 'ぇ') => Some("tse"),
            ('つ', 'ぉ') => Some("tso"),
            _ => None,
        };
        if let Some(d) = digraph {
            return Some((d, 2));
        }
    }

    let mono = match s[0] {
        'あ' => "a",
        'い' => "i",
        'う' => "u",
        'え' => "e",
        'お' => "o",
        'か' => "ka",
        'き' => "ki",
        'く' => "ku",
        'け' => "ke",
        'こ' => "ko",
        'さ' => "sa",
        'し' => "shi",
        'す' => "su",
        'せ' => "se",
        'そ' => "so",
        'た' => "ta",
        'ち' => "chi",
        'つ' => "tsu",
        'て' => "te",
        'と' => "to",
        'な' => "na",
        'に' => "ni",
        'ぬ' => "nu",
        'ね' => "ne",
        'の' => "no",
        'は' => "ha",
        'ひ' => "hi",
        'ふ' => "fu",
        'へ' => "he",
        'ほ' => "ho",
        'ま' => "ma",
        'み' => "mi",
        'む' => "mu",
        'め' => "me",
        'も' => "mo",
        'や' => "ya",
        'ゆ' => "yu",
        'よ' => "yo",
        'ら' => "ra",
        'り' => "ri",
        'る' => "ru",
        'れ' => "re",
        'ろ' => "ro",
        'わ' => "wa",
        'ゐ' => "wi",
        'ゑ' => "we",
        'を' => "wo",
        'ん' => "n",
        'が' => "ga",
        'ぎ' => "gi",
        'ぐ' => "gu",
        'げ' => "ge",
        'ご' => "go",
        'ざ' => "za",
        'じ' => "ji",
        'ず' => "zu",
        'ぜ' => "ze",
        'ぞ' => "zo",
        'だ' => "da",
        'ぢ' => "ji",
        'づ' => "zu",
        'で' => "de",
        'ど' => "do",
        'ば' => "ba",
        'び' => "bi",
        'ぶ' => "bu",
        'べ' => "be",
        'ぼ' => "bo",
        'ぱ' => "pa",
        'ぴ' => "pi",
        'ぷ' => "pu",
        'ぺ' => "pe",
        'ぽ' => "po",
        'ヴ' => "vu",
        'ぁ' => "a",
        'ぃ' => "i",
        'ぅ' => "u",
        'ぇ' => "e",
        'ぉ' => "o",
        'ゃ' => "ya",
        'ゅ' => "yu",
        'ょ' => "yo",
        '。' => ".",
        '、' => ",",
        '・' => " ",
        _ => return None,
    };
    Some((mono, 1))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn japanese_kanji_uses_japanese_reading_not_mandarin() {
        let res = romanize("咳き込める重圧と").expect("japanese romanization");
        assert!(res.contains("seki"), "got {res}");
        assert!(res.contains("juuatsu"), "got {res}");
        assert!(!res.contains("zhong"), "got {res}");
    }

    #[test]
    fn chinese_simplified_to_traditional() {
        assert_eq!(chinese_to_traditional("后来 发现 音乐"), "後來 發現 音樂");
    }

    #[test]
    fn japanese_sokuon_matches_kuromoji_and_icu() {
        assert_eq!(
            romanize("怒って待っている").as_deref(),
            Some("oko~tsu te ma~tsu te iru")
        );
        let words = romanize_words("怒って待っている").expect("words");
        assert_eq!(words[0].latin, "okot");
        assert_eq!(words[2].latin, "mat");
    }
}
