//! Kotlin/JVM string semantics that Rust's standard library does differently
//! (rust/DECISIONS.md, ADR-007).

/// Kotlin/JVM `Char.isWhitespace()`: `Character.isWhitespace(c) || Character.isSpaceChar(c)`.
///
/// Unlike `char::is_whitespace`, U+0085 is not whitespace and U+001C..U+001F are.
pub fn is_whitespace(c: char) -> bool {
    matches!(
        c,
        '\t'..='\r'
            | '\u{1C}'..='\u{20}'
            | '\u{A0}'
            | '\u{1680}'
            | '\u{2000}'..='\u{200A}'
            | '\u{2028}'
            | '\u{2029}'
            | '\u{202F}'
            | '\u{205F}'
            | '\u{3000}'
    )
}

/// [`is_whitespace`] for one UTF-16 code unit (a lone surrogate is not whitespace).
pub fn is_whitespace_u16(unit: u16) -> bool {
    char::from_u32(u32::from(unit)).is_some_and(is_whitespace)
}

/// Kotlin `String.trim()`.
pub fn trim(s: &str) -> &str {
    s.trim_matches(is_whitespace)
}

/// Kotlin `CharSequence.isBlank()`.
pub fn is_blank(s: &str) -> bool {
    s.chars().all(is_whitespace)
}

/// Kotlin `String.lines()`: split on CRLF, LF or CR.
pub fn lines(s: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let bytes = s.as_bytes();
    let mut start = 0;
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'\n' => {
                out.push(&s[start..i]);
                i += 1;
                start = i;
            }
            b'\r' => {
                out.push(&s[start..i]);
                i += if bytes.get(i + 1) == Some(&b'\n') {
                    2
                } else {
                    1
                };
                start = i;
            }
            _ => i += 1,
        }
    }
    out.push(&s[start..]);
    out
}

/// Kotlin `String.removeSurrounding(prefix, suffix)`.
pub fn remove_surrounding<'a>(s: &'a str, prefix: &str, suffix: &str) -> &'a str {
    if s.len() >= prefix.len() + suffix.len() && s.starts_with(prefix) && s.ends_with(suffix) {
        &s[prefix.len()..s.len() - suffix.len()]
    } else {
        s
    }
}

/// Java `String.indexOf(String, fromIndex)` over UTF-16 code units.
pub fn index_of_u16(haystack: &[u16], needle: &[u16], from: usize) -> Option<usize> {
    let from = from.min(haystack.len());
    if needle.is_empty() {
        return Some(from);
    }
    if needle.len() > haystack.len() {
        return None;
    }
    (from..=haystack.len() - needle.len()).find(|&i| haystack[i..i + needle.len()] == *needle)
}

/// Java `String.hashCode()` over UTF-16 code units.
pub fn java_string_hash_code(s: &str) -> i32 {
    let mut h: i32 = 0;
    for unit in s.encode_utf16() {
        h = h.wrapping_mul(31).wrapping_add(i32::from(unit));
    }
    h
}

/// `java.util.Random` linear congruential PRNG (matches `Compat.kt`'s `JavaRandom`).
pub struct JavaRandom {
    state: u64,
}

impl JavaRandom {
    pub fn new(seed: i64) -> Self {
        let state = ((seed ^ 0x5_DEEC_E66D_i64) as u64) & ((1_u64 << 48) - 1);
        Self { state }
    }

    fn next(&mut self, bits: u32) -> i32 {
        self.state = (self.state.wrapping_mul(0x5_DEEC_E66D) + 0xB) & ((1_u64 << 48) - 1);
        (self.state >> (48 - bits)) as i32
    }

    pub fn next_float(&mut self) -> f32 {
        (self.next(24) as f32) / ((1_u32 << 24) as f32)
    }

    pub fn next_int(&mut self) -> i32 {
        self.next(32)
    }
}

/// Escapes regex metacharacters matching `regex::escape` without requiring a dependency.
fn push_regex_escaped(out: &mut String, ch: char) {
    if matches!(
        ch,
        '\\' | '.'
            | '+'
            | '*'
            | '?'
            | '('
            | ')'
            | '|'
            | '['
            | ']'
            | '{'
            | '}'
            | '^'
            | '$'
            | '#'
            | '&'
            | '-'
            | '~'
    ) {
        out.push('\\');
    }
    out.push(ch);
}

/// A regex fragment matching one ASCII letter the way Kotlin/JVM `RegexOption.IGNORE_CASE`
/// does: Kotlin adds `UNICODE_CASE`, so `İ`/`ı` also match `i`, `ſ` matches `s` and the
/// Kelvin sign matches `k` (Java compares `Character.toUpperCase`/`toLowerCase` of both).
pub fn ignore_case(word: &str) -> String {
    let mut out = String::new();
    for c in word.chars() {
        match c.to_ascii_lowercase() {
            'i' => out.push_str("[iI\u{130}\u{131}]"),
            's' => out.push_str("[sS\u{17F}]"),
            'k' => out.push_str("[kK\u{212A}]"),
            l if l.is_ascii_alphabetic() => {
                out.push('[');
                out.push(l);
                out.push(l.to_ascii_uppercase());
                out.push(']');
            }
            other => push_regex_escaped(&mut out, other),
        }
    }
    out
}

