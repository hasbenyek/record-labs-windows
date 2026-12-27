//! YouTube Music browse, search, and catalog models ported from `RecordLabsContracts.kt`.

use rl_core::models::Track;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CatalogItem {
    pub browse_id: String,
    pub title: String,
    #[serde(default)]
    pub subtitle: String,
    #[serde(default)]
    pub artwork_url: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "itemKind", rename_all = "camelCase")]
pub enum CatalogShelfItem {
    Track(Track),
    Catalog(CatalogItem),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CatalogShelf {
    pub title: String,
    #[serde(default)]
    pub items: Vec<CatalogShelfItem>,
    #[serde(default)]
    pub more_endpoint: Option<String>,
    #[serde(default)]
    pub more_params: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct CatalogPageData {
    pub title: String,
    #[serde(default)]
    pub subtitle: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub artwork_url: Option<String>,
    #[serde(default)]
    pub tracks: Vec<Track>,
    #[serde(default)]
    pub albums: Vec<CatalogItem>,
    #[serde(default)]
    pub shelves: Vec<CatalogShelf>,
    #[serde(default)]
    pub artist: String,
    #[serde(default)]
    pub year: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchTopResult {
    pub kind: String,
    #[serde(default)]
    pub track: Option<Track>,
    #[serde(default)]
    pub item: Option<CatalogItem>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchSummaryShelf {
    pub title: String,
    pub items: Vec<Track>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct SearchResults {
    #[serde(default)]
    pub tracks: Vec<Track>,
    #[serde(default)]
    pub albums: Vec<CatalogItem>,
    #[serde(default)]
    pub artists: Vec<CatalogItem>,
    #[serde(default)]
    pub playlists: Vec<CatalogItem>,
    #[serde(default)]
    pub summaries: Vec<SearchSummaryShelf>,
    #[serde(default)]
    pub filters: Vec<String>,
    #[serde(default)]
    pub top_result: Option<SearchTopResult>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum HomeShelfLayout {
    Cards,
    List,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HomeItem {
    pub title: String,
    #[serde(default)]
    pub subtitle: String,
    #[serde(default)]
    pub artwork_url: Option<String>,
    #[serde(default)]
    pub track: Option<Track>,
    #[serde(default)]
    pub browse_id: Option<String>,
    #[serde(default)]
    pub kind: Option<String>,
    #[serde(default)]
    pub url: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HomeShelf {
    pub title: String,
    pub items: Vec<HomeItem>,
    pub layout: HomeShelfLayout,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub more_browse_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub more_params: Option<String>,
}

impl HomeShelf {
    #[must_use]
    pub fn new(title: impl Into<String>, items: Vec<HomeItem>, layout: HomeShelfLayout) -> Self {
        Self {
            title: title.into(),
            items,
            layout,
            more_browse_id: None,
            more_params: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HomeChip {
    pub title: String,
    pub params: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct HomeFeed {
    #[serde(default)]
    pub shelves: Vec<HomeShelf>,
    #[serde(default)]
    pub continuation: Option<String>,
    #[serde(default)]
    pub chips: Vec<HomeChip>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GoogleAccountProfile {
    pub name: String,
    #[serde(default)]
    pub photo_url: Option<String>,
    #[serde(default)]
    pub email: Option<String>,
    #[serde(default)]
    pub channel_handle: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountPlaylistItem {
    pub browse_id: String,
    pub title: String,
    #[serde(default)]
    pub cover_url: Option<String>,
    #[serde(default)]
    pub remote_count: Option<i32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AccountPlaylistsResult {
    pub playlists: Vec<AccountPlaylistItem>,
    pub complete: bool,
    pub account_view: bool,
}
