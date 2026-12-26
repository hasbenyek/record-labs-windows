//! Extracts cipher function names and parameters from YouTube's `player.js`,
//! and parses/rebuilds `signatureCipher` and `n` URL query parameters.
//!
//! Ported from `WindowsFunctionNameExtractor.kt` and `WindowsCipherDeobfuscator.kt`.

use std::collections::HashMap;
use std::sync::OnceLock;

use regex::Regex;
use serde::{Deserialize, Serialize};
use url::form_urlencoded;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SigFunctionInfo {
    pub name: String,
    pub constant_arg: Option<i32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NFunctionInfo {
    pub name: String,
    pub array_index: Option<i32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlayerJsAnalysis {
    pub player_hash: Option<String>,
    pub has_q_array_obfuscation: bool,
    pub sig_info: Option<SigFunctionInfo>,
    pub n_func_info: Option<NFunctionInfo>,
    pub signature_timestamp: Option<i32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ParsedSignatureCipher {
    pub s: String,
    pub sp: String,
    pub url: String,
}

fn anchored_sts_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        // INFALLIBLE: constant regex matching WindowsFunctionNameExtractor.ANCHORED_STS_PATTERN.
        Regex::new(r#"signatureTimestamp['":\s]+(\d+)"#).expect("INFALLIBLE: static regex")
    })
}

fn loose_sts_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        // INFALLIBLE: constant regex matching WindowsFunctionNameExtractor.LOOSE_STS_PATTERN.
        Regex::new(r#"sts['":\s]+(\d+)"#).expect("INFALLIBLE: static regex")
    })
}

fn q_array_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        // INFALLIBLE: constant regex matching WindowsFunctionNameExtractor.Q_ARRAY_PATTERN.
        Regex::new(r#"var\s+Q\s*=\s*"[^"]+"\s*\.\s*split\s*\(\s*"\}"\s*\)"#)
            .expect("INFALLIBLE: static regex")
    })
}

fn player_hash_res() -> &'static [Regex] {
    static RES: OnceLock<Vec<Regex>> = OnceLock::new();
    RES.get_or_init(|| {
        vec![
            // INFALLIBLE: constant regexes matching WindowsFunctionNameExtractor.PLAYER_HASH_PATTERNS.
            Regex::new(r#"jsUrl['":\s]+[^"']*?/player/([a-f0-9]{8})/"#)
                .expect("INFALLIBLE: static regex"),
            Regex::new(r#"player_ias\.vflset/[^/]+/([a-f0-9]{8})/"#)
                .expect("INFALLIBLE: static regex"),
            Regex::new(r"/s/player/([a-f0-9]{8})/").expect("INFALLIBLE: static regex"),
        ]
    })
}

fn sig_function_res() -> &'static [Regex] {
    static RES: OnceLock<Vec<Regex>> = OnceLock::new();
    RES.get_or_init(|| {
        vec![
            // INFALLIBLE: constant regexes matching WindowsFunctionNameExtractor.SIG_FUNCTION_PATTERNS.
            Regex::new(
                r"&&\s*\(\s*[a-zA-Z0-9$]+\s*=\s*([a-zA-Z0-9$]+)\s*\(\s*(\d+)\s*,\s*decodeURIComponent\s*\(\s*[a-zA-Z0-9$]+\s*\)",
            )
            .expect("INFALLIBLE: static regex"),
            Regex::new(
                r"&&\s*\(\s*[a-zA-Z0-9$]+\s*=\s*([a-zA-Z0-9$]+)\s*\(\s*(\d+)\s*,\s*decodeURIComponent\s*\(\s*[a-zA-Z0-9$]+\s*\.\s*[a-z]\s*\)",
            )
            .expect("INFALLIBLE: static regex"),
            Regex::new(r"\b[cs]\s*&&\s*[adf]\.set\([^,]+\s*,\s*encodeURIComponent\(([a-zA-Z0-9$]+)\(")
                .expect("INFALLIBLE: static regex"),
            Regex::new(
                r"\b[a-zA-Z0-9]+\s*&&\s*[a-zA-Z0-9]+\.set\([^,]+\s*,\s*encodeURIComponent\(([a-zA-Z0-9$]+)\(",
            )
            .expect("INFALLIBLE: static regex"),
            Regex::new(r"\bm=([a-zA-Z0-9$]{2,})\(decodeURIComponent\(h\.s\)\)")
                .expect("INFALLIBLE: static regex"),
            Regex::new(r"\bc\s*&&\s*d\.set\([^,]+\s*,\s*(?:encodeURIComponent\s*\()([a-zA-Z0-9$]+)\(")
                .expect("INFALLIBLE: static regex"),
            Regex::new(r"\bc\s*&&\s*[a-z]\.set\([^,]+\s*,\s*encodeURIComponent\(([a-zA-Z0-9$]+)\(")
                .expect("INFALLIBLE: static regex"),
        ]
    })
}