/// Formats `value` the way `java.lang.Double.toString(double)` does:
/// finite integers include `.0` (e.g. `10.0`), and magnitudes outside `[1e-3, 1e7)`
/// use scientific notation with uppercase `E`.
pub fn format_java_double(value: f64) -> String {
    if value.is_nan() {
        return "NaN".to_string();
    }
    if value == f64::INFINITY {
        return "Infinity".to_string();
    }
    if value == f64::NEG_INFINITY {
        return "-Infinity".to_string();
    }
    if value == 0.0 {
        return if value.is_sign_negative() {
            "-0.0".to_string()
        } else {
            "0.0".to_string()
        };
    }
    let abs = value.abs();
    if (1e-3..1e7).contains(&abs) {
        let mut s = format!("{value}");
        if !s.contains('.') {
            s.push_str(".0");
        }
        s
    } else {
        let raw = format!("{value:E}");
        if let Some((mantissa, exp)) = raw.split_once('E') {
            if mantissa.contains('.') {
                raw
            } else {
                format!("{mantissa}.0E{exp}")
            }
        } else {
            raw
        }
    }
}

/// Kotlin/JVM `String.toDoubleOrNull()`: the grammar of `java.lang.Double.valueOf`
/// (surrounding chars <= U+0020 ignored, `NaN`, `Infinity`, decimal and hexadecimal
/// forms, an optional `f`/`F`/`d`/`D` suffix), correctly rounded.
pub fn to_double_or_null(s: &str) -> Option<f64> {
    let s = s.trim_matches(|c: char| c <= ' ');
    let (negative, body) = match s.as_bytes().first() {
        Some(b'-') => (true, &s[1..]),
        Some(b'+') => (false, &s[1..]),
        _ => (false, s),
    };
    let value = match body {
        "NaN" => f64::NAN,
        "Infinity" => f64::INFINITY,
        _ if body.starts_with("0x") || body.starts_with("0X") => parse_hex(&body[2..])?,
        _ => parse_decimal(body)?,
    };
    Some(if negative { -value } else { value })
}

fn strip_type_suffix(s: &str) -> &str {
    s.strip_suffix(['f', 'F', 'd', 'D']).unwrap_or(s)
}

fn digits(s: &str) -> usize {
    s.bytes().take_while(u8::is_ascii_digit).count()
}

fn parse_decimal(body: &str) -> Option<f64> {
    let s = strip_type_suffix(body);
    let int_len = digits(s);
    let mut rest = &s[int_len..];
    let mut frac_len = 0;
    if let Some(after_dot) = rest.strip_prefix('.') {
        frac_len = digits(after_dot);
        rest = &after_dot[frac_len..];
    }
    if int_len + frac_len == 0 {
        return None;
    }
    if let Some(exp) = rest.strip_prefix(['e', 'E']) {
        let exp = exp.strip_prefix(['+', '-']).unwrap_or(exp);
        if exp.is_empty() || digits(exp) != exp.len() {
            return None;
        }
    } else if !rest.is_empty() {
        return None;
    }
    s.parse::<f64>().ok()
}

fn hex_digits(s: &str) -> usize {
    s.bytes().take_while(u8::is_ascii_hexdigit).count()
}

/// The part after `0x`: `HexDigits? (. HexDigits?)? [pP] [+-]? Digits` and an optional suffix.
fn parse_hex(after_prefix: &str) -> Option<f64> {
    let s = strip_type_suffix(after_prefix);
    let int_len = hex_digits(s);
    let int_part = &s[..int_len];
    let mut rest = &s[int_len..];
    let mut frac_part = "";
    if let Some(after_dot) = rest.strip_prefix('.') {
        let frac_len = hex_digits(after_dot);
        frac_part = &after_dot[..frac_len];
        rest = &after_dot[frac_len..];
    }
    if int_part.is_empty() && frac_part.is_empty() {
        return None;
    }
    let exp_text = rest.strip_prefix(['p', 'P'])?;
    let (exp_negative, exp_digits) = match exp_text.as_bytes().first() {
        Some(b'-') => (true, &exp_text[1..]),
        Some(b'+') => (false, &exp_text[1..]),
        _ => (false, exp_text),
    };
    if exp_digits.is_empty() || digits(exp_digits) != exp_digits.len() {
        return None;
    }
    // Huge exponents saturate: the value is then 0 or infinity either way.
    let exponent: i64 = exp_digits
        .parse::<i64>()
        .unwrap_or(i64::MAX / 4)
        .min(i64::MAX / 4);
    let exponent = if exp_negative { -exponent } else { exponent };
    Some(hex_to_f64(int_part, frac_part, exponent))
}

