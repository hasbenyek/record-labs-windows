//! YouTube Music Google authentication & InnerTube request signing helpers.
//!
//! Ported from `WindowsMusicRepository.kt` (`sapisidHash`, `RotateCookies`,
//! `refusedAsSignedOut`, `account_menu`, and `DATASYNC_ID` HTML extraction).

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::models::GoogleAccountProfile;
use crate::parse::{
    all_run_text, best_artwork_url, find_objects, find_string_in_obj, find_strings,
    primitive_content,
};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct GoogleSession {
    pub cookie: String,
    #[serde(default)]
    pub visitor_data: String,
    #[serde(default)]
    pub data_sync_id: String,
}

/// Computes lowercase RFC 3174 SHA-1 digest as 40 hex characters (zero unsafe, zero extra deps).
pub fn sha1_hex(data: &[u8]) -> String {
    let mut h: [u32; 5] = [0x67452301, 0xEFCDAB89, 0x98BADCFE, 0x10325476, 0xC3D2E1F0];
    let bit_len = (data.len() as u64) * 8;
    let mut padded = Vec::with_capacity(data.len() + 72);
    padded.extend_from_slice(data);
    padded.push(0x80);
    while (padded.len() % 64) != 56 {
        padded.push(0);
    }
    padded.extend_from_slice(&bit_len.to_be_bytes());

    let mut w = [0_u32; 80];
    for chunk in padded.as_chunks::<64>().0 {
        for (i, word) in chunk.as_chunks::<4>().0.iter().enumerate() {
            w[i] = u32::from_be_bytes(*word);
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }
        let [mut a, mut b, mut c, mut d, mut e] = h;
        for (i, &wi) in w.iter().enumerate() {
            let (f, k) = match i {
                0..=19 => ((b & c) | ((!b) & d), 0x5A827999_u32),
                20..=39 => (b ^ c ^ d, 0x6ED9EBA1_u32),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8F1BBCDC_u32),
                _ => (b ^ c ^ d, 0xCA62C1D6_u32),
            };
            let temp = a
                .rotate_left(5)
                .wrapping_add(f)
                .wrapping_add(e)
                .wrapping_add(k)
                .wrapping_add(wi);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = temp;
        }
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
    }

    let mut out = String::with_capacity(40);
    for word in h {
        for byte in word.to_be_bytes() {
            out.push_str(&format!("{byte:02x}"));
        }
    }
    out
}

/// Extracts a cookie value by exact name from a semicolon-delimited `Cookie` header.
pub fn cookie_value<'a>(cookie: &'a str, name: &str) -> Option<&'a str> {
    let prefix_len = name.len() + 1;
    for part in cookie.split(';') {
        let trimmed = rl_jvm::trim(part);
        if let Some(rest) = trimmed.strip_prefix(name)
            && rest.starts_with('=')
        {
            return Some(&trimmed[prefix_len..]);
        }
    }
    None
}

/// Builds the YouTube/Google `Authorization` header value (`SAPISIDHASH`, and when present
/// `SAPISID1PHASH` and `SAPISID3PHASH` unless `plain` is true).
pub fn sapisid_hash(cookie: &str, origin: &str, timestamp_secs: i64, plain: bool) -> String {
    let hash_secret = |secret: &str| -> String {
        let payload = format!("{timestamp_secs} {secret} {origin}");
        sha1_hex(payload.as_bytes())
    };
    let sapisid = cookie_value(cookie, "SAPISID").unwrap_or("");
    let main = format!("SAPISIDHASH {timestamp_secs}_{}", hash_secret(sapisid));
    if plain {
        return main;
    }
    let mut parts = Vec::with_capacity(3);
    parts.push(main);
    if let Some(p1) = cookie_value(cookie, "__Secure-1PAPISID")
        && !rl_jvm::is_blank(p1)
    {
        parts.push(format!(
            "SAPISID1PHASH {timestamp_secs}_{}",
            hash_secret(p1)
        ));
    }
    if let Some(p3) = cookie_value(cookie, "__Secure-3PAPISID")
        && !rl_jvm::is_blank(p3)
    {
        parts.push(format!(
            "SAPISID3PHASH {timestamp_secs}_{}",
            hash_secret(p3)
        ));
    }
    parts.join(" ")
}

/// Volatile single-use rotating session cookies whose reuse across two paired devices causes
/// Google to revoke the approving device's rotation token.
const VOLATILE_ROTATING_COOKIES: &[&str] = &[
    "__secure-1psidts",
    "__secure-3psidts",
    "__secure-1psidcc",
    "__secure-3psidcc",
    "sidcc",
];

