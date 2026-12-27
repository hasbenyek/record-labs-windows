//! Lyrics translation metadata, batching, cache key/serialization, and casualizer,
//! ported from `shared/src/commonMain/kotlin/com/recordlabs/desktop/data/WindowsLyricsTranslator.kt`.

use std::collections::HashMap;
use std::fmt::Write as _;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use regex::Regex;
use sha2::{Digest, Sha256};

const MAX_BATCH_LINES: usize = 40;
const MAX_BATCH_CHARS: usize = 4_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LyricsTranslationLanguage {
    pub code: &'static str,
    pub name: &'static str,
}

pub const LANGUAGES: &[LyricsTranslationLanguage] = &[
    LyricsTranslationLanguage {
        code: "id",
        name: "Bahasa Indonesia",
    },
    LyricsTranslationLanguage {
        code: "en",
        name: "English",
    },
    LyricsTranslationLanguage {
        code: "ja",
        name: "日本語 (Japanese)",
    },
    LyricsTranslationLanguage {
        code: "ko",
        name: "한국어 (Korean)",
    },
    LyricsTranslationLanguage {
        code: "zh-CN",
        name: "简体中文 (Chinese, Simplified)",
    },
    LyricsTranslationLanguage {
        code: "zh-TW",
        name: "繁體中文 (Chinese, Traditional)",
    },
    LyricsTranslationLanguage {
        code: "ms",
        name: "Bahasa Melayu",
    },
    LyricsTranslationLanguage {
        code: "jw",
        name: "Basa Jawa",
    },
    LyricsTranslationLanguage {
        code: "su",
        name: "Basa Sunda",
    },
    LyricsTranslationLanguage {
        code: "tl",
        name: "Filipino",
    },
    LyricsTranslationLanguage {
        code: "th",
        name: "ไทย (Thai)",
    },
    LyricsTranslationLanguage {
        code: "vi",
        name: "Tiếng Việt",
    },
    LyricsTranslationLanguage {
        code: "hi",
        name: "हिन्दी (Hindi)",
    },
    LyricsTranslationLanguage {
        code: "ar",
        name: "العربية (Arabic)",
    },
    LyricsTranslationLanguage {
        code: "es",
        name: "Español",
    },
    LyricsTranslationLanguage {
        code: "pt",
        name: "Português",
    },
    LyricsTranslationLanguage {
        code: "fr",
        name: "Français",
    },
    LyricsTranslationLanguage {
        code: "de",
        name: "Deutsch",
    },
    LyricsTranslationLanguage {
        code: "it",
        name: "Italiano",
    },
    LyricsTranslationLanguage {
        code: "nl",
        name: "Nederlands",
    },
    LyricsTranslationLanguage {
        code: "ru",
        name: "Русский (Russian)",
    },
    LyricsTranslationLanguage {
        code: "uk",
        name: "Українська (Ukrainian)",
    },
    LyricsTranslationLanguage {
        code: "pl",
        name: "Polski",
    },
    LyricsTranslationLanguage {
        code: "tr",
        name: "Türkçe",
    },
    LyricsTranslationLanguage {
        code: "sv",
        name: "Svenska",
    },
    LyricsTranslationLanguage {
        code: "el",
        name: "Ελληνικά (Greek)",
    },
    LyricsTranslationLanguage {
        code: "he",
        name: "עברית (Hebrew)",
    },
    LyricsTranslationLanguage {
        code: "fa",
        name: "فارسی (Persian)",
    },
    LyricsTranslationLanguage {
        code: "bn",
        name: "বাংলা (Bengali)",
    },
    LyricsTranslationLanguage {
        code: "ta",
        name: "தமிழ் (Tamil)",
    },
];

pub fn language_name(code: &str) -> &str {
    LANGUAGES
        .iter()
        .find(|entry| entry.code == code)
        .map_or(code, |entry| entry.name)
}

pub fn default_language(device_lang: &str, device_country: &str) -> &'static str {
    let code = match device_lang {
        "in" => "id",
        "zh" => {
            if matches!(device_country, "TW" | "HK" | "MO") {
                "zh-TW"
            } else {
                "zh-CN"
            }
        }
        other => other,
    };
    LANGUAGES
        .iter()
        .find(|entry| entry.code == code)
        .map_or("en", |entry| entry.code)
}

fn saya_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        // INFALLIBLE: compile-time constant regex pattern.
        Regex::new("(?i)saya").expect("INFALLIBLE: static regex")
    })
}

fn anda_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        // INFALLIBLE: compile-time constant regex pattern.
        Regex::new("(?i)anda").expect("INFALLIBLE: static regex")
    })
}

fn tidak_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        // INFALLIBLE: compile-time constant regex pattern.
        Regex::new("(?i)tidak").expect("INFALLIBLE: static regex")
    })
}

