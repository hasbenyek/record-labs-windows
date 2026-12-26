//! `rl-core-cli ytm <home|search-item|top-result|catalog-page|counterpart>`:
//! stdin (UTF-8 JSON) to single-line JSON, matching `parity-harness/.../Main.kt`.

use std::ffi::OsString;
use std::io::{Read, Write};
use std::process::ExitCode;

use clap::ArgMatches;
use rl_core::models::Track;
use rl_ytm::models::{CatalogItem, CatalogPageData, CatalogShelfItem, HomeFeed};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SearchItemIn {
    #[serde(default)]
    item: Option<Value>,
    #[serde(default)]
    fallback_artist: String,
    #[serde(default)]
    panel_item: Option<Value>,
    #[serde(default)]
    stats_samples: Vec<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SearchItemOut {
    track: Option<Track>,
    panel_track: Option<Track>,
    stats_flags: Vec<bool>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CatalogPageIn {
    #[serde(default)]
    kind: String,
    #[serde(default)]
    response: Value,
}

#[derive(Serialize)]
#[serde(tag = "itemKind", rename_all = "camelCase")]
enum ShelfItemOut<'a> {
    Track { track: &'a Track },
    Catalog { item: &'a CatalogItem },
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ShelfOut<'a> {
    title: &'a str,
    items: Vec<ShelfItemOut<'a>>,
    more_endpoint: Option<&'a str>,
    more_params: Option<&'a str>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct CatalogPageOut<'a> {
    title: &'a str,
    subtitle: &'a str,
    description: &'a str,
    artwork_url: Option<&'a str>,
    tracks: &'a [Track],
    albums: &'a [CatalogItem],
    shelves: Vec<ShelfOut<'a>>,
    artist: &'a str,
    year: &'a str,
}

impl<'a> From<&'a CatalogPageData> for CatalogPageOut<'a> {
    fn from(page: &'a CatalogPageData) -> Self {
        let shelves = page
            .shelves
            .iter()
            .map(|s| ShelfOut {
                title: &s.title,
                items: s
                    .items
                    .iter()
                    .map(|it| match it {
                        CatalogShelfItem::Track(t) => ShelfItemOut::Track { track: t },
                        CatalogShelfItem::Catalog(c) => ShelfItemOut::Catalog { item: c },
                    })
                    .collect(),
                more_endpoint: s.more_endpoint.as_deref(),
                more_params: s.more_params.as_deref(),
            })
            .collect();
        Self {
            title: &page.title,
            subtitle: &page.subtitle,
            description: &page.description,
            artwork_url: page.artwork_url.as_deref(),
            tracks: &page.tracks,
            albums: &page.albums,
            shelves,
            artist: &page.artist,
            year: &page.year,
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CounterpartIn {
    #[serde(default)]
    video_id: String,
    #[serde(default)]
    wrapper: Value,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct AuthIn {
    #[serde(default)]
    cookie: String,
    #[serde(default)]
    origin: String,
    #[serde(default)]
    timestamp_sec: i64,
    #[serde(default)]
    plain: bool,
    #[serde(default)]
    set_cookies: Vec<String>,
    #[serde(default)]
    response: Value,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct AuthOut {
    sapisid_hash: String,
    merged_cookies: String,
    refused_as_signed_out: bool,
}

/// Answers `ytm <home|search-item|top-result|catalog-page|counterpart|auth>`; others go to Kotlin.
pub fn run(matches: &ArgMatches) -> Option<ExitCode> {
    let args: Vec<&OsString> = matches
        .get_many::<OsString>("args")
        .map(Iterator::collect)
        .unwrap_or_default();
    if args.len() != 1 {
        return None;
    }
    let sub = args[0].as_os_str();
    let handled = matches!(
        sub.to_str(),
        Some("home" | "search-item" | "top-result" | "catalog-page" | "counterpart" | "auth")
    );
    if !handled {
        return None;
    }

    let mut input = Vec::new();
    if std::io::stdin().read_to_end(&mut input).is_err() {
        return Some(ExitCode::FAILURE);
    }
    let raw = String::from_utf8_lossy(&input);

    let mut out = String::new();
    match sub.to_str() {
        Some("home") => {
            let Ok(root) = serde_json::from_str::<Value>(&raw) else {
                return Some(ExitCode::FAILURE);
            };
            let feed: HomeFeed = rl_ytm::parse::parse_home_feed(&root);
            match serde_json::to_string(&feed) {
                Ok(json) => out.push_str(&json),
                Err(_) => return Some(ExitCode::FAILURE),
            }
            out.push('\n');
        }
        Some("search-item") => {
            let Ok(req) = serde_json::from_str::<SearchItemIn>(&raw) else {
                return Some(ExitCode::FAILURE);
            };
            let track = req
                .item
                .as_ref()
                .and_then(|v| v.as_object())
                .and_then(|obj| rl_ytm::parse::track_from_search_item(obj, &req.fallback_artist));
            let panel_track = req
                .panel_item
                .as_ref()
                .and_then(|v| v.as_object())
                .and_then(rl_ytm::parse::track_from_playlist_panel_item);
            let stats_flags = req
                .stats_samples
                .iter()
                .map(|s| rl_ytm::parse::looks_like_duration_or_stats(s))
                .collect();
            let res = SearchItemOut {
                track,
                panel_track,
                stats_flags,
            };
            match serde_json::to_string(&res) {
                Ok(json) => out.push_str(&json),
                Err(_) => return Some(ExitCode::FAILURE),
            }
            out.push('\n');
        }
        Some("top-result") => {
            let Ok(card) = serde_json::from_str::<Value>(&raw) else {
                return Some(ExitCode::FAILURE);
            };
            let empty = Map::new();
            let card_obj = card.as_object().unwrap_or(&empty);
            let res = rl_ytm::parse::top_result_from_card(card_obj);
            match res {
                None => out.push_str("null\n"),
                Some(top) => {
                    match serde_json::to_string(&top) {
                        Ok(json) => out.push_str(&json),
                        Err(_) => return Some(ExitCode::FAILURE),
                    }
                    out.push('\n');
                }
            }
        }
        Some("catalog-page") => {
            let Ok(req) = serde_json::from_str::<CatalogPageIn>(&raw) else {
                return Some(ExitCode::FAILURE);
            };
            let page = rl_ytm::parse::parse_catalog_page_offline(&req.response, &req.kind);
            let dto = CatalogPageOut::from(&page);
            match serde_json::to_string(&dto) {
                Ok(json) => out.push_str(&json),
                Err(_) => return Some(ExitCode::FAILURE),
            }
            out.push('\n');
        }
        Some("counterpart") => {
            let Ok(req) = serde_json::from_str::<CounterpartIn>(&raw) else {
                return Some(ExitCode::FAILURE);
            };
            let empty = Map::new();
            let wrapper_obj = req.wrapper.as_object().unwrap_or(&empty);
            let res = rl_ytm::parse::counterpart_from_wrapper(wrapper_obj, &req.video_id);
            match res {
                None => out.push_str("null\n"),
                Some(cp) => {
                    match serde_json::to_string(&cp) {
                        Ok(json) => out.push_str(&json),
                        Err(_) => return Some(ExitCode::FAILURE),
                    }
                    out.push('\n');
                }
            }
        }
        Some("auth") => {
            let Ok(req) = serde_json::from_str::<AuthIn>(&raw) else {
                return Some(ExitCode::FAILURE);
            };
            let dto = AuthOut {
                sapisid_hash: rl_ytm::auth::sapisid_hash(
                    &req.cookie,
                    &req.origin,
                    req.timestamp_sec,
                    req.plain,
                ),
                merged_cookies: rl_ytm::auth::merge_rotated_cookies(&req.cookie, &req.set_cookies),
                refused_as_signed_out: rl_ytm::auth::refused_as_signed_out(&req.response),
            };
            match serde_json::to_string(&dto) {
                Ok(json) => out.push_str(&json),
                Err(_) => return Some(ExitCode::FAILURE),
            }
            out.push('\n');
        }
        _ => return None,
    }

    let mut stdout = std::io::stdout().lock();
    if stdout
        .write_all(out.as_bytes())
        .and_then(|()| stdout.flush())
        .is_err()
    {
        return Some(ExitCode::FAILURE);
    }
    Some(ExitCode::SUCCESS)
}