/// Returns `true` if `cookie` contains any volatile single-use rotating Google session cookie.
pub fn has_volatile_session_cookies(cookie: &str) -> bool {
    cookie.split(';').any(|raw_part| {
        let part = rl_jvm::trim(raw_part);
        part.split_once('=').is_some_and(|(k, v)| {
            !rl_jvm::trim(v).is_empty()
                && VOLATILE_ROTATING_COOKIES
                    .contains(&rl_jvm::trim(k).to_ascii_lowercase().as_str())
        })
    })
}

/// Removes volatile rotating cookies (`*PSIDTS`, `*PSIDCC`, `SIDCC`) while preserving durable
/// Google auth cookies (`SAPISID`, `SID`, `__Secure-1PSID`, `__Secure-3PSID`, `HSID`, `SSID`,
/// `APISID`, `LOGIN_INFO`, etc.) so a paired device can rotate its own independent session token.
pub fn strip_volatile_session_cookies(cookie: &str) -> String {
    cookie
        .split(';')
        .filter_map(|raw_part| {
            let part = rl_jvm::trim(raw_part);
            let (k, _) = part.split_once('=')?;
            let name_lower = rl_jvm::trim(k).to_ascii_lowercase();
            if VOLATILE_ROTATING_COOKIES.contains(&name_lower.as_str()) {
                None
            } else {
                Some(part.to_string())
            }
        })
        .collect::<Vec<_>>()
        .join("; ")
}

/// Merges `Set-Cookie` headers from `RotateCookies` into an existing semicolon cookie string,
/// preserving Kotlin `LinkedHashMap` insertion/update order and skipping empty / `Max-Age=0` cookies.
pub fn merge_rotated_cookies(existing_cookie: &str, set_cookie_headers: &[String]) -> String {
    let mut entries: Vec<(String, String)> = Vec::new();
    let upsert = |entries: &mut Vec<(String, String)>, name: String, value: String| {
        if let Some((_, existing_val)) = entries.iter_mut().find(|(k, _)| *k == name) {
            *existing_val = value;
        } else {
            entries.push((name, value));
        }
    };

    for raw_part in existing_cookie.split(';') {
        let part = rl_jvm::trim(raw_part);
        if let Some((k, v)) = part.split_once('=') {
            upsert(&mut entries, k.to_string(), v.to_string());
        }
    }

    for line in set_cookie_headers {
        let pair = line.split(';').next().map(rl_jvm::trim).unwrap_or("");
        let (name, value) = match pair.split_once('=') {
            Some((n, v)) => (rl_jvm::trim(n), v),
            None => ("", ""),
        };
        if !name.is_empty() && !value.is_empty() && !line.to_ascii_lowercase().contains("max-age=0")
        {
            upsert(&mut entries, name.to_string(), value.to_string());
        }
    }

    entries
        .into_iter()
        .map(|(k, v)| format!("{k}={v}"))
        .collect::<Vec<_>>()
        .join("; ")
}

/// Returns true when InnerTube rejected the request as unauthenticated or forbidden.
/// Returns `Some(true)` / `Some(false)` when `responseContext.serviceTrackingParams`
/// carries a `logged_in` flag (`"1"` / `"0"` / `"true"` / `"false"`), or `None` if absent.
fn response_logged_in_flag(response: &Value) -> Option<bool> {
    let services = response
        .get("responseContext")
        .and_then(|rc| rc.get("serviceTrackingParams"))
        .and_then(Value::as_array)?;
    let mut saw_false = false;
    let mut saw_true = false;
    for svc in services {
        let Some(params) = svc.get("params").and_then(Value::as_array) else {
            continue;
        };
        for param in params {
            if param.get("key").and_then(primitive_content).as_deref() != Some("logged_in") {
                continue;
            }
            match param.get("value").and_then(primitive_content).as_deref() {
                Some("0" | "false" | "FALSE") => saw_false = true,
                Some("1" | "true" | "TRUE") => saw_true = true,
                _ => {}
            }
        }
    }
    if saw_false {
        Some(false)
    } else if saw_true {
        Some(true)
    } else {
        None
    }
}

pub fn refused_as_signed_out(response: &Value) -> bool {
    if response_logged_in_flag(response) == Some(false) {
        return true;
    }
    let Some(error) = response.get("error").and_then(Value::as_object) else {
        return false;
    };
    let code = error
        .get("code")
        .and_then(primitive_content)
        .and_then(|s| s.parse::<i32>().ok());
    let status = error
        .get("status")
        .and_then(primitive_content)
        .unwrap_or_default();
    matches!(code, Some(401 | 403)) || status == "UNAUTHENTICATED" || status == "PERMISSION_DENIED"
}