/// Applies Kotlin's `casual(text, target)` word replacements.
pub fn casual(text: &str, target: &str) -> String {
    let base = target.split('-').next().unwrap_or("");
    if !matches!(base, "id" | "ms") {
        return text.to_string();
    }

    let rules: [(&Regex, &str); 3] = [
        (saya_regex(), "aku"),
        (anda_regex(), "kamu"),
        (tidak_regex(), "tak"),
    ];

    let mut result = text.to_string();
    for (pattern, replacement) in rules {
        let current = result;
        let mut next_out = String::with_capacity(current.len());
        let mut cursor = 0;

        for m in pattern.find_iter(&current) {
            let prev_is_alnum = current[..m.start()]
                .chars()
                .next_back()
                .is_some_and(char::is_alphanumeric);
            let next_blocked = current[m.end()..]
                .chars()
                .next()
                .is_some_and(|c| c.is_alphanumeric() || c == '-');
            if prev_is_alnum || next_blocked {
                continue;
            }

            next_out.push_str(&current[cursor..m.start()]);
            let before = current[..m.start()].trim_end_matches(|c: char| {
                rl_jvm::is_whitespace(c) || matches!(c, '"' | '\'' | '“' | '‘' | '(' | '«')
            });
            let starts_sentence = before.is_empty()
                || before
                    .chars()
                    .next_back()
                    .is_some_and(|c| matches!(c, '.' | '!' | '?' | '…'));
            let first_upper = m.as_str().chars().next().is_some_and(char::is_uppercase);
            if starts_sentence && first_upper {
                let mut chars = replacement.chars();
                if let Some(first) = chars.next() {
                    for up in first.to_uppercase() {
                        next_out.push(up);
                    }
                    next_out.push_str(chars.as_str());
                }
            } else {
                next_out.push_str(replacement);
            }
            cursor = m.end();
        }

        next_out.push_str(&current[cursor..]);
        result = next_out;
    }
    result
}

/// Checks whether a detected language matches the target translation language.
pub fn same_language(detected: Option<&str>, target: &str) -> bool {
    let Some(raw_detected) = detected else {
        return false;
    };
    if rl_jvm::is_blank(raw_detected) {
        return false;
    }
    let normalized = raw_detected.to_lowercase();
    let wanted = target.to_lowercase();
    if wanted.starts_with("zh") || normalized.starts_with("zh") {
        return normalized == wanted;
    }
    fn base(code: &str) -> &str {
        match code.split('-').next().unwrap_or("") {
            "iw" => "he",
            "in" => "id",
            "jv" => "jw",
            other => other,
        }
    }
    base(&normalized) == base(&wanted)
}

/// Splits translation lines into Google Translate batches matching JVM UTF-16 char counts.
pub fn batches(lines: &[String]) -> Vec<Vec<String>> {
    let mut result = Vec::new();
    let mut current: Vec<String> = Vec::new();
    let mut chars = 0usize;

    for line in lines {
        let utf16_len = line.encode_utf16().count();
        if !current.is_empty()
            && (current.len() >= MAX_BATCH_LINES || chars + utf16_len > MAX_BATCH_CHARS)
        {
            result.push(current);
            current = Vec::new();
            chars = 0;
        }
        current.push(line.clone());
        chars += utf16_len;
    }
    if !current.is_empty() {
        result.push(current);
    }
    result
}

pub fn decode_entities(value: &str) -> String {
    if !value.contains('&') {
        return value.to_string();
    }
    value
        .replace("&#39;", "'")
        .replace("&#x27;", "'")
        .replace("&#X27;", "'")
        .replace("&apos;", "'")
        .replace("&#34;", "\"")
        .replace("&quot;", "\"")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&amp;", "&")
}

fn normalized_lyric_text(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut last_space = true;
    for ch in value.chars() {
        if ch.is_alphanumeric() {
            for lc in ch.to_lowercase() {
                out.push(lc);
            }
            last_space = false;
        } else if !last_space {
            out.push(' ');
            last_space = true;
        }
    }
    out.trim().to_string()
}

fn looks_indonesian_text(value: &str) -> bool {
    const ID_WORDS: &[&str] = &[
        "aku", "kamu", "kau", "engkau", "saya", "anda", "kita", "kami", "mereka", "yang", "tidak",
        "tak", "bukan", "jangan", "dengan", "untuk", "buat", "dari", "ini", "itu", "dan", "atau",
        "tapi", "tetapi", "namun", "hati", "hatiku", "hatimu", "cinta", "rindu", "bisa", "gak",
        "nggak", "enggak", "cuma", "hanya", "karena", "karna", "kalau", "kalo", "sama", "lagi",
        "pernah", "selalu", "slalu", "ingin", "pengen", "mau", "tahu", "tau", "semua", "orang",
        "sakit", "pergi", "pulang", "malam", "waktu", "sendiri", "bersama", "masih", "sudah",
        "udah", "belum", "akan", "telah", "bila", "saat", "ketika", "diriku", "dirimu", "hidup",
        "dunia", "seperti", "bagai", "tentang", "kepada", "pada", "dalam", "sampai", "hingga",
        "rasa", "rasanya", "cukup", "memang", "pun", "juga", "saja", "aja", "kok", "sih", "deh",
        "nih", "tuh",
    ];
    let norm = normalized_lyric_text(value);
    if norm.is_empty() {
        return false;
    }
    norm.split_whitespace().any(|w| ID_WORDS.contains(&w))
}