fn n_pat0_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        // INFALLIBLE: constant regex matching N_FUNCTION_PATTERNS[0].
        Regex::new(r#"\.get\("n"\)\)&&\(b=([a-zA-Z0-9$]+)(?:\[(\d+)\])?\(([a-zA-Z0-9])\)"#)
            .expect("INFALLIBLE: static regex")
    })
}

/// Captures `g1`, `g2`, optional `g3`, `g4` without `\1` backreference; caller checks `g1 == g4`.
fn n_pat1_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        // INFALLIBLE: constant regex matching N_FUNCTION_PATTERNS[1] (without `\1` backreference).
        Regex::new(
            r#"\.get\("n"\)\)\s*&&\s*\(([a-zA-Z0-9$]+)\s*=\s*([a-zA-Z0-9$]+)(?:\[(\d+)\])?\(([a-zA-Z0-9$]+)\)"#,
        )
        .expect("INFALLIBLE: static regex")
    })
}

fn n_pat3_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        // INFALLIBLE: constant regex matching N_FUNCTION_PATTERNS[3].
        Regex::new(r"\(\s*([a-zA-Z0-9$]+)\s*=\s*String\.fromCharCode\(110\)")
            .expect("INFALLIBLE: static regex")
    })
}

fn n_pat4_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        // INFALLIBLE: constant regex matching N_FUNCTION_PATTERNS[4].
        Regex::new(r"([a-zA-Z0-9$]+)\s*=\s*function\([a-zA-Z0-9]\)\s*\{[^}]*?enhanced_except_")
            .expect("INFALLIBLE: static regex")
    })
}

fn n_param_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        // INFALLIBLE: constant regex matching `[?&]n=([^&]+)`.
        Regex::new(r"([?&])n=([^&]+)").expect("INFALLIBLE: static regex")
    })
}

/// Returns true if `player_js` contains the Q-array obfuscation header.
pub fn has_q_array_obfuscation(player_js: &str) -> bool {
    q_array_re().is_match(player_js)
}

/// Extracts the 8-hex player hash from embedded paths, or computes MD5 over the first 10k chars.
pub fn extract_player_hash(player_js: &str) -> Option<String> {
    for re in player_hash_res() {
        if let Some(caps) = re.captures(player_js)
            && let Some(m) = caps.get(1)
        {
            return Some(m.as_str().to_string());
        }
    }

    // Match Kotlin's `playerJs.take(10000)` which slices by UTF-16 code units.
    let prefix = take_utf16_units(player_js, 10_000);
    let digest = md5::compute(prefix.as_bytes());
    let first4 = &digest.0[..4];
    Some(format!(
        "{:02x}{:02x}{:02x}{:02x}",
        first4[0], first4[1], first4[2], first4[3]
    ))
}

fn take_utf16_units(s: &str, max_units: usize) -> &str {
    let mut used = 0;
    for (byte_idx, ch) in s.char_indices() {
        let len = ch.len_utf16();
        if used + len > max_units {
            return &s[..byte_idx];
        }
        used += len;
    }
    s
}

/// Extracts signature deobfuscation function metadata from `player_js`.
pub fn extract_sig_function_info(player_js: &str) -> Option<SigFunctionInfo> {
    for re in sig_function_res() {
        if let Some(caps) = re.captures(player_js)
            && let Some(name_match) = caps.get(1)
        {
            let name = name_match.as_str().to_string();
            let constant_arg = caps.get(2).and_then(|m| m.as_str().parse::<i32>().ok());
            return Some(SigFunctionInfo { name, constant_arg });
        }
    }
    None
}