/// Checks whether an `account/account_menu` response represents a signed-in account.
pub fn is_account_menu_signed_in(response: &Value) -> bool {
    if response_logged_in_flag(response) == Some(false) {
        return false;
    }
    let error = response.get("error").and_then(Value::as_object);
    !find_objects(response, "accountItemSectionRenderer").is_empty()
        || !find_objects(response, "activeAccountHeaderRenderer").is_empty()
        || find_strings(response, "email")
            .iter()
            .any(|email| email.contains('@'))
        || (error.is_none()
            && response.get("actions").is_some_and(|v| !v.is_null())
            && find_objects(response, "signInEndpoint").is_empty())
}

/// Returns `true` only when an `account/account_menu` response explicitly indicates
/// the session is signed out (never for transient 5xx/429 or malformed/empty responses).
pub fn is_account_menu_definitely_signed_out(response: &Value) -> bool {
    response_logged_in_flag(response) == Some(false)
        || !find_objects(response, "signInEndpoint").is_empty()
        || refused_as_signed_out(response)
}

fn display_text(elem: &Value) -> String {
    let runs = all_run_text(elem);
    if !rl_jvm::is_blank(&runs) {
        return rl_jvm::trim(&runs).to_string();
    }
    if let Some(simple) = crate::parse::find_string(elem, "simpleText")
        && !rl_jvm::is_blank(&simple)
    {
        return rl_jvm::trim(&simple).to_string();
    }
    if let Some(content) = crate::parse::find_string(elem, "content")
        && !rl_jvm::is_blank(&content)
    {
        return rl_jvm::trim(&content).to_string();
    }
    String::new()
}

/// Extracts account profile details from an `account/account_menu` response.
pub fn parse_account_profile_from_menu(response: &Value) -> Option<GoogleAccountProfile> {
    let header_opt = find_objects(response, "activeAccountHeaderRenderer")
        .into_iter()
        .next()
        .or_else(|| {
            find_objects(response, "googleAccountHeaderRenderer")
                .into_iter()
                .next()
        })
        .or_else(|| {
            find_objects(response, "accountHeaderRenderer")
                .into_iter()
                .next()
        });
    if let Some(header) = header_opt
        && let Some(profile) = parse_profile_from_header(header)
    {
        return Some(profile);
    }
    parse_account_profile_from_items(response)
}

fn parse_profile_from_header(header: &Map<String, Value>) -> Option<GoogleAccountProfile> {
    let name_from_account = header
        .get("accountName")
        .map(display_text)
        .unwrap_or_default();
    let name = if !rl_jvm::is_blank(&name_from_account) {
        name_from_account
    } else {
        let name_from_field = header
            .get("name")
            .or_else(|| header.get("title"))
            .map(display_text)
            .unwrap_or_default();
        if !rl_jvm::is_blank(&name_from_field) {
            name_from_field
        } else {
            find_string_in_obj(header, "name")
                .or_else(|| find_string_in_obj(header, "title"))
                .unwrap_or_default()
        }
    };
    if rl_jvm::is_blank(&name) {
        return None;
    }

    let email_raw = header
        .get("email")
        .map(display_text)
        .filter(|s| !rl_jvm::is_blank(s))
        .or_else(|| {
            find_strings(&Value::Object(header.clone()), "email")
                .into_iter()
                .find(|s| s.contains('@'))
        });
    let email = email_raw.filter(|s| !rl_jvm::is_blank(s));

    let handle_raw = header
        .get("channelHandle")
        .map(display_text)
        .filter(|s| !rl_jvm::is_blank(s))
        .or_else(|| find_string_in_obj(header, "channelHandle"));
    let channel_handle = handle_raw
        .map(|s| rl_jvm::trim(&s).to_string())
        .filter(|s| !rl_jvm::is_blank(s));

    let photo_url = header
        .get("accountPhoto")
        .and_then(Value::as_object)
        .and_then(best_artwork_url)
        .or_else(|| best_artwork_url(header));

    Some(GoogleAccountProfile {
        name,
        photo_url,
        email,
        channel_handle,
    })
}