fn token_overlap_pct(a: &str, b: &str) -> usize {
    let na = normalized_lyric_text(a);
    let nb = normalized_lyric_text(b);
    let ta: Vec<&str> = na.split_whitespace().collect();
    let tb: Vec<&str> = nb.split_whitespace().collect();
    if ta.is_empty() || tb.is_empty() {
        return 0;
    }
    let matched = ta.iter().filter(|w| tb.contains(w)).count();
    (matched * 100) / ta.len().max(tb.len())
}

pub fn my_memory_code(code: &str) -> &str {
    match code {
        "jw" => "jv",
        other => other,
    }
}

pub const PROVIDER_GENIUS: &str = "genius";
pub const PROVIDER_GOOGLE: &str = "google";

pub fn normalize_provider(value: &str) -> &'static str {
    if value.trim().eq_ignore_ascii_case(PROVIDER_GENIUS) {
        PROVIDER_GENIUS
    } else {
        PROVIDER_GOOGLE
    }
}

pub fn cache_key(lines: &[String], target: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(target.as_bytes());
    for line in lines {
        hasher.update([0u8]);
        hasher.update(line.as_bytes());
    }
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(32);
    for byte in &digest[..16] {
        let _ = write!(hex, "{byte:02x}");
    }
    hex
}

pub fn cache_key_for_provider(lines: &[String], target: &str, provider: &str) -> String {
    let norm = normalize_provider(provider);
    let mut hasher = Sha256::new();
    hasher.update(b"v2\0");
    if norm != PROVIDER_GOOGLE {
        hasher.update(norm.as_bytes());
        hasher.update([0u8]);
    }
    hasher.update(target.as_bytes());
    for line in lines {
        hasher.update([0u8]);
        hasher.update(line.as_bytes());
    }
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(32);
    for byte in &digest[..16] {
        let _ = write!(hex, "{byte:02x}");
    }
    hex
}

pub fn escape(value: &str) -> String {
    value
        .replace('\\', "\\\\")
        .replace('\t', "\\t")
        .replace('\n', "\\n")
}

pub fn unescape(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut chars = value.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\\'
            && let Some(next) = chars.next()
        {
            match next {
                't' => out.push('\t'),
                'n' => out.push('\n'),
                other => out.push(other),
            }
        } else {
            out.push(c);
        }
    }
    out
}

pub fn parse_disk_cache(content: &str) -> Vec<(String, String)> {
    rl_jvm::lines(content)
        .into_iter()
        .filter_map(|row| {
            let tab = row.find('\t')?;
            if tab == 0 {
                return None;
            }
            Some((unescape(&row[..tab]), unescape(&row[tab + 1..])))
        })
        .collect()
}

pub fn format_disk_cache(entries: &[(String, String)]) -> String {
    entries
        .iter()
        .map(|(original, text)| format!("{}\t{}", escape(original), escape(text)))
        .collect::<Vec<_>>()
        .join("\n")
}

fn cache_file(storage_dir: &Path, key: &str) -> PathBuf {
    storage_dir
        .join("lyrics-translations")
        .join(format!("{key}.txt"))
}

pub fn read_disk_cache(storage_dir: &Path, key: &str) -> Option<HashMap<String, String>> {
    let file = cache_file(storage_dir, key);
    if !file.is_file() {
        return None;
    }
    let content = fs::read_to_string(file).ok()?;
    Some(parse_disk_cache(&content).into_iter().collect())
}

pub fn write_disk_cache(
    storage_dir: &Path,
    key: &str,
    entries: &[(String, String)],
) -> io::Result<()> {
    let file = cache_file(storage_dir, key);
    if let Some(parent) = file.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(file, format_disk_cache(entries))
}

pub fn parse_google_response(
    body: &str,
    expected_len: usize,
) -> Option<Vec<(String, Option<String>)>> {
    let array = serde_json::from_str::<serde_json::Value>(body)
        .ok()?
        .as_array()?
        .clone();
    if expected_len == 1 && array.len() == 2 && array[0].is_string() && array[1].is_string() {
        let text = array[0].as_str().unwrap_or("");
        let lang = array[1].as_str().unwrap_or("");
        return Some(vec![(
            decode_entities(text),
            (!lang.trim().is_empty()).then(|| lang.to_string()),
        )]);
    }
    if array.len() != expected_len {
        return None;
    }
    let mut results = Vec::with_capacity(array.len());
    for item in array {
        match item {
            serde_json::Value::Array(parts) => {
                let text = parts
                    .first()
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let detected = parts.get(1).and_then(|v| v.as_str()).map(ToOwned::to_owned);
                results.push((decode_entities(&text), detected));
            }
            serde_json::Value::String(s) => {
                results.push((decode_entities(&s), None));
            }
            serde_json::Value::Number(n) => {
                results.push((decode_entities(&n.to_string()), None));
            }
            serde_json::Value::Bool(b) => {
                results.push((decode_entities(&b.to_string()), None));
            }
            _ => results.push((String::new(), None)),
        }
    }
    Some(results)
}

pub fn parse_google_single_response(body: &str) -> Option<(String, Option<String>)> {
    let root = serde_json::from_str::<serde_json::Value>(body).ok()?;
    let arr = root.as_array()?;
    let segments = arr.first()?.as_array()?;
    let mut combined = String::new();
    for seg in segments {
        if let Some(part) = seg
            .as_array()
            .and_then(|p| p.first())
            .and_then(|v| v.as_str())
        {
            combined.push_str(part);
        }
    }
    let decoded = decode_entities(&combined);
    if rl_jvm::is_blank(&decoded) {
        return None;
    }
    let detected = arr
        .get(2)
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);
    Some((decoded, detected))
}