/// Extracts throttle `n`-transform function metadata from `player_js`.
pub fn extract_n_function_info(player_js: &str) -> Option<NFunctionInfo> {
    if let Some(caps) = n_pat0_re().captures(player_js)
        && let Some(name) = caps.get(1)
    {
        return Some(NFunctionInfo {
            name: name.as_str().to_string(),
            array_index: caps.get(2).and_then(|m| m.as_str().parse::<i32>().ok()),
        });
    }

    // Pattern 1 requires group 1 == group 4 (`\1` backreference in Kotlin).
    let mut search_from = 0;
    while let Some(caps) = n_pat1_re().captures_at(player_js, search_from) {
        let whole = caps.get(0);
        let g1 = caps.get(1).map(|m| m.as_str());
        let g4 = caps.get(4).map(|m| m.as_str());
        if g1.is_some() && g1 == g4 {
            let name = caps.get(2).map(|m| m.as_str().to_string())?;
            let array_index = caps.get(3).and_then(|m| m.as_str().parse::<i32>().ok());
            return Some(NFunctionInfo { name, array_index });
        }
        match whole {
            Some(m) => {
                // Advance past start of current match by 1 char to avoid skipping overlapping match.
                let next_offset = player_js[m.start()..]
                    .chars()
                    .next()
                    .map_or(player_js.len(), |c| m.start() + c.len_utf8());
                if next_offset <= search_from {
                    break;
                }
                search_from = next_offset;
            }
            None => break,
        }
    }

    // Pattern 2 (`.get("n");if(...){...match`) has 0 capturing groups so Kotlin explicitly skips it.

    if let Some(caps) = n_pat3_re().captures(player_js)
        && let Some(name) = caps.get(1)
    {
        return Some(NFunctionInfo {
            name: name.as_str().to_string(),
            array_index: None,
        });
    }

    if let Some(caps) = n_pat4_re().captures(player_js)
        && let Some(name) = caps.get(1)
    {
        return Some(NFunctionInfo {
            name: name.as_str().to_string(),
            array_index: None,
        });
    }

    None
}

/// Extracts `signatureTimestamp` with anchored literal precedence over loose `sts`.
pub fn extract_signature_timestamp(player_js: &str) -> Option<i32> {
    if let Some(caps) = anchored_sts_re().captures(player_js)
        && let Some(val) = caps.get(1).and_then(|m| m.as_str().parse::<i32>().ok())
    {
        return Some(val);
    }
    loose_sts_re()
        .captures(player_js)
        .and_then(|c| c.get(1))
        .and_then(|m| m.as_str().parse::<i32>().ok())
}

/// Runs full extraction analysis matching `WindowsFunctionNameExtractor.analyzePlayerJs`.
pub fn analyze_player_js(player_js: &str, known_hash: Option<&str>) -> PlayerJsAnalysis {
    let player_hash = match known_hash {
        Some(h) => Some(h.to_string()),
        None => extract_player_hash(player_js),
    };
    let has_q_array_obfuscation = has_q_array_obfuscation(player_js);
    let sig_info = extract_sig_function_info(player_js);
    let n_func_info = extract_n_function_info(player_js);
    let signature_timestamp = extract_signature_timestamp(player_js);

    PlayerJsAnalysis {
        player_hash,
        has_q_array_obfuscation,
        sig_info,
        n_func_info,
        signature_timestamp,
    }
}

/// Decodes an `x-www-form-urlencoded` string (`+` as space, `%XX` UTF-8) like Java `URLDecoder`.
fn url_decode_form(raw: &str) -> String {
    form_urlencoded::parse(raw.as_bytes())
        .next()
        .map_or_else(String::new, |(k, v)| {
            if v.is_empty() && !raw.contains('=') {
                k.into_owned()
            } else {
                // parse() treats '=' as key/val separator; decode pure token instead:
                let mut out = String::new();
                for (dk, dv) in form_urlencoded::parse(format!("x={raw}").as_bytes()) {
                    if dk == "x" {
                        out = dv.into_owned();
                        break;
                    }
                }
                out
            }
        })
}