/// Extracts the selected account profile from `account/accounts_list` or `getAccountSwitcherEndpoint`.
pub fn parse_account_profile_from_items(response: &Value) -> Option<GoogleAccountProfile> {
    let mut items = find_objects(response, "accountItem");
    items.extend(find_objects(response, "accountItemRenderer"));
    let item = items
        .iter()
        .copied()
        .find(|it| it.get("isSelected").and_then(primitive_content).as_deref() == Some("true"))
        .or_else(|| items.first().copied())?;

    let name = item
        .get("accountName")
        .map(display_text)
        .unwrap_or_default();
    if rl_jvm::is_blank(&name) {
        return None;
    }
    let photo_url = item
        .get("accountPhoto")
        .and_then(Value::as_object)
        .and_then(best_artwork_url)
        .or_else(|| best_artwork_url(item));
    let channel_handle = item
        .get("channelHandle")
        .map(display_text)
        .filter(|s| !rl_jvm::is_blank(s));
    let email = item
        .get("accountByline")
        .map(display_text)
        .filter(|s| !rl_jvm::is_blank(s))
        .or_else(|| item.get("email").map(display_text))
        .filter(|s| s.contains('@'));

    Some(GoogleAccountProfile {
        name,
        photo_url,
        email,
        channel_handle,
    })
}