pub fn dominant_source_language(
    translated: &[(String, Option<String>)],
    target: &str,
) -> Option<String> {
    let target_base = target.split('-').next().unwrap_or("").to_ascii_lowercase();
    let target_is_id = matches!(target_base.as_str(), "id" | "in");
    let mut total_detected = 0usize;
    let mut same_count = 0usize;
    let mut counts: HashMap<String, usize> = HashMap::new();
    for (_, detected) in translated {
        let Some(raw) = detected.as_deref() else {
            continue;
        };
        if rl_jvm::is_blank(raw) {
            continue;
        }
        total_detected += 1;
        if same_language(Some(raw), target) {
            same_count += 1;
            continue;
        }
        let base = raw.split('-').next().unwrap_or("").to_ascii_lowercase();
        let norm = match base.as_str() {
            "iw" => "he",
            "in" => "id",
            "jv" => "jw",
            other => other,
        };
        if norm.is_empty() || norm == "auto" {
            continue;
        }
        *counts.entry(norm.to_string()).or_insert(0) += 1;
    }
    if total_detected < 2 || same_count * 100 >= total_detected * 65 {
        return None;
    }
    let has_non_ms = counts.iter().any(|(k, v)| k != "ms" && *v > 0);
    let (best_lang, best_count) = counts
        .into_iter()
        .filter(|(k, _)| !(target_is_id && k == "ms" && has_non_ms))
        .max_by_key(|(_, c)| *c)?;
    if best_count >= 2 && best_count * 100 >= total_detected * 40 {
        Some(best_lang)
    } else {
        None
    }
}

pub fn needs_source_lang_retry(
    original: &str,
    result: &(String, Option<String>),
    target: &str,
) -> bool {
    let target_base = target.split('-').next().unwrap_or("").to_ascii_lowercase();
    let target_is_id = matches!(target_base.as_str(), "id" | "in");
    if target_is_id && looks_indonesian_text(original) {
        return false;
    }
    let text = rl_jvm::trim(&result.0);
    text.is_empty()
        || same_language(result.1.as_deref(), target)
        || normalized_lyric_text(text) == normalized_lyric_text(original)
}

pub fn parse_mymemory_response(body: &str) -> Option<(String, Option<String>)> {
    let root = serde_json::from_str::<serde_json::Value>(body).ok()?;
    let obj = root.as_object()?;
    let quota_finished = match obj.get("quotaFinished") {
        Some(serde_json::Value::Bool(b)) => *b,
        Some(serde_json::Value::String(s)) => s == "true",
        _ => false,
    };
    if quota_finished {
        return None;
    }
    let status_ok = match obj.get("responseStatus") {
        Some(serde_json::Value::Number(n)) => n.as_i64() == Some(200),
        Some(serde_json::Value::String(s)) => rl_jvm::trim(s) == "200",
        _ => false,
    };
    if !status_ok {
        return None;
    }
    let data = obj.get("responseData")?.as_object()?;
    let translated = data
        .get("translatedText")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let detected = data
        .get("detectedLanguage")
        .and_then(|v| v.as_str())
        .map(ToOwned::to_owned);
    Some((translated, detected))
}

pub fn filter_distinct_lines(lines: &[String]) -> Vec<String> {
    let mut seen = HashMap::new();
    let mut out = Vec::new();
    for line in lines {
        let trimmed = rl_jvm::trim(line);
        if rl_jvm::is_blank(trimmed) || !trimmed.chars().any(char::is_alphabetic) {
            continue;
        }
        let owned = trimmed.to_string();
        if !seen.contains_key(&owned) {
            seen.insert(owned.clone(), ());
            out.push(owned);
        }
    }
    out
}