/// Encodes like Java `URLEncoder.encode(value, "UTF-8")`.
fn url_encode_form(value: &str) -> String {
    form_urlencoded::Serializer::new(String::new())
        .append_pair("x", value)
        .finish()
        .strip_prefix("x=")
        .unwrap_or("")
        .to_string()
}

/// Parses a YouTube `signatureCipher` query string (`s`, `sp`, `url`).
pub fn parse_signature_cipher(query: &str) -> Option<ParsedSignatureCipher> {
    let mut map = HashMap::new();
    for pair in query.split('&') {
        if let Some((k_raw, v_raw)) = pair.split_once('=')
            && !k_raw.is_empty()
        {
            let key = url_decode_form(k_raw);
            let val = url_decode_form(v_raw);
            map.insert(key, val);
        }
    }
    let s = map.remove("s")?;
    let url = map.remove("url")?;
    let sp = map.remove("sp").unwrap_or_else(|| "signature".to_string());
    Some(ParsedSignatureCipher { s, sp, url })
}

/// Appends the deciphered `sp=sig` parameter to `base_url`.
pub fn build_deciphered_url(base_url: &str, sig_param: &str, deobfuscated_sig: &str) -> String {
    let sep = if base_url.contains('?') { '&' } else { '?' };
    let encoded = url_encode_form(deobfuscated_sig);
    format!("{base_url}{sep}{sig_param}={encoded}")
}

/// Extracts and URL-decodes the `n` query parameter value from a stream URL.
pub fn extract_n_param(url: &str) -> Option<String> {
    let caps = n_param_re().captures(url)?;
    let raw = caps.get(2)?.as_str();
    Some(url_decode_form(raw))
}

/// Replaces the first `n=...` query parameter in `url` with `transformed_n`.
pub fn replace_n_param(url: &str, transformed_n: &str) -> String {
    let Some(m) = n_param_re().find(url) else {
        return url.to_string();
    };
    let delim = m.as_str().chars().next().unwrap_or('?');
    let encoded = url_encode_form(transformed_n);
    format!(
        "{}{}n={}{}",
        &url[..m.start()],
        delim,
        encoded,
        &url[m.end()..]
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_sig_n_sts_and_q_array() {
        let js = r#"
            var Q="a}b}c}".split("}");
            var jsUrl="/s/player/9c249f6f/player_ias.vflset/en_US/base.js";
            var cfg={signatureTimestamp:20145,sts:19000};
            c&&(a=xy(48,decodeURIComponent(a)));
            f.get("n"))&&(b=nFn[0](a));
        "#;
        let analysis = analyze_player_js(js, None);
        assert_eq!(analysis.player_hash.as_deref(), Some("9c249f6f"));
        assert!(analysis.has_q_array_obfuscation);
        assert_eq!(analysis.signature_timestamp, Some(20145));
        assert_eq!(
            analysis.sig_info,
            Some(SigFunctionInfo {
                name: "xy".into(),
                constant_arg: Some(48)
            })
        );
        assert_eq!(
            analysis.n_func_info,
            Some(NFunctionInfo {
                name: "nFn".into(),
                array_index: Some(0)
            })
        );
    }

    #[test]
    fn n_pattern1_enforces_backreference_equality() {
        let js = r#"a.get("n"))&&(x=goodFn[2](y)); b.get("n"))&&(k=realFn[1](k));"#;
        let info = extract_n_function_info(js);
        assert_eq!(
            info,
            Some(NFunctionInfo {
                name: "realFn".into(),
                array_index: Some(1)
            })
        );
    }

    #[test]
    fn cipher_and_n_url_round_trip() {
        let cipher =
            "s=abc%2B123&sp=sig&url=https%3A%2F%2Fexample.com%2Fvp%3Fn%3DoldVal%26itag%3D251";
        let parsed = parse_signature_cipher(cipher).expect("parsed");
        assert_eq!(parsed.s, "abc+123");
        assert_eq!(parsed.sp, "sig");
        assert_eq!(extract_n_param(&parsed.url).as_deref(), Some("oldVal"));
        let built = build_deciphered_url(&parsed.url, &parsed.sp, "sig+out");
        assert!(built.ends_with("&sig=sig%2Bout"));
        let replaced = replace_n_param(&built, "new/N");
        assert!(replaced.contains("?n=new%2FN&itag=251"));
    }
}