/// Extracts `DATASYNC_ID` from YouTube Music HTML when `LOGGED_IN` is `"true"`.
pub fn extract_datasync_id_from_html(html: &str) -> Option<String> {
    let config_value = |name: &str| -> Option<String> {
        let needle = format!("\"{name}\"");
        let at = html.find(&needle)?;
        let colon = at + html[at..].find(':')?;
        let rest = html[colon + 1..].trim_start();
        if rest.starts_with("true") {
            return Some("true".to_string());
        }
        if rest.starts_with("false") {
            return Some("false".to_string());
        }
        let after_quote = rest.strip_prefix('"')?;
        let end = after_quote.find('"')?;
        Some(after_quote[..end].to_string())
    };

    if config_value("LOGGED_IN").as_deref() != Some("true") {
        return None;
    }
    let raw_id = config_value("DATASYNC_ID")?;
    let before_pipe = raw_id.split("||").next().unwrap_or("");
    let trimmed = rl_jvm::trim(before_pipe);
    if trimmed.len() >= 6 {
        Some(trimmed.to_string())
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn sha1_matches_rfc3174_vectors() {
        assert_eq!(sha1_hex(b""), "da39a3ee5e6b4b0d3255bfef95601890afd80709");
        assert_eq!(sha1_hex(b"abc"), "a9993e364706816aba3e25717850c26c9cd0d89d");
        assert_eq!(
            sha1_hex(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"),
            "84983e441c3bd26ebaae4aa1f95129e5e54670f1"
        );
    }

    #[test]
    fn sapisid_hash_plain_and_multi() {
        let cookie =
            "PREF=f1=50000000; SAPISID=abc_123; __Secure-1PAPISID=one_p; __Secure-3PAPISID=three_p";
        let plain = sapisid_hash(cookie, "https://music.youtube.com", 1_700_000_000, true);
        assert_eq!(
            plain,
            format!(
                "SAPISIDHASH 1700000000_{}",
                sha1_hex(b"1700000000 abc_123 https://music.youtube.com")
            )
        );
        let full = sapisid_hash(cookie, "https://music.youtube.com", 1_700_000_000, false);
        assert!(full.contains("SAPISIDHASH 1700000000_"));
        assert!(full.contains(" SAPISID1PHASH 1700000000_"));
        assert!(full.contains(" SAPISID3PHASH 1700000000_"));
    }

    #[test]
    fn merge_rotated_cookies_preserves_order_and_drops_max_age_zero() {
        let existing = "A=1; B=old; C=keep=eq";
        let headers = vec![
            "B=new; Path=/; HttpOnly".to_string(),
            "A=expired; Max-Age=0".to_string(),
            "D=added; Secure".to_string(),
            "Empty=; Path=/".to_string(),
        ];
        assert_eq!(
            merge_rotated_cookies(existing, &headers),
            "A=1; B=new; C=keep=eq; D=added"
        );
    }

    #[test]
    fn strip_volatile_session_cookies_keeps_durable_auth_tokens() {
        let full = "SAPISID=sapi1; __Secure-1PAPISID=p1; SID=sid1; __Secure-1PSIDTS=ts1; __Secure-3PSIDTS=ts3; __Secure-1PSIDCC=cc1; __Secure-3PSIDCC=cc3; SIDCC=sc1; LOGIN_INFO=li1";
        assert!(has_volatile_session_cookies(full));
        let stripped = strip_volatile_session_cookies(full);
        assert!(!has_volatile_session_cookies(&stripped));
        assert_eq!(
            stripped,
            "SAPISID=sapi1; __Secure-1PAPISID=p1; SID=sid1; LOGIN_INFO=li1"
        );
        assert!(!has_volatile_session_cookies("SAPISID=x; SID=y"));
    }

    #[test]
    fn refused_as_signed_out_checks_code_and_status() {
        assert!(refused_as_signed_out(&json!({"error": {"code": 401}})));
        assert!(refused_as_signed_out(&json!({"error": {"code": "403"}})));
        assert!(refused_as_signed_out(
            &json!({"error": {"status": "UNAUTHENTICATED"}})
        ));
        assert!(refused_as_signed_out(
            &json!({"error": {"status": "PERMISSION_DENIED"}})
        ));
        assert!(!refused_as_signed_out(&json!({"error": {"code": 404}})));
        assert!(!refused_as_signed_out(&json!({"ok": true})));
    }

    #[test]
    fn datasync_id_requires_logged_in_true() {
        let out = r#"ytcfg.set({"LOGGED_IN":false,"DATASYNC_ID":"12345678||99"});"#;
        assert_eq!(extract_datasync_id_from_html(out), None);
        let signed = r#"ytcfg.set({"LOGGED_IN": true, "DATASYNC_ID": "109876543||0"});"#;
        assert_eq!(
            extract_datasync_id_from_html(signed).as_deref(),
            Some("109876543")
        );
    }

    #[test]
    fn account_profile_menu_falls_back_to_account_items() {
        let payload = json!({
            "actions": [{
                "openPopupAction": {
                    "popup": {
                        "multiPageMenuRenderer": {
                            "sections": [{
                                "accountItemSectionRenderer": {
                                    "contents": [{
                                        "accountItem": {
                                            "accountName": {"simpleText": "Hasbiyek"},
                                            "accountByline": {"simpleText": "hasbiyek@example.com"},
                                            "channelHandle": {"simpleText": "@hasbiyek"},
                                            "isSelected": true
                                        }
                                    }]
                                }
                            }]
                        }
                    }
                }
            }]
        });
        let p = parse_account_profile_from_menu(&payload).expect("profile fallback");
        assert_eq!(p.name, "Hasbiyek");
        assert_eq!(p.email.as_deref(), Some("hasbiyek@example.com"));
        assert_eq!(p.channel_handle.as_deref(), Some("@hasbiyek"));
    }

    #[test]
    fn logged_in_zero_in_service_tracking_params_is_treated_as_signed_out() {
        let anon_http_200 = json!({
            "responseContext": {
                "serviceTrackingParams": [
                    {
                        "service": "GFEEDBACK",
                        "params": [
                            { "key": "logged_in", "value": "0" }
                        ]
                    }
                ]
            },
            "actions": [
                { "openPopupAction": { "popup": {} } }
            ]
        });
        assert!(refused_as_signed_out(&anon_http_200));
        assert!(!is_account_menu_signed_in(&anon_http_200));

        let signed_in_http_200 = json!({
            "responseContext": {
                "serviceTrackingParams": [
                    {
                        "service": "GFEEDBACK",
                        "params": [
                            { "key": "logged_in", "value": "1" }
                        ]
                    }
                ]
            },
            "actions": [
                { "openPopupAction": { "popup": {} } }
            ]
        });
        assert!(!refused_as_signed_out(&signed_in_http_200));
        assert!(is_account_menu_signed_in(&signed_in_http_200));
    }

    #[test]
    fn account_menu_transient_errors_are_not_definitely_signed_out() {
        let server_503 = json!({
            "error": {
                "code": 503,
                "status": "UNAVAILABLE",
                "message": "Service temporarily unavailable"
            }
        });
        assert!(!is_account_menu_definitely_signed_out(&server_503));

        let unauth_401 = json!({
            "error": {
                "code": 401,
                "status": "UNAUTHENTICATED"
            }
        });
        assert!(is_account_menu_definitely_signed_out(&unauth_401));

        let sign_in_prompt = json!({
            "actions": [{
                "openPopupAction": {
                    "popup": {
                        "multiPageMenuRenderer": {
                            "sections": [{
                                "compactLinkRenderer": {
                                    "navigationEndpoint": {
                                        "signInEndpoint": {}
                                    }
                                }
                            }]
                        }
                    }
                }
            }]
        });
        assert!(is_account_menu_definitely_signed_out(&sign_in_prompt));
    }
}