pub fn assemble_translations(
    distinct: &[String],
    translated: &[(String, Option<String>)],
    target: &str,
) -> Vec<(String, String)> {
    let target_base = target.split('-').next().unwrap_or("").to_ascii_lowercase();
    let target_is_id = matches!(target_base.as_str(), "id" | "in");

    let mut total_detected = 0usize;
    let mut id_count = 0usize;
    let mut id_or_ms_count = 0usize;
    let mut same_count = 0usize;
    let mut id_lexical_lines = 0usize;

    for (index, original) in distinct.iter().enumerate() {
        if looks_indonesian_text(original) {
            id_lexical_lines += 1;
        }
        if let Some((_, detected)) = translated.get(index)
            && let Some(code) = detected.as_deref()
            && !rl_jvm::is_blank(code)
        {
            total_detected += 1;
            let base = code.split('-').next().unwrap_or("").to_ascii_lowercase();
            if matches!(base.as_str(), "id" | "in") {
                id_count += 1;
                id_or_ms_count += 1;
            } else if base == "ms" {
                id_or_ms_count += 1;
            }
            if same_language(Some(code), target) {
                same_count += 1;
            }
        }
    }

    let song_is_mostly_target = total_detected >= 3 && same_count * 100 >= total_detected * 80;
    let song_is_dominantly_indonesian = target_is_id
        && ((total_detected >= 2
            && id_or_ms_count * 100 >= total_detected * 65
            && (id_count > 0 || id_lexical_lines >= 2))
            || (!distinct.is_empty() && id_lexical_lines * 100 >= distinct.len() * 60));
    let song_is_overwhelmingly_indonesian = target_is_id
        && ((total_detected >= 3
            && id_or_ms_count * 100 >= total_detected * 80
            && (id_count > 0 || id_lexical_lines >= 2))
            || (!distinct.is_empty() && id_lexical_lines * 100 >= distinct.len() * 80));

    if song_is_mostly_target || song_is_overwhelmingly_indonesian {
        return Vec::new();
    }

    let mut out = Vec::new();
    for (index, original) in distinct.iter().enumerate() {
        let Some((text, detected)) = translated.get(index) else {
            continue;
        };
        if rl_jvm::is_blank(text) {
            continue;
        }
        let trimmed = rl_jvm::trim(text);
        let unchanged = trimmed.eq_ignore_ascii_case(original)
            || normalized_lyric_text(trimmed) == normalized_lyric_text(original);
        if unchanged {
            continue;
        }
        if same_language(detected.as_deref(), target)
            && target_is_id
            && looks_indonesian_text(original)
        {
            continue;
        }
        if target_is_id {
            let detected_base = detected
                .as_deref()
                .and_then(|c| c.split('-').next())
                .unwrap_or("")
                .to_ascii_lowercase();
            let orig_looks_id = looks_indonesian_text(original);
            if song_is_dominantly_indonesian && (detected_base == "ms" || orig_looks_id) {
                continue;
            }
            if detected_base == "ms"
                && (orig_looks_id || token_overlap_pct(original, trimmed) >= 50)
            {
                continue;
            }
        }
        out.push((original.clone(), trimmed.to_string()));
    }
    out
}

fn decode_html_entities_full(input: &str) -> String {
    let pre = decode_entities(input).replace("&nbsp;", " ");
    if !pre.contains("&#") {
        return pre;
    }
    let mut out = String::with_capacity(pre.len());
    let mut rest = pre.as_str();
    while let Some(idx) = rest.find("&#") {
        out.push_str(&rest[..idx]);
        let after = &rest[idx + 2..];
        if let Some(semi) = after.find(';')
            && semi <= 8
        {
            let code_str = &after[..semi];
            let parsed = if let Some(hex) = code_str
                .strip_prefix('x')
                .or_else(|| code_str.strip_prefix('X'))
            {
                u32::from_str_radix(hex, 16).ok()
            } else {
                code_str.parse::<u32>().ok()
            };
            if let Some(ch) = parsed.and_then(char::from_u32) {
                out.push(ch);
                rest = &after[semi + 1..];
                continue;
            }
        }
        out.push_str("&#");
        rest = after;
    }
    out.push_str(rest);
    out
}