/// mantissa (hex digits) * 2^exponent, rounded half to even like Java.
fn hex_to_f64(int_part: &str, frac_part: &str, exponent: i64) -> f64 {
    let mut mantissa: u64 = 0;
    let mut sticky = false;
    let mut exp2 = exponent;
    let all = int_part
        .bytes()
        .map(|b| (b, true))
        .chain(frac_part.bytes().map(|b| (b, false)));
    for (byte, in_int) in all {
        let digit = u64::from((byte as char).to_digit(16).unwrap_or(0));
        if mantissa < (1 << 56) {
            mantissa = (mantissa << 4) | digit;
            if !in_int {
                exp2 -= 4;
            }
        } else {
            sticky |= digit != 0;
            if in_int {
                exp2 += 4;
            }
        }
    }
    if mantissa == 0 {
        return 0.0;
    }
    let bits = i64::from(64 - mantissa.leading_zeros());
    let top = exp2 + bits - 1;
    if top > 1023 {
        return f64::INFINITY;
    }
    let precision = if top < -1022 { 53 - (-1022 - top) } else { 53 };
    let shift = bits - precision;
    let (mut significand, mut low_exp) = (mantissa, exp2);
    if shift > 0 {
        if shift > 64 {
            return 0.0;
        }
        let dropped = if shift == 64 {
            mantissa
        } else {
            mantissa & ((1u64 << shift) - 1)
        };
        significand = if shift == 64 { 0 } else { mantissa >> shift };
        let half = 1u64 << (shift - 1);
        let round_up = dropped > half || (dropped == half && (sticky || significand & 1 == 1));
        if round_up {
            significand += 1;
        }
        low_exp += shift;
    }
    scale_by_power_of_two(significand as f64, low_exp)
}

/// `value * 2^exponent`, exact when the result is representable.
fn scale_by_power_of_two(mut value: f64, mut exponent: i64) -> f64 {
    while exponent > 0 {
        let step = exponent.min(1000);
        value *= f64::powi(2.0, step as i32);
        exponent -= step;
    }
    while exponent < 0 {
        let step = (-exponent).min(1000);
        value *= f64::powi(2.0, -(step as i32));
        exponent += step;
    }
    value
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn whitespace_matches_kotlin() {
        assert!(is_whitespace('\u{A0}'));
        assert!(is_whitespace('\u{3000}'));
        assert!(is_whitespace('\u{1F}'));
        assert!(!is_whitespace('\u{85}'));
        assert!(!is_whitespace('\u{200B}'));
    }

    #[test]
    fn lines_like_kotlin() {
        assert_eq!(lines("a\r\nb\rc\n"), vec!["a", "b", "c", ""]);
        assert_eq!(lines(""), vec![""]);
    }

    #[test]
    fn doubles_like_java() {
        assert_eq!(to_double_or_null(" 1.5 "), Some(1.5));
        assert_eq!(to_double_or_null("1e0"), Some(1.0));
        assert_eq!(to_double_or_null("2E0d"), Some(2.0));
        assert_eq!(to_double_or_null("1."), Some(1.0));
        assert_eq!(to_double_or_null(".5f"), Some(0.5));
        assert_eq!(to_double_or_null("0x1.8p1"), Some(3.0));
        assert_eq!(to_double_or_null("-0x10p-4"), Some(-1.0));
        assert_eq!(to_double_or_null("Infinity"), Some(f64::INFINITY));
        assert!(to_double_or_null("NaN").is_some_and(f64::is_nan));
        assert_eq!(to_double_or_null("inf"), None);
        assert_eq!(to_double_or_null("nan"), None);
        assert_eq!(to_double_or_null("1e"), None);
        assert_eq!(to_double_or_null("."), None);
        assert_eq!(to_double_or_null("0x1.8"), None);
        assert_eq!(to_double_or_null("abc"), None);
        assert_eq!(to_double_or_null("1_0"), None);
    }

    #[test]
    fn format_java_double_matches_java() {
        assert_eq!(format_java_double(0.0), "0.0");
        assert_eq!(format_java_double(10.0), "10.0");
        assert_eq!(format_java_double(10.5), "10.5");
        assert_eq!(format_java_double(10.25), "10.25");
        assert_eq!(format_java_double(10.005), "10.005");
        assert_eq!(format_java_double(0.001), "0.001");
        assert_eq!(format_java_double(-1.0), "-1.0");
    }

    #[test]
    fn index_of_like_java() {
        let hay: Vec<u16> = "abcabc".encode_utf16().collect();
        let b: Vec<u16> = "b".encode_utf16().collect();
        assert_eq!(index_of_u16(&hay, &b, 2), Some(4));
        assert_eq!(index_of_u16(&hay, &[], 9), Some(6));
        assert_eq!(index_of_u16(&hay, &b, 9), None);
    }

    #[test]
    fn java_hash_and_random_match_jvm() {
        assert_eq!(java_string_hash_code(""), 0);
        assert_eq!(java_string_hash_code("abc"), 96354);
        let mut rng = JavaRandom::new(7);
        let f = rng.next_float();
        assert!((0.0..1.0).contains(&f));
        assert_ne!(rng.next_int(), 0);
    }
}