fn unescape_js_single_quoted_json(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            match chars.next() {
                Some('\\') => out.push('\\'),
                Some('\'') => out.push('\''),
                Some('"') => out.push('"'),
                Some('/') => out.push('/'),
                Some('n') => out.push('\n'),
                Some('r') => out.push('\r'),
                Some('t') => out.push('\t'),
                Some(other) => {
                    out.push('\\');
                    out.push(other);
                }
                None => out.push('\\'),
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// Parses lyrics lines out of a Genius `/songs/{id}/embed.js` response, stripping HTML tags
/// and bracketed section headers like `[Verse 1]` or `[Chorus]`.
pub fn parse_genius_embed_lyrics(embed_js: &str) -> Vec<String> {
    let html = if let Some(start_marker) = embed_js.find("JSON.parse('") {
        let after = &embed_js[start_marker + "JSON.parse('".len()..];
        let mut end_idx = None;
        let mut escaped = false;
        for (i, ch) in after.char_indices() {
            if escaped {
                escaped = false;
                continue;
            }
            if ch == '\\' {
                escaped = true;
            } else if ch == '\'' {
                end_idx = Some(i);
                break;
            }
        }
        let Some(end) = end_idx else {
            return Vec::new();
        };
        let unescaped = unescape_js_single_quoted_json(&after[..end]);
        match serde_json::from_str::<String>(&unescaped) {
            Ok(s) => s,
            Err(_) => unescaped,
        }
    } else {
        embed_js.to_string()
    };

    let body_slice = if let Some(pos) = html.find("rg_embed_body") {
        let after = &html[pos..];
        if let Some(gt) = after.find('>') {
            let content = &after[gt + 1..];
            if let Some(end_div) = content.find("</div>") {
                &content[..end_div]
            } else {
                content
            }
        } else {
            html.as_str()
        }
    } else {
        html.as_str()
    };

    let mut plain = String::with_capacity(body_slice.len());
    let mut in_tag = false;
    let mut tag_buf = String::new();
    for ch in body_slice.chars() {
        if in_tag {
            if ch == '>' {
                in_tag = false;
                let tag_lower = tag_buf.trim().to_ascii_lowercase();
                if tag_lower == "br"
                    || tag_lower.starts_with("br ")
                    || tag_lower.starts_with("br/")
                    || tag_lower == "/p"
                    || tag_lower == "/div"
                {
                    plain.push('\n');
                }
                tag_buf.clear();
            } else {
                tag_buf.push(ch);
            }
        } else if ch == '<' {
            in_tag = true;
            tag_buf.clear();
        } else {
            plain.push(ch);
        }
    }

    let decoded = decode_html_entities_full(&plain);
    let mut lines = Vec::new();
    for raw_line in decoded.lines() {
        let trimmed = raw_line
            .trim()
            .trim_matches(|c: char| matches!(c, '\u{200b}' | '\u{200e}' | '\u{feff}'))
            .trim();
        if trimmed.is_empty() {
            continue;
        }
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            continue;
        }
        lines.push(trimmed.to_string());
    }
    lines
}

/// Checks whether a Genius translation entry matches the user's `target_lang`.
pub fn genius_language_matches(
    target_lang: &str,
    song_language: Option<&str>,
    song_title: &str,
    song_url: &str,
) -> bool {
    let target_lower = target_lang.trim().to_ascii_lowercase();
    let target_base = match target_lower.split('-').next().unwrap_or("") {
        "in" => "id",
        "iw" => "he",
        "jw" => "jv",
        other => other,
    };

    if let Some(lang) = song_language {
        let lang_lower = lang.trim().to_ascii_lowercase();
        let lang_base = match lang_lower.split('-').next().unwrap_or("") {
            "in" => "id",
            "iw" => "he",
            "jw" => "jv",
            other => other,
        };
        if target_lower.starts_with("zh") && lang_base == "zh" {
            if target_lower == "zh-tw" {
                if lang_lower.contains("tw") || lang_lower.contains("hant") {
                    return true;
                }
            } else if !lang_lower.contains("tw") && !lang_lower.contains("hant") {
                return true;
            }
        }
        if !lang_base.is_empty() && lang_base == target_base {
            return true;
        }
    }

    let combined = format!(
        "{} {}",
        song_title.to_ascii_lowercase(),
        song_url.to_ascii_lowercase()
    );
    let keywords: &[&str] = match target_base {
        "id" => &["indonesian", "indonesia", "terjemahan indonesia"],
        "ms" => &["malay", "melayu"],
        "es" => &["spanish", "español", "espanol", "traducción al español"],
        "fr" => &["french", "français", "francais", "traduction française"],
        "de" => &["german", "deutsch", "deutsche übersetzung"],
        "pt" => &[
            "portuguese",
            "português",
            "portugues",
            "tradução em português",
        ],
        "ja" => &["japanese", "日本語", "和訳"],
        "ko" => &["korean", "한국어", "번역"],
        "zh" => {
            if target_lower == "zh-tw" {
                &["traditional chinese", "繁體", "正體"]
            } else {
                &["chinese", "中文", "简体", "翻譯", "翻译"]
            }
        }
        "tr" => &["turkish", "türkçe", "turkce"],
        "ru" => &["russian", "русский", "перевод"],
        "ar" => &["arabic", "العربية", "ترجمة"],
        "it" => &["italian", "italiano", "traduzione"],
        "vi" => &["vietnamese", "tiếng việt"],
        "th" => &["thai", "แปลไทย", "ภาษาไทย"],
        "hi" => &["hindi", "हिन्दी"],
        "tl" => &["tagalog", "filipino"],
        _ => &[],
    };
    keywords.iter().any(|kw| combined.contains(kw))
}

fn genius_line_similarity(a: &str, b: &str) -> f32 {
    let na = normalized_lyric_text(a);
    let nb = normalized_lyric_text(b);
    if na.is_empty() || nb.is_empty() {
        return 0.0;
    }
    if na == nb {
        return 1.0;
    }
    let ta: Vec<&str> = na.split_whitespace().collect();
    let tb: Vec<&str> = nb.split_whitespace().collect();
    let mut inter = 0usize;
    for w in &ta {
        if tb.contains(w) {
            inter += 1;
        }
    }
    let union = (ta.len() + tb.len()).saturating_sub(inter).max(1);
    inter as f32 / union as f32
}

/// Aligns Genius translation lines against the active track's distinct lyric lines using
/// the Genius original song lines as a bridge.
pub fn align_genius_translation_lines(
    distinct_lyric_lines: &[String],
    genius_orig_lines: &[String],
    mut genius_trans_lines: &[String],
) -> HashMap<String, String> {
    if distinct_lyric_lines.is_empty()
        || genius_orig_lines.is_empty()
        || genius_trans_lines.is_empty()
    {
        return HashMap::new();
    }

    if genius_trans_lines.len() == genius_orig_lines.len() + 1
        && let Some(first) = genius_trans_lines.first()
    {
        let first_lower = first.to_ascii_lowercase();
        if first_lower.contains("translation")
            || first_lower.contains("terjemahan")
            || first_lower.contains("traducción")
            || first_lower.contains("übersetzung")
            || first_lower.contains("tradução")
            || first_lower.contains("çeviri")
            || first_lower.contains("lyrics")
        {
            genius_trans_lines = &genius_trans_lines[1..];
        }
    }

    let orig_len = genius_orig_lines.len();
    let trans_len = genius_trans_lines.len();
    let len_diff = orig_len.abs_diff(trans_len);
    if orig_len != trans_len && (len_diff > 2 && len_diff * 100 > orig_len.max(trans_len) * 12) {
        return HashMap::new();
    }

    let mut out = HashMap::new();
    for line in distinct_lyric_lines {
        let mut best: Option<(usize, f32)> = None;
        for (idx, g_orig) in genius_orig_lines.iter().enumerate() {
            let sim = genius_line_similarity(line, g_orig);
            if sim >= 0.78 && best.as_ref().is_none_or(|(_, bs)| sim > *bs) {
                best = Some((idx, sim));
                if (sim - 1.0).abs() < 1e-4 {
                    break;
                }
            }
        }
        let Some((orig_idx, _)) = best else {
            continue;
        };
        let mapped_idx = if orig_len == trans_len {
            orig_idx
        } else {
            (orig_idx * trans_len) / orig_len.max(1)
        };
        if let Some(trans_line) = genius_trans_lines.get(mapped_idx) {
            let trimmed = rl_jvm::trim(trans_line);
            if !rl_jvm::is_blank(trimmed)
                && !trimmed.eq_ignore_ascii_case(line)
                && normalized_lyric_text(trimmed) != normalized_lyric_text(line)
            {
                out.insert(line.clone(), trimmed.to_string());
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn casual_rewrites_indonesian_and_malay_only() {
        assert_eq!(
            casual(
                "Saya akan menunggu Anda. Anda tidak tahu, saya yakin.",
                "id"
            ),
            "Aku akan menunggu kamu. Kamu tak tahu, aku yakin."
        );
        assert_eq!(
            casual("\"Saya tidak bisa!\" Anda bilang?", "ms-MY"),
            "\"Aku tak bisa!\" Kamu bilang?"
        );
        assert_eq!(casual("Tidak-tidak saja", "id"), "Tidak-tak saja");
        assert_eq!(casual("sayapku tidak-sakit", "id"), "sayapku tidak-sakit");
        assert_eq!(
            casual("Saya akan menunggu Anda", "en"),
            "Saya akan menunggu Anda"
        );
    }

    #[test]
    fn same_language_handles_aliases_and_chinese() {
        assert!(same_language(Some("iw"), "he"));
        assert!(same_language(Some("in"), "id-ID"));
        assert!(same_language(Some("jv"), "jw"));
        assert!(!same_language(Some("zh-CN"), "zh-TW"));
        assert!(same_language(Some("zh-cn"), "zh-CN"));
        assert!(!same_language(None, "en"));
    }

    #[test]
    fn batches_respect_lines_and_utf16_chars() {
        let lines: Vec<String> = (0..45).map(|i| format!("Line {i}")).collect();
        let grouped = batches(&lines);
        assert_eq!(grouped.len(), 2);
        assert_eq!(grouped[0].len(), 40);
        assert_eq!(grouped[1].len(), 5);

        let emoji_line = "🎵".repeat(1500); // 3000 UTF-16 code units
        let grouped_chars = batches(&[emoji_line.clone(), emoji_line]);
        assert_eq!(grouped_chars.len(), 2);
    }

    #[test]
    fn google_and_mymemory_parsers_handle_shapes() {
        let g = parse_google_response(r#"[["Don&#39;t go &quot;away&quot;","en"],"Halo"]"#, 2)
            .expect("google");
        assert_eq!(
            g,
            vec![
                ("Don't go \"away\"".to_string(), Some("en".to_string())),
                ("Halo".to_string(), None),
            ]
        );

        let mm = parse_mymemory_response(
            r#"{"responseStatus":200,"responseData":{"translatedText":"Aku rindu","detectedLanguage":"en"}}"#,
        )
        .expect("mymemory");
        assert_eq!(mm, ("Aku rindu".to_string(), Some("en".to_string())));
        assert!(
            parse_mymemory_response(r#"{"quotaFinished":true,"responseStatus":200}"#).is_none()
        );
    }

    #[test]
    fn cache_key_and_escape_roundtrip() {
        let key = cache_key(&["Hello".into(), "World".into()], "id");
        assert_eq!(key.len(), 32);
        let original = "tab\there\nline2\\slash";
        assert_eq!(unescape(&escape(original)), original);
    }

    #[test]
    fn suppresses_indonesian_song_even_when_partially_misdetected_as_malay() {
        let distinct = vec![
            "Aku tak pernah mengerti".to_string(),
            "Hanya kamu yang di hati".to_string(),
            "Jangan pergi dari sini".to_string(),
            "Ku rindu saat kita bersama".to_string(),
        ];
        // Even if Google tags 2 lines as "ms" and rewrites "ku -> aku" or "tak -> tidak",
        // an Indonesian song with target "id" must produce zero translations.
        let fake_translated = vec![
            (
                "Saya tidak pernah mengerti".to_string(),
                Some("ms".to_string()),
            ),
            ("Cuma kamu yang di hati".to_string(), Some("id".to_string())),
            ("Jangan pergi dari sini".to_string(), Some("id".to_string())),
            (
                "Aku rindu saat kita bersama".to_string(),
                Some("ms".to_string()),
            ),
        ];
        let assembled = assemble_translations(&distinct, &fake_translated, "id");
        assert!(
            assembled.is_empty(),
            "expected Indonesian->Indonesian song to yield zero translations, got {assembled:?}"
        );
    }

    #[test]
    fn english_song_translates_to_indonesian_with_casual_and_suppresses_punctuation_only_diffs() {
        let distinct = vec!["I will wait for you".to_string(), "Whoa oh oh".to_string()];
        let raw = vec![
            (
                "Saya akan menunggu Anda".to_string(),
                Some("en".to_string()),
            ),
            ("Whoa oh oh!".to_string(), Some("en".to_string())),
        ];
        let assembled = assemble_translations(&distinct, &raw, "id");
        assert_eq!(assembled.len(), 1);
        assert_eq!(assembled[0].0, "I will wait for you");
        assert_eq!(casual(&assembled[0].1, "id"), "Aku akan menunggu kamu");
    }

    #[test]
    fn parses_genius_embed_js_strips_tags_and_section_headers() {
        let embed_js = r#"
if (document.getElementById('rg_embed_link_123')) {
  document.write(JSON.parse('\"\\n  <div class=\\\"rg_embed music\\\"><div class=\\\"rg_embed_body\\\">\\n  <p>[Verse 1]<br>\\nI want you to <a href=\\\"https://genius.com/1\\\">stay</a>&#x27;d<br>\\n&#39;Til I&#x27;m in the &quot;grave&quot;<br>\\n<br>\\n[Chorus]<br>\\nBirds of a feather</p></div></div>\"'));
}
"#;
        let parsed = parse_genius_embed_lyrics(embed_js);
        assert_eq!(
            parsed,
            vec![
                "I want you to stay'd".to_string(),
                "'Til I'm in the \"grave\"".to_string(),
                "Birds of a feather".to_string(),
            ]
        );
    }

    #[test]
    fn genius_language_matcher_and_line_aligner_work() {
        assert!(genius_language_matches(
            "id",
            Some("id"),
            "Song (Terjemahan Indonesia)",
            "https://genius.com/x"
        ));
        assert!(genius_language_matches(
            "id",
            None,
            "Billie Eilish - BIRDS OF A FEATHER (Terjemahan Indonesia)",
            "https://genius.com/Genius-terjemahan-indonesia-x"
        ));
        assert!(!genius_language_matches(
            "id",
            Some("es"),
            "Traducción al Español",
            "https://genius.com/es"
        ));

        let distinct = vec![
            "I want you to stay".to_string(),
            "Til I'm in the grave".to_string(),
        ];
        let g_orig = vec![
            "I want you to stay".to_string(),
            "'Til I'm in the grave".to_string(),
        ];
        let g_trans = vec![
            "Billie Eilish (Indonesian Translation)".to_string(),
            "Aku ingin kamu tetap tinggal".to_string(),
            "Sampai aku di liang kubur".to_string(),
        ];
        let aligned = align_genius_translation_lines(&distinct, &g_orig, &g_trans);
        assert_eq!(
            aligned.get("I want you to stay").map(String::as_str),
            Some("Aku ingin kamu tetap tinggal")
        );
        assert_eq!(
            aligned.get("Til I'm in the grave").map(String::as_str),
            Some("Sampai aku di liang kubur")
        );

        let k_genius = cache_key_for_provider(&distinct, "id", PROVIDER_GENIUS);
        let k_google = cache_key_for_provider(&distinct, "id", PROVIDER_GOOGLE);
        assert_ne!(k_genius, k_google);
        assert_eq!(normalize_provider("unknown"), PROVIDER_GOOGLE);
        assert_eq!(normalize_provider("Genius"), PROVIDER_GENIUS);
    }

    #[test]
    fn google_flat_single_and_recovery_helpers_prevent_dropped_lines() {
        let flat = parse_google_response(r#"["Aku mencintaimu","en"]"#, 1).unwrap();
        assert_eq!(flat.len(), 1);
        assert_eq!(flat[0].0, "Aku mencintaimu");
        assert_eq!(flat[0].1.as_deref(), Some("en"));

        let single = parse_google_single_response(
            r#"[[["Aku cinta ","I love "],["kamu","you"]],null,"en"]"#,
        )
        .unwrap();
        assert_eq!(single.0, "Aku cinta kamu");
        assert_eq!(single.1.as_deref(), Some("en"));

        let translated = vec![
            ("Aku rindu kamu".to_string(), Some("en".to_string())),
            ("Jangan pergi".to_string(), Some("en".to_string())),
            ("Tetap tinggal".to_string(), Some("id".to_string())),
        ];
        assert_eq!(
            dominant_source_language(&translated, "id").as_deref(),
            Some("en")
        );
        assert!(needs_source_lang_retry(
            "Stay with me",
            &("Stay with me".to_string(), Some("id".to_string())),
            "id"
        ));
        let distinct = vec![
            "I miss you".to_string(),
            "Don't leave".to_string(),
            "Stay here".to_string(),
        ];
        let assembled = assemble_translations(&distinct, &translated, "id");
        assert_eq!(assembled.len(), 3);
        assert_eq!(assembled[2].1, "Tetap tinggal");
    }
}
