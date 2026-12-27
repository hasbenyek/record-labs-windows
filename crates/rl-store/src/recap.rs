//! Record Labs Recap analytics engine, civil calendar helpers, and Google Takeout
//! `watch-history.json` importer.

use std::cmp::Reverse;
use std::collections::{BTreeSet, HashMap, HashSet};

use rl_core::models::{Track, UNKNOWN_ARTIST, is_placeholder_artist};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::library::{MIN_LISTEN_MS, WindowsLibrarySnapshot, WindowsListenEvent};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RecapPeriod {
    #[default]
    AllTime,
    Year(i32),
    Month {
        year: i32,
        month: u32,
    },
}

impl RecapPeriod {
    pub fn label(&self) -> String {
        match *self {
            Self::AllTime => "All-Time".to_string(),
            Self::Year(y) => y.to_string(),
            Self::Month { year, month } => format!("{} {year}", month_full_name(month)),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RecapSourceFilter {
    #[default]
    Combined,
    RecordLabsOnly,
    YouTubeMusicOnly,
}

impl RecapSourceFilter {
    pub fn label(&self) -> &'static str {
        match self {
            Self::Combined => "Combined",
            Self::RecordLabsOnly => "Record Labs",
            Self::YouTubeMusicOnly => "YouTube Music",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecapTrackStat {
    pub track: Track,
    pub play_time_ms: i64,
    pub play_count: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecapArtistStat {
    pub name: String,
    pub artwork_url: Option<String>,
    pub play_time_ms: i64,
    pub play_count: usize,
    pub share_pct: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecapAlbumStat {
    pub title: String,
    pub artist: String,
    pub artwork_url: Option<String>,
    pub play_time_ms: i64,
    pub play_count: usize,
    pub unique_tracks: usize,
}

/// Fairly scores an album by balancing **both** how many distinct tracks from that album
/// the listener plays (`unique_tracks`) and total rotation (`play_time_ms` / `play_count`),
/// damping single-song loops so one looped song never dominates genuine multi-track albums.
pub fn album_rotation_score(play_time_ms: i64, play_count: usize, unique_tracks: usize) -> i64 {
    let mins = (play_time_ms.max(0) as f64 / 60_000.0).max(0.0);
    let plays = play_count.max(1) as f64;
    let effective_mins = mins.powf(0.78);
    let effective_plays = plays.powf(0.78);
    let breadth = match unique_tracks {
        0..=1 => 0.32,
        2 => 1.00,
        3 => 1.45,
        4 => 1.85,
        _ => 1.85 + 0.25 * (unique_tracks.saturating_sub(4).min(12) as f64),
    };
    ((effective_mins * 0.65 + effective_plays * 2.10) * breadth * 1_000.0).round() as i64
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecapMonthBucket {
    pub year: i32,
    pub month: u32,
    pub label: String,
    pub play_time_ms: i64,
    pub play_count: usize,
    pub top_track: Option<Track>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RecapPersona {
    pub title: String,
    pub badge: String,
    pub description: String,
    pub why_reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecapMusicMbti {
    pub code: String,
    pub archetype: String,
    pub top_genre: String,
    pub roast_line: String,
    pub traits: Vec<String>,
    pub letter_breakdown: [(String, String); 4],
    pub style_tags: Vec<String>,
    pub visual_motif: String,
}

impl Default for RecapMusicMbti {
    fn default() -> Self {
        Self {
            code: "ENFP".to_string(),
            archetype: "The Free Spirit".to_string(),
            top_genre: "Eclectic Mix".to_string(),
            roast_line: "Spin a few tracks first so we can reveal your full music personality."
                .to_string(),
            traits: vec![
                "Mood Switcher".to_string(),
                "Curiosity First".to_string(),
                "No Skip Energy".to_string(),
            ],
            letter_breakdown: [
                (
                    "E".to_string(),
                    "Main-stage energy ready to share".to_string(),
                ),
                (
                    "N".to_string(),
                    "Chasing fresh hooks & sonic vibes".to_string(),
                ),
                (
                    "F".to_string(),
                    "Plays strictly by current mood".to_string(),
                ),
                (
                    "P".to_string(),
                    "Queue changes every single hour".to_string(),
                ),
            ],
            style_tags: vec![
                "Pop".to_string(),
                "Indie".to_string(),
                "Acoustic".to_string(),
                "Alternative".to_string(),
            ],
            visual_motif: "free_spirit_ribbon".to_string(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecapGenreShare {
    pub name: String,
    pub share_pct: u32,
    pub weight: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecapMoodScores {
    pub happy: u32,
    pub chill: u32,
    pub sad: u32,
    pub energetic: u32,
    pub calm: u32,
    pub dominant_mood: String,
    pub summary: String,
}

impl Default for RecapMoodScores {
    fn default() -> Self {
        Self {
            happy: 62,
            chill: 70,
            sad: 45,
            energetic: 60,
            calm: 66,
            dominant_mood: "Balanced Flow".to_string(),
            summary: "Your queue shifts smoothly between bright hooks and mellow moments."
                .to_string(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecapVibe {
    pub word: String,
    pub subtitle: String,
    pub description: String,
}

impl Default for RecapVibe {
    fn default() -> Self {
        Self {
            word: "Ethereal".to_string(),
            subtitle: "A truly one-of-a-kind taste.".to_string(),
            description:
                "You seek beauty in music, cherish subtle melodies, and vibe with the dreamy side of sound."
                    .to_string(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RecapEra {
    pub chapter_label: String,
    pub era_title: String,
    pub top_artist: String,
    pub top_track_title: String,
    pub artwork_url: Option<String>,
    pub play_time_ms: i64,
    pub play_count: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RecapSummary {
    pub period: RecapPeriod,
    pub source_filter: RecapSourceFilter,
    pub total_play_time_ms: i64,
    pub total_plays: usize,
    pub unique_tracks: usize,
    pub unique_artists: usize,
    pub longest_streak_days: usize,
    pub peak_hour: u32,
    pub peak_window_label: String,
    pub hourly_minutes: [u64; 24],
    pub monthly_buckets: Vec<RecapMonthBucket>,
    pub top_tracks: Vec<RecapTrackStat>,
    pub top_artists: Vec<RecapArtistStat>,
    pub top_albums: Vec<RecapAlbumStat>,
    pub persona: RecapPersona,
    pub music_mbti: RecapMusicMbti,
    pub genre_breakdown: Vec<RecapGenreShare>,
    pub mood_scores: RecapMoodScores,
    pub vibe: RecapVibe,
    pub library_liked_count: usize,
    pub library_saved_count: usize,
    pub available_years: Vec<i32>,
    pub available_months: Vec<(i32, u32)>,
    pub has_estimated_ytm: bool,
    pub record_labs_events: usize,
    pub ytm_events: usize,
    pub active_days_count: usize,
    pub biggest_day_label: String,
    pub biggest_day_ms: i64,
    pub biggest_day_plays: usize,
    pub binge_track: Option<RecapTrackStat>,
    pub binge_day_label: String,
    pub day_of_week_minutes: [u64; 7],
    pub peak_weekday_index: usize,
    pub time_quadrant_pcts: [u32; 4],
    pub eras: Vec<RecapEra>,
}

pub fn weekday_short_name(idx: usize) -> &'static str {
    match idx {
        0 => "Mon",
        1 => "Tue",
        2 => "Wed",
        3 => "Thu",
        4 => "Fri",
        5 => "Sat",
        _ => "Sun",
    }
}

pub fn weekday_full_name(idx: usize) -> &'static str {
    match idx {
        0 => "Monday",
        1 => "Tuesday",
        2 => "Wednesday",
        3 => "Thursday",
        4 => "Friday",
        5 => "Saturday",
        _ => "Sunday",
    }
}

pub fn month_short_name(month: u32) -> &'static str {
    match month {
        1 => "Jan",
        2 => "Feb",
        3 => "Mar",
        4 => "Apr",
        5 => "May",
        6 => "Jun",
        7 => "Jul",
        8 => "Aug",
        9 => "Sep",
        10 => "Oct",
        11 => "Nov",
        12 => "Dec",
        _ => "",
    }
}

pub fn month_full_name(month: u32) -> &'static str {
    match month {
        1 => "January",
        2 => "February",
        3 => "March",
        4 => "April",
        5 => "May",
        6 => "June",
        7 => "July",
        8 => "August",
        9 => "September",
        10 => "October",
        11 => "November",
        12 => "December",
        _ => "",
    }
}

/// Converts Unix milliseconds + `tz_offset_secs` into `(year, month 1..=12, day 1..=31, hour 0..=23, min, sec)`.
/// Uses Howard Hinnant's proleptic Gregorian calendar algorithm.
pub fn unix_ms_to_ymd_hms(unix_ms: i64, tz_offset_secs: i64) -> (i32, u32, u32, u32, u32, u32) {
    let total_secs = unix_ms.div_euclid(1_000) + tz_offset_secs;
    let days = total_secs.div_euclid(86_400);
    let sec_of_day = total_secs.rem_euclid(86_400);
    let hour = (sec_of_day / 3_600) as u32;
    let min = ((sec_of_day % 3_600) / 60) as u32;
    let sec = (sec_of_day % 60) as u32;

    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let year = (y + if m <= 2 { 1 } else { 0 }) as i32;
    (year, m, d, hour, min, sec)
}

/// Inverse calendar helper: returns Unix milliseconds for `00:00:00 UTC` on `(year, month, day)`.
pub fn ymd_to_unix_ms(year: i32, month: u32, day: u32) -> i64 {
    let y = i64::from(year) - if month <= 2 { 1 } else { 0 };
    let m = i64::from(month);
    let d = i64::from(day);
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = if m > 2 { m - 3 } else { m + 9 };
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    days * 86_400 * 1_000
}

/// Parses ISO-8601 timestamps like `2026-04-12T15:30:45.123Z` or `2026-04-12T15:30:45+07:00`.
pub fn parse_iso8601_utc_ms(raw: &str) -> Option<i64> {
    let s = raw.trim();
    if s.len() < 19 {
        return None;
    }
    let year: i32 = s.get(0..4)?.parse().ok()?;
    let month: u32 = s.get(5..7)?.parse().ok()?;
    let day: u32 = s.get(8..10)?.parse().ok()?;
    let hour: i64 = s.get(11..13)?.parse().ok()?;
    let min: i64 = s.get(14..16)?.parse().ok()?;
    let sec: i64 = s.get(17..19)?.parse().ok()?;
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) || hour > 23 || min > 59 || sec > 60 {
        return None;
    }
    let rest = s.get(19..).unwrap_or("");
    let mut ms_frac: i64 = 0;
    let mut tz_part = rest;
    if let Some(after_dot) = rest.strip_prefix('.') {
        let end = after_dot
            .find(|c: char| !c.is_ascii_digit())
            .unwrap_or(after_dot.len());
        let frac_str = &after_dot[..end.min(3)];
        if !frac_str.is_empty() {
            let mut val: i64 = frac_str.parse().unwrap_or(0);
            for _ in frac_str.len()..3 {
                val *= 10;
            }
            ms_frac = val;
        }
        tz_part = &after_dot[end..];
    }
    let tz_offset_ms: i64 = if tz_part.starts_with('+') || tz_part.starts_with('-') {
        let sign: i64 = if tz_part.starts_with('-') { -1 } else { 1 };
        let clean = tz_part[1..].replace(':', "");
        if clean.len() >= 4 {
            let th: i64 = clean[0..2].parse().ok()?;
            let tm: i64 = clean[2..4].parse().ok()?;
            sign * (th * 3600 + tm * 60) * 1_000
        } else {
            0
        }
    } else {
        0
    };
    let day_ms = ymd_to_unix_ms(year, month, day);
    Some(day_ms + ((hour * 3600 + min * 60 + sec) * 1_000) + ms_frac - tz_offset_ms)
}

fn primary_artist_name(raw: &str) -> String {
    let trimmed = rl_jvm::trim(raw);
    if is_placeholder_artist(trimmed) {
        return UNKNOWN_ARTIST.to_string();
    }
    for sep in [" • ", " · ", ", ", " & ", " feat. ", " ft. "] {
        if let Some((first, _)) = trimmed.split_once(sep) {
            let clean = rl_jvm::trim(first);
            if !rl_jvm::is_blank(clean) {
                return clean.to_string();
            }
        }
    }
    trimmed.to_string()
}

fn peak_window_description(hour: u32) -> &'static str {
    match hour {
        5..=11 => "Morning (05:00 - 11:59)",
        12..=16 => "Afternoon (12:00 - 16:59)",
        17..=20 => "Evening (17:00 - 20:59)",
        _ => "Night Owl (21:00 - 04:59)",
    }
}

fn compute_longest_streak(day_indices: &BTreeSet<i64>) -> usize {
    let mut best = 0usize;
    let mut cur = 0usize;
    let mut prev: Option<i64> = None;
    for &d in day_indices {
        if prev.is_some_and(|p| d == p + 1) {
            cur += 1;
        } else {
            cur = 1;
        }
        best = best.max(cur);
        prev = Some(d);
    }
    best
}

fn is_placeholder_album(raw: &str) -> bool {
    let trimmed = rl_jvm::trim(raw);
    rl_jvm::is_blank(trimmed)
        || matches!(
            trimmed.to_lowercase().as_str(),
            "single" | "unknown album" | "album" | "youtube music" | "unknown"
        )
}

fn supplement_top_albums_from_rotation(
    top_albums: &mut Vec<RecapAlbumStat>,
    top_tracks: &[RecapTrackStat],
) {
    if top_albums.len() >= 5 {
        return;
    }
    let mut existing_keys: HashSet<String> = top_albums
        .iter()
        .map(|a| format!("{}|{}", a.title.to_lowercase(), a.artist.to_lowercase()))
        .collect();

    for st in top_tracks {
        if top_albums.len() >= 5 {
            break;
        }
        let artist_name = primary_artist_name(&st.track.artist);
        let alb_clean = rl_jvm::trim(&st.track.album);
        let base_title = if !is_placeholder_album(alb_clean) {
            alb_clean.to_string()
        } else {
            format!("{} (Single)", rl_jvm::trim(&st.track.title))
        };
        let key = format!(
            "{}|{}",
            base_title.to_lowercase(),
            artist_name.to_lowercase()
        );
        if existing_keys.insert(key) {
            top_albums.push(RecapAlbumStat {
                title: base_title,
                artist: artist_name,
                artwork_url: st.track.artwork_url.clone(),
                play_time_ms: st.play_time_ms,
                play_count: st.play_count,
                unique_tracks: 1,
            });
        }
    }
}

fn derive_persona(
    total_plays: usize,
    unique_tracks: usize,
    unique_artists: usize,
    peak_hour: u32,
    top_artist_name: &str,
    top_artist_share_pct: u32,
    time_quadrant_pcts: [u32; 4],
) -> RecapPersona {
    let night_pct = time_quadrant_pcts[3];
    let morning_pct = time_quadrant_pcts[0];
    let repeat_ratio = if unique_tracks > 0 {
        (total_plays as f32 / unique_tracks as f32).max(1.0)
    } else {
        1.0
    };
    let artist_display = if is_placeholder_artist(top_artist_name) {
        "your #1 artist"
    } else {
        top_artist_name
    };

    if total_plays == 0 {
        return RecapPersona {
            title: "Ready to Listen".to_string(),
            badge: "Fresh Start".to_string(),
            description: "Your listening era hasn't started yet — press play to unlock your vibe.".to_string(),
            why_reason: "Play a few songs over 30 seconds or sync YouTube Music so Record Labs can map out your listening habit.".to_string(),
        };
    }
    if !(5..22).contains(&peak_hour) || night_pct >= 38 {
        return RecapPersona {
            title: "Night Owl".to_string(),
            badge: "After-Dark Listener".to_string(),
            description: "Your headphones come alive when the world slows down. Midnight playlists, late-night feels, and main-character hours are your natural habitat.".to_string(),
            why_reason: format!(
                "Why Night Owl? Your listening peaked around {:02}:00, and {night_pct}% of all your sessions happened after dark (9 PM – 4 AM).",
                peak_hour
            ),
        };
    }
    if (5..=9).contains(&peak_hour) || morning_pct >= 38 {
        return RecapPersona {
            title: "Early Bird".to_string(),
            badge: "Morning Starter".to_string(),
            description: "Before anyone else is awake, you already have a soundtrack running. Music is your coffee in audio form.".to_string(),
            why_reason: format!(
                "Why Early Bird? Your top activity spike hit {:02}:00, with {morning_pct}% of your listening happening in the morning window (5 AM – 11 AM).",
                peak_hour
            ),
        };
    }
    if top_artist_share_pct >= 30 && unique_artists > 0 {
        return RecapPersona {
            title: "True Loyalist".to_string(),
            badge: "Deep Devotion".to_string(),
            description: "No half-measures here: once an artist locks in your rotation, you live inside their whole discography.".to_string(),
            why_reason: format!(
                "Why True Loyalist? {artist_display} carried {top_artist_share_pct}% of your entire listening runtime across the recap window."
            ),
        };
    }
    if total_plays >= unique_tracks.saturating_mul(3) && unique_tracks > 0 {
        return RecapPersona {
            title: "Replay Addict".to_string(),
            badge: "Zero Skips".to_string(),
            description: "When a chorus hits your soul, once is never enough. You squeeze every drop of dopamine out of your comfort tracks.".to_string(),
            why_reason: format!(
                "Why Replay Addict? You replayed each track an average of {repeat_ratio:.1}× across {total_plays} total plays."
            ),
        };
    }
    if unique_artists >= (total_plays / 2).max(12) {
        return RecapPersona {
            title: "Sound Explorer".to_string(),
            badge: "Genre Hopper".to_string(),
            description: "Your queue refuses to sit still — always jumping across fresh voices, surprise deep cuts, and different moods.".to_string(),
            why_reason: format!(
                "Why Sound Explorer? You tapped into {unique_artists} distinct artists across {unique_tracks} unique songs with minimal repetition."
            ),
        };
    }
    RecapPersona {
        title: "The Curator".to_string(),
        badge: "Taste Maker".to_string(),
        description: "You've got range: blending die-hard favorites with fresh discoveries so the vibe stays immaculate all day long.".to_string(),
        why_reason: format!(
            "Why The Curator? You balanced {unique_tracks} tracks across {unique_artists} artists with your peak groove hitting around {:02}:00.",
            peak_hour
        ),
    }
}

const GENRE_RULES: [(&str, &str, &[&str]); 9] = [
    (
        "Pop",
        "Pop",
        &[
            "taylor swift",
            "tate mcrae",
            "sabrina carpenter",
            "dua lipa",
            "ariana grande",
            "olivia rodrigo",
            "billie eilish",
            "charli xcx",
            "carly rae jepsen",
            "chappell roan",
            "katy perry",
            "lady gaga",
            "bruno mars",
            "ed sheeran",
            "harry styles",
            "selena gomez",
            "camila cabello",
            "shawn mendes",
            "justin bieber",
            "gracie abrams",
            "malcolm todd",
            "short n' sweet",
            "midnights",
        ],
    ),
    (
        "Indie / Alternative",
        "Indie",
        &[
            "phoebe bridgers",
            "beabadoobee",
            "clairo",
            "laufey",
            "mitski",
            "faye webster",
            "men i trust",
            "cigarettes after sex",
            "mac demarco",
            "tame impala",
            "arctic monkeys",
            "the 1975",
            "rex orange county",
            "boygenius",
            "wallows",
            "conan gray",
            "beach house",
            "lorde",
            "lana del rey",
            "the neighbourhood",
            "lomba sihir",
            "motion sickness",
            "stranger in the alps",
        ],
    ),
    (
        "R&B / Soul",
        "R&B",
        &[
            "frank ocean",
            "the weeknd",
            "daniel caesar",
            "brent faiyaz",
            "h.e.r.",
            "khalid",
            "summer walker",
            "giveon",
            "kehlani",
            "steve lacy",
            "kali uchis",
            "doja cat",
            "snoh aalegra",
            "rich brian",
        ],
    ),
    (
        "Indo Pop / Nusantara",
        "Indo Pop",
        &[
            "tulus",
            "hindia",
            "nadin amizah",
            "bernadya",
            "sal priadi",
            "pamungkas",
            "juicy luicy",
            "mahalini",
            "tiara andini",
            "lyodra",
            "raisa",
            "isyana sarasvati",
            "sheila on 7",
            "dewa 19",
            "peterpan",
            "reality club",
            "fourtwnty",
            "rizky febian",
            "yura yunita",
            "semua orang pernah",
        ],
    ),
    (
        "Hip-Hop / Rap",
        "Hip-Hop",
        &[
            "kendrick lamar",
            "drake",
            "travis scott",
            "kanye west",
            "a$ap rocky",
            "asap rocky",
            "tyler, the creator",
            "j. cole",
            "metro boomin",
            "playboi carti",
            "21 savage",
            "lil uzi vert",
            "post malone",
            "eminem",
            "nicki minaj",
            "snoop dogg",
            "ice cube",
            "don toliver",
            "hip-hop",
            "hip hop",
        ],
    ),
    (
        "Electronic / EDM",
        "Electronic",
        &[
            "zedd",
            "fred again",
            "calvin harris",
            "martin garrix",
            "illenium",
            "porter robinson",
            "madeon",
            "flume",
            "odesza",
            "kygo",
            "avicii",
            "daft punk",
            "disclosure",
            "skrillex",
            "alan walker",
            "marshmello",
            "tiesto",
            "the chainsmokers",
            "synthwave",
            "electronic",
            "remix",
            "nightcore",
        ],
    ),
    (
        "K-Pop / Asian Pop",
        "K-Pop",
        &[
            "newjeans",
            "blackpink",
            "twice",
            "aespa",
            "le sserafim",
            "stray kids",
            "seventeen",
            "jung kook",
            "jennie",
            "yoasobi",
            "kenshi yonezu",
            "fujii kaze",
            "vaundy",
            "babymonster",
            "illit",
            "k-pop",
            "j-pop",
        ],
    ),
    (
        "Rock / Metal / Punk",
        "Rock",
        &[
            "radiohead",
            "paramore",
            "linkin park",
            "coldplay",
            "green day",
            "nirvana",
            "foo fighters",
            "my chemical romance",
            "fall out boy",
            "bring me the horizon",
            "deftones",
            "metallica",
            "red hot chili",
            "the strokes",
            "neck deep",
            "blink-182",
            "guns n' roses",
        ],
    ),
    (
        "Jazz / Lo-Fi / Classical",
        "Jazz & Lo-Fi",
        &[
            "lo-fi",
            "lofi",
            "jazz",
            "piano",
            "acoustic",
            "instrumental",
            "chopin",
            "debussy",
            "bill evans",
            "chet baker",
            "miles davis",
            "nujabes",
            "ambient",
            "classical",
        ],
    ),
];

/// Exact individual artist credit names paired with `GENRE_RULES` index, matched only after
/// splitting an artist credit string on `,`, `&`, `/`, `feat.`, `ft.`, etc.
const EXACT_ARTIST_GENRE: [(usize, &[&str]); 9] = [
    (0, &["charli", "lorde"]),
    (1, &["mitski", "clairo", "laufey", "wallows"]),
    (2, &["niki", "sza", "joji", "keshi", "dean", "tyla"]),
    (3, &["noah", "isyana", "feast", ".feast"]),
    (4, &["future", "lil uzi"]),
    (5, &["flume", "madeon", "kygo"]),
    (6, &["bts", "ive", "iu", "ado", "rose", "rosé"]),
    (7, &["muse", "queen", "oasis"]),
    (8, &["lamp"]),
];

fn contains_whole_token(haystack_lower: &str, needle_lower: &str) -> bool {
    if needle_lower.is_empty() {
        return false;
    }
    let first_alnum = needle_lower
        .chars()
        .next()
        .is_some_and(char::is_alphanumeric);
    let last_alnum = needle_lower
        .chars()
        .next_back()
        .is_some_and(char::is_alphanumeric);
    let mut start = 0usize;
    while let Some(rel) = haystack_lower[start..].find(needle_lower) {
        let pos = start + rel;
        let end = pos + needle_lower.len();
        let left_ok = if first_alnum {
            haystack_lower[..pos]
                .chars()
                .next_back()
                .is_none_or(|c| !c.is_alphanumeric())
        } else {
            true
        };
        let right_ok = if last_alnum {
            haystack_lower[end..]
                .chars()
                .next()
                .is_none_or(|c| !c.is_alphanumeric())
        } else {
            true
        };
        if left_ok && right_ok {
            return true;
        }
        start = pos
            + haystack_lower[pos..]
                .chars()
                .next()
                .map_or(1, char::len_utf8);
    }
    false
}

fn match_exact_artist_credit(artist_raw: &str, scores: &mut [usize; 9], weight: usize) {
    let lower = artist_raw.to_lowercase();
    for raw_part in lower.split([',', '&', '/', '•', '·', '×']) {
        let mut part = raw_part.trim();
        for sep in [" feat. ", " ft. ", " featuring "] {
            if let Some((head, tail)) = part.split_once(sep) {
                for sub in [head.trim(), tail.trim()] {
                    if !sub.is_empty() {
                        for (gi, names) in EXACT_ARTIST_GENRE {
                            if names.contains(&sub) {
                                scores[gi] += weight;
                            }
                        }
                    }
                }
                part = "";
                break;
            }
        }
        if !part.is_empty() {
            for (gi, names) in EXACT_ARTIST_GENRE {
                if names.contains(&part) {
                    scores[gi] += weight;
                }
            }
        }
    }
}

fn score_genres(
    top_tracks: &[RecapTrackStat],
    top_artists: &[RecapArtistStat],
    top_albums: &[RecapAlbumStat],
) -> [usize; 9] {
    let mut scores = [0usize; 9];
    for a in top_artists.iter().take(25) {
        let low = a.name.to_lowercase();
        let mins = (a.play_time_ms.max(0) as usize) / 60_000;
        let weight = mins.max(1) + a.play_count * 2;
        for (gi, (_, _, kws)) in GENRE_RULES.iter().enumerate() {
            if kws.iter().any(|k| contains_whole_token(&low, k)) {
                scores[gi] += weight * 2;
            }
        }
        match_exact_artist_credit(&a.name, &mut scores, weight * 2);
    }
    for t in top_tracks.iter().take(40) {
        let hay = format!(
            "{} {} {}",
            t.track.title.to_lowercase(),
            t.track.artist.to_lowercase(),
            t.track.album.to_lowercase()
        );
        let mins = (t.play_time_ms.max(0) as usize) / 60_000;
        let weight = mins.max(1) + t.play_count * 2;
        for (gi, (_, _, kws)) in GENRE_RULES.iter().enumerate() {
            if kws.iter().any(|k| contains_whole_token(&hay, k)) {
                scores[gi] += weight;
            }
        }
        match_exact_artist_credit(&t.track.artist, &mut scores, weight);
    }
    for (idx, alb) in top_albums.iter().take(8).enumerate() {
        let hay = format!("{} {}", alb.title.to_lowercase(), alb.artist.to_lowercase());
        let weight = (8usize.saturating_sub(idx)).max(1) + alb.unique_tracks;
        for (gi, (_, _, kws)) in GENRE_RULES.iter().enumerate() {
            if kws.iter().any(|k| contains_whole_token(&hay, k)) {
                scores[gi] += weight;
            }
        }
        match_exact_artist_credit(&alb.artist, &mut scores, weight);
    }
    scores
}

/// Infers ranked short genre labels (e.g. `"Pop"`, `"Indie"`) from a slice of user tracks.
pub fn infer_taste_genres(tracks: &[Track]) -> Vec<String> {
    let mut scores = [0usize; 9];
    for (idx, tr) in tracks.iter().take(120).enumerate() {
        let weight = if idx < 25 { 3 } else { 1 };
        let hay = format!(
            "{} {} {}",
            tr.title.to_lowercase(),
            tr.artist.to_lowercase(),
            tr.album.to_lowercase()
        );
        for (gi, (_, _, kws)) in GENRE_RULES.iter().enumerate() {
            if kws.iter().any(|k| contains_whole_token(&hay, k)) {
                scores[gi] += weight;
            }
        }
        match_exact_artist_credit(&tr.artist, &mut scores, weight * 2);
    }
    let mut ranked: Vec<(usize, usize)> = scores
        .into_iter()
        .enumerate()
        .filter(|(_, w)| *w > 0)
        .collect();
    ranked.sort_by_key(|(gi, w)| (Reverse(*w), *gi));
    ranked
        .into_iter()
        .map(|(gi, _)| GENRE_RULES[gi].1.to_string())
        .collect()
}

/// Infers matching short genre labels (e.g. `"Pop"`, `"Indie"`) for a candidate track/album item.
pub fn infer_item_genres(title: &str, artist_or_subtitle: &str) -> Vec<&'static str> {
    let mut scores = [0usize; 9];
    let hay = format!(
        "{} {}",
        title.to_lowercase(),
        artist_or_subtitle.to_lowercase()
    );
    for (gi, (_, _, kws)) in GENRE_RULES.iter().enumerate() {
        if kws.iter().any(|k| contains_whole_token(&hay, k)) {
            scores[gi] += 1;
        }
    }
    match_exact_artist_credit(artist_or_subtitle, &mut scores, 2);
    let mut ranked: Vec<(usize, usize)> = scores
        .into_iter()
        .enumerate()
        .filter(|(_, w)| *w > 0)
        .collect();
    ranked.sort_by_key(|(gi, w)| (Reverse(*w), *gi));
    ranked
        .into_iter()
        .map(|(gi, _)| GENRE_RULES[gi].1)
        .collect()
}

fn derive_genre_breakdown(scores: &[usize; 9], total_plays: usize) -> Vec<RecapGenreShare> {
    if total_plays == 0 {
        return Vec::new();
    }
    let mut non_zero: Vec<(String, usize)> = scores
        .iter()
        .enumerate()
        .filter(|(_, w)| **w > 0)
        .map(|(gi, w)| (GENRE_RULES[gi].1.to_string(), *w))
        .collect();
    non_zero.sort_by_key(|(name, w)| (Reverse(*w), name.clone()));

    if non_zero.is_empty() {
        return vec![
            RecapGenreShare {
                name: "Eclectic Mix".to_string(),
                share_pct: 42,
                weight: 42,
            },
            RecapGenreShare {
                name: "Indie".to_string(),
                share_pct: 24,
                weight: 24,
            },
            RecapGenreShare {
                name: "Pop".to_string(),
                share_pct: 18,
                weight: 18,
            },
            RecapGenreShare {
                name: "Chill".to_string(),
                share_pct: 16,
                weight: 16,
            },
        ];
    }

    let mut buckets: Vec<(String, usize)> = Vec::with_capacity(5);
    if non_zero.len() <= 5 {
        buckets.extend(non_zero);
    } else {
        buckets.extend(non_zero.iter().take(4).cloned());
        let others_weight: usize = non_zero.iter().skip(4).map(|(_, w)| *w).sum();
        if others_weight > 0 {
            buckets.push(("Others".to_string(), others_weight));
        }
    }

    let total_w: usize = buckets.iter().map(|(_, w)| *w).sum::<usize>().max(1);
    let mut out: Vec<RecapGenreShare> = buckets
        .into_iter()
        .map(|(name, weight)| {
            let pct = ((weight * 100) / total_w).max(1) as u32;
            RecapGenreShare {
                name,
                share_pct: pct,
                weight,
            }
        })
        .collect();
    let sum_pct: u32 = out.iter().map(|g| g.share_pct).sum();
    if let Some(first) = out.first_mut() {
        if sum_pct < 100 {
            first.share_pct += 100 - sum_pct;
        } else if sum_pct > 100 {
            let excess = sum_pct - 100;
            if first.share_pct > excess + 1 {
                first.share_pct -= excess;
            }
        }
    }
    out
}

fn derive_mood_scores(
    genre_scores: &[usize; 9],
    time_quadrant_pcts: [u32; 4],
    total_plays: usize,
    top_artist_share: u32,
) -> RecapMoodScores {
    if total_plays == 0 {
        return RecapMoodScores::default();
    }
    let total_genre_w: f32 = genre_scores.iter().sum::<usize>().max(1) as f32;
    let g_ratio = |idx: usize| -> f32 { genre_scores[idx] as f32 / total_genre_w };

    let pop_k = g_ratio(0) + g_ratio(6);
    let indie_indo = g_ratio(1) + g_ratio(3);
    let rnb = g_ratio(2);
    let hip_rock = g_ratio(4) + g_ratio(7);
    let edm = g_ratio(5);
    let jazz_lofi = g_ratio(8);

    let day_pct = (time_quadrant_pcts[0] + time_quadrant_pcts[1]) as f32 / 100.0;
    let eve_night_pct = (time_quadrant_pcts[2] + time_quadrant_pcts[3]) as f32 / 100.0;
    let loyalty_boost = (top_artist_share.min(60) as f32 / 60.0) * 14.0;

    let clamp_score = |v: f32| -> u32 { v.round().clamp(28.0, 96.0) as u32 };
    let happy = clamp_score(44.0 + pop_k * 38.0 + edm * 24.0 + day_pct * 22.0);
    let chill = clamp_score(
        42.0 + indie_indo * 32.0 + rnb * 34.0 + jazz_lofi * 30.0 + eve_night_pct * 20.0,
    );
    let sad =
        clamp_score(32.0 + indie_indo * 36.0 + rnb * 24.0 + loyalty_boost + eve_night_pct * 16.0);
    let energetic =
        clamp_score(40.0 + edm * 42.0 + hip_rock * 36.0 + pop_k * 20.0 + day_pct * 16.0);
    let calm = clamp_score(
        40.0 + jazz_lofi * 44.0 + indie_indo * 24.0 + rnb * 22.0 + eve_night_pct * 18.0,
    );

    let axes = [
        (happy, "Happy"),
        (chill, "Chill"),
        (sad, "Melancholic"),
        (energetic, "Energetic"),
        (calm, "Calm"),
    ];
    let top_mood = axes
        .iter()
        .max_by_key(|(v, _)| *v)
        .map_or("Chill", |(_, m)| *m);
    let (dominant_mood, summary) = match top_mood {
        "Happy" => (
            "Radiant & Uplifting".to_string(),
            "Bright hooks and feel-good choruses lead your emotional spectrum from morning to night."
                .to_string(),
        ),
        "Energetic" => (
            "Electric & High-Drive".to_string(),
            "Kinetic beats and fearless drops power your momentum and keep every session wide awake."
                .to_string(),
        ),
        "Melancholic" => (
            "Deeply Reflective".to_string(),
            "You gravitate toward honest storytelling, lush reverb, and songs that linger after midnight."
                .to_string(),
        ),
        "Calm" => (
            "Serene & Focused".to_string(),
            "Warm harmonies and steady grooves shape a calm sonic sanctuary for your daily focus."
                .to_string(),
        ),
        _ => (
            "Dreamy & Chill".to_string(),
            "Smooth textures, effortless grooves, and late-night atmosphere define your emotional balance."
                .to_string(),
        ),
    };

    RecapMoodScores {
        happy,
        chill,
        sad,
        energetic,
        calm,
        dominant_mood,
        summary,
    }
}

fn derive_vibe(
    mbti: &RecapMusicMbti,
    mood: &RecapMoodScores,
    time_quadrant_pcts: [u32; 4],
    total_plays: usize,
) -> RecapVibe {
    if total_plays == 0 {
        return RecapVibe::default();
    }
    let night_pct = time_quadrant_pcts[3];
    let (word, subtitle, description) = if mood.energetic >= 74
        || mbti.code == "ENTP"
        || mbti.code == "ESTP"
    {
        (
            "Electric",
            "Pure kinetic electricity.",
            "You chase high-voltage drops, bold transitions, and tracks that turn any room into a main stage.",
        )
    } else if mbti.top_genre == "R&B / Soul" || mbti.code == "ISFP" {
        (
            "Velvet",
            "Smooth grooves, zero rush.",
            "Silk vocals, deep basslines, and candlelit atmosphere set the tone for every hour you press play.",
        )
    } else if night_pct >= 34 {
        (
            "Nocturnal",
            "Built for after-hours listening.",
            "When the city quiets down, your headphones come alive with atmospheric hooks and midnight depth.",
        )
    } else if mbti.code == "INFP" || mbti.code == "INFJ" || mood.chill >= 72 {
        (
            "Ethereal",
            "A truly you kind of taste.",
            "You seek peace in music, find beauty in subtle details, and vibe with the dreamy side of sound.",
        )
    } else if mbti.top_genre == "Pop" || mbti.top_genre == "K-Pop / Asian Pop" || mood.happy >= 72 {
        (
            "Radiant",
            "Unapologetically vivid sound.",
            "Colorful choruses, standout hooks, and main-character confidence light up your daily soundtrack.",
        )
    } else if mbti.top_genre == "Rock / Metal / Punk" || mbti.code == "ISTP" || mbti.code == "ENTJ"
    {
        (
            "Kinetic",
            "Raw pulse, full conviction.",
            "You move with unapologetic energy — sharp riffs, restless rhythms, and zero skips in rotation.",
        )
    } else if mbti.top_genre == "Jazz / Lo-Fi / Classical" || mbti.code == "INTJ" {
        (
            "Lucid",
            "Intentional and razor sharp.",
            "Every layer in your queue feels curated with clarity, poise, and understated sophistication.",
        )
    } else {
        (
            "Magnetic",
            "Effortlessly genre-fluid.",
            "Your taste pulls bright hooks and moody gems into one unmistakable, cohesive universe.",
        )
    };

    RecapVibe {
        word: word.to_string(),
        subtitle: subtitle.to_string(),
        description: description.to_string(),
    }
}

fn mbti_motif_for_code(code: &str) -> &'static str {
    match code {
        "INFP" | "INFJ" => "dreamer_rings",
        "INTJ" => "strategist_prism",
        "INTP" => "signal_lattice",
        "ISTJ" | "ESTJ" => "vinyl_monolith",
        "ISFJ" => "warm_amber_halo",
        "ENFP" => "free_spirit_ribbon",
        "ISTP" => "sound_explorer_wave",
        "ISFP" => "velvet_halo",
        "ENTP" | "ENTJ" | "ESTP" => "voltage_burst",
        "ESFJ" | "ENFJ" | "ESFP" => "spotlight_star",
        _ => "lofi_orbit",
    }
}

struct MbtiContext<'a> {
    genre_scores: &'a [usize; 9],
    genre_breakdown: &'a [RecapGenreShare],
    top_tracks: &'a [RecapTrackStat],
    top_artists: &'a [RecapArtistStat],
    top_albums: &'a [RecapAlbumStat],
    mood_scores: &'a RecapMoodScores,
    total_plays: usize,
    unique_tracks: usize,
    unique_artists: usize,
    longest_streak_days: usize,
    top_artist_share: u32,
    time_quadrant_pcts: [u32; 4],
    hourly_minutes: &'a [u64; 24],
    day_of_week_minutes: &'a [u64; 7],
    library_liked_count: usize,
    playlist_count: usize,
}

fn normalized_shannon_entropy(values: &[f32]) -> f32 {
    let total: f32 = values.iter().copied().filter(|v| *v > 0.0).sum();
    if total <= 0.0 || values.len() <= 1 {
        return 0.0;
    }
    let mut h = 0.0f32;
    for &v in values {
        if v > 0.0 {
            let p = v / total;
            h -= p * p.ln();
        }
    }
    let max_h = (values.len() as f32).ln();
    if max_h > 0.0 {
        (h / max_h).clamp(0.0, 1.0)
    } else {
        0.0
    }
}

fn mbti_archetype_and_copy(
    code: &str,
    lead_artist: &str,
    top_genre: &str,
) -> (&'static str, String, Vec<String>) {
    let has_genre = top_genre != "Eclectic Mix";
    let g_phrase = if has_genre {
        format!("{top_genre} energy led by {lead_artist}")
    } else {
        format!("your cross-genre queue anchored by {lead_artist}")
    };
    match code {
        "INTJ" => (
            "The Architect",
            format!(
                "Intentional and album-first — {g_phrase} forms a deliberate soundscape built for clarity, craft, and zero filler."
            ),
            vec![
                "Album Architect".into(),
                "Detail Hunter".into(),
                "Locked-In Focus".into(),
            ],
        ),
        "INTP" => (
            "The Sonic Theorist",
            format!(
                "Endlessly curious — you dissect bridges, textures, and unexpected transitions across {g_phrase}."
            ),
            vec![
                "Pattern Seeker".into(),
                "Deep-Cut Diver".into(),
                "Genre Blender".into(),
            ],
        ),
        "ENTJ" => (
            "The Trailblazer",
            format!(
                "Unstoppable forward momentum — {g_phrase} fuels high-conviction queues that command every room."
            ),
            vec![
                "High Conviction".into(),
                "Momentum Builder".into(),
                "Heavy Hitters Only".into(),
            ],
        ),
        "ENTP" => (
            "The Sonic Maverick",
            format!(
                "Wildcard energy with sharp ears — {g_phrase} powers fearless pivots between eras, remixes, and bold hooks."
            ),
            vec![
                "Zero-Skip Spark".into(),
                "Remix Hunter".into(),
                "Genre Explorer".into(),
            ],
        ),
        "INFJ" => (
            "The Visionary",
            format!(
                "Reflective and fiercely loyal — {g_phrase} carries emotional continuity across full chapters and quiet nights."
            ),
            vec![
                "Lyric Reader".into(),
                "Sacred Favorites".into(),
                "Soulful Depth".into(),
            ],
        ),
        "INFP" => (
            "The Dreamer",
            format!(
                "You're a dreamy soul with {g_phrase}, finding comfort in expressive melodies, heartfelt lyrics, and midnight reverie."
            ),
            vec![
                "Midnight Dreamer".into(),
                "Poetic Queue".into(),
                "Heart-First Listener".into(),
            ],
        ),
        "ENFJ" => (
            "The Luminary",
            format!(
                "Warm, uplifting, and deeply connected — {g_phrase} turns personal playlists into shared anthems everyone remembers."
            ),
            vec![
                "Era Curator".into(),
                "Radiant Hooks".into(),
                "Storyteller".into(),
            ],
        ),
        "ENFP" => (
            "The Free Spirit",
            format!(
                "Pure spark and emotional range — {g_phrase} sparks bright discovery sprees and spontaneous repeat obsessions."
            ),
            vec![
                "Vibe Chaser".into(),
                "Discovery Magnet".into(),
                "Aux-Cord Ready".into(),
            ],
        ),
        "ISTJ" => (
            "The Archivist",
            format!(
                "Grounded and wonderfully consistent — {g_phrase} honors timeless albums, crisp production, and proven classics."
            ),
            vec![
                "Catalog Keeper".into(),
                "Steady Ritual".into(),
                "Timeless Taste".into(),
            ],
        ),
        "ISFJ" => (
            "The Comfort Keeper",
            format!(
                "Warm nostalgia meets devotion — {g_phrase} protects comfort albums and trusted songs that always feel like home."
            ),
            vec![
                "Comfort Rotation".into(),
                "Loyal Heart".into(),
                "Memory Weaver".into(),
            ],
        ),
        "ESTJ" => (
            "The Maestro",
            format!(
                "Sharp, structured, and driving — {g_phrase} keeps crisp playlists humming on a disciplined daily rhythm."
            ),
            vec![
                "Queue Commander".into(),
                "Rhythm Precision".into(),
                "Prime-Time Energy".into(),
            ],
        ),
        "ESFJ" => (
            "The Main Character",
            format!(
                "Vibrant warmth and replay loyalty — {g_phrase} turns everyday moments into iconic sing-along choruses."
            ),
            vec![
                "Chorus Slinger".into(),
                "Golden Hooks".into(),
                "Social Soundtrack".into(),
            ],
        ),
        "ISTP" => (
            "The Sound Explorer",
            format!(
                "Cool-headed and texture-obsessed — {g_phrase} follows basslines, drum pockets, and tactile live grit."
            ),
            vec![
                "Pocket & Groove".into(),
                "Production Ear".into(),
                "No-Noise Queue".into(),
            ],
        ),
        "ISFP" => (
            "The Velvet Soul",
            format!(
                "Sensory, atmospheric, and intuitive — {g_phrase} drapes late hours in lush vocals and effortless groove."
            ),
            vec![
                "Velvet Mood".into(),
                "Aesthetic Flow".into(),
                "Midnight Listener".into(),
            ],
        ),
        "ESTP" => (
            "The Dynamo",
            format!(
                "Kinetic from bar one — {g_phrase} rides peak-energy drops, fast tempos, and spontaneous live-wire mixes."
            ),
            vec![
                "High Voltage".into(),
                "Pulse Driver".into(),
                "Instant Hype".into(),
            ],
        ),
        _ => (
            "The Showstopper",
            format!(
                "Magnetic and expressive — {g_phrase} brings radiant energy, bold hooks, and celebratory replays everywhere."
            ),
            vec![
                "Spotlight Energy".into(),
                "100% Hype".into(),
                "Feel-Good Queue".into(),
            ],
        ),
    }
}

fn derive_music_mbti(ctx: &MbtiContext<'_>) -> RecapMusicMbti {
    if ctx.total_plays == 0 || ctx.top_tracks.is_empty() {
        return RecapMusicMbti::default();
    }

    let (best_idx, best_score) = ctx
        .genre_scores
        .iter()
        .enumerate()
        .max_by_key(|(_, sc)| **sc)
        .map_or((0, 0), |(i, sc)| (i, *sc));
    let top_genre = if best_score > 0 {
        GENRE_RULES[best_idx].0
    } else {
        "Eclectic Mix"
    };

    let style_tags: Vec<String> = {
        let mut tags: Vec<String> = ctx
            .genre_breakdown
            .iter()
            .filter(|g| g.name != "Others")
            .take(4)
            .map(|g| g.name.clone())
            .collect();
        if tags.is_empty() {
            tags = vec![
                "Indie".to_string(),
                "Pop".to_string(),
                "Acoustic".to_string(),
                "Alternative".to_string(),
            ];
        }
        tags
    };

    let genre_total = ctx.genre_scores.iter().sum::<usize>();
    let has_genres = genre_total > 0;
    let g_sum = genre_total.max(1) as f32;
    let g_share = |idx: usize| -> f32 { ctx.genre_scores[idx] as f32 / g_sum };
    let g_pop = g_share(0);
    let g_indie = g_share(1);
    let g_rnb = g_share(2);
    let g_indo = g_share(3);
    let g_hip = g_share(4);
    let g_edm = g_share(5);
    let g_kpop = g_share(6);
    let g_rock = g_share(7);
    let g_lofi = g_share(8);

    let total_plays_f = ctx.total_plays.max(1) as f32;
    let track_variety = (ctx.unique_tracks as f32 / total_plays_f).clamp(0.0, 1.0);
    let artist_variety = (ctx.unique_artists as f32 / total_plays_f).clamp(0.0, 1.0);
    let top5_plays: usize = ctx.top_tracks.iter().take(5).map(|t| t.play_count).sum();
    let replay_focus = (top5_plays as f32 / total_plays_f).clamp(0.0, 1.0);

    let has_time_dist = ctx.time_quadrant_pcts != [25, 25, 25, 25];
    let night_share = (ctx.time_quadrant_pcts[3] as f32 / 100.0).clamp(0.0, 1.0);
    let day_social_share =
        ((ctx.time_quadrant_pcts[1] + ctx.time_quadrant_pcts[2]) as f32 / 100.0).clamp(0.0, 1.0);
    let dow_sum: u64 = ctx.day_of_week_minutes.iter().sum();
    let weekend_share = if dow_sum > 0 {
        (ctx.day_of_week_minutes[4..=6].iter().sum::<u64>() as f32 / dow_sum as f32).clamp(0.0, 1.0)
    } else {
        0.43
    };

    let g_floats: [f32; 9] = ctx.genre_scores.map(|v| v as f32);
    let genre_entropy = normalized_shannon_entropy(&g_floats);
    let hour_sum: u64 = ctx.hourly_minutes.iter().sum();
    let hour_entropy = if hour_sum > 0 {
        let hf: [f32; 24] = ctx.hourly_minutes.map(|v| v as f32);
        normalized_shannon_entropy(&hf)
    } else {
        0.68
    };

    let full_album_count = ctx
        .top_albums
        .iter()
        .filter(|a| a.unique_tracks >= 4)
        .count();
    let full_album_depth = (full_album_count as f32 / 8.0).clamp(0.0, 1.0);
    let liked_ratio =
        (ctx.library_liked_count as f32 / ctx.unique_tracks.max(1) as f32).clamp(0.0, 1.0);
    let streak_norm = (ctx.longest_streak_days as f32 / 21.0).clamp(0.0, 1.0);
    let playlist_norm = (ctx.playlist_count as f32 / 15.0).clamp(0.0, 1.0);

    let m = ctx.mood_scores;
    let happy_n = m.happy as f32;
    let sad_n = m.sad as f32;
    let energetic_n = m.energetic as f32;
    let calm_n = m.calm as f32;
    let mood_balance = 1.0 - ((sad_n.max(happy_n) - sad_n.min(happy_n)) / 60.0).clamp(0.0, 1.0);

    // Axis 1: E (+) vs I (-)
    let mood_ei = ((energetic_n + happy_n) - (sad_n + calm_n)) / 65.0;
    let genre_ei = if has_genres {
        let e_g = g_pop + g_hip + g_edm + g_kpop + g_rock * 0.5;
        let i_g = g_indie + g_rnb + g_indo + g_lofi + g_rock * 0.5;
        (e_g - i_g) * 0.55
    } else {
        0.0
    };
    let time_ei = if has_time_dist {
        (day_social_share - 0.50) * 0.55 - (night_share - 0.25) * 0.70
    } else {
        0.0
    };
    let weekend_ei = (weekend_share - 0.43) * 0.30;
    let e_i = mood_ei * 0.45 + genre_ei + time_ei + weekend_ei;

    // Axis 2: N (+) vs S (-)
    let top_artist_frac = (ctx.top_artist_share as f32 / 100.0).clamp(0.0, 1.0);
    let variety_ns = (track_variety - 0.56) * 0.70
        + (artist_variety - 0.35) * 0.55
        + (genre_entropy - 0.52) * 0.45;
    let loyalty_s = (replay_focus - 0.24) * 0.85 + (top_artist_frac - 0.20) * 0.75;
    let genre_ns = if has_genres {
        let n_g = g_indie + g_edm + g_lofi + g_rock;
        let s_g = g_pop + g_rnb + g_kpop + g_indo + g_hip;
        (n_g - s_g) * 0.25
    } else {
        0.0
    };
    let n_s = variety_ns - loyalty_s + genre_ns;

    // Axis 3: F (+) vs T (-)
    let mood_ft = ((sad_n - 52.0) * 0.50 + (happy_n - 58.0) * 0.45
        - (energetic_n - 58.0) * 0.25
        - (calm_n - 58.0) * 0.30)
        / 40.0;
    let liked_ft = (liked_ratio - 0.48) * 0.40;
    let genre_ft = if has_genres {
        let f_g = g_indie + g_rnb + g_indo + g_pop * 0.65 + g_kpop * 0.65;
        let t_g = g_hip + g_edm + g_rock + g_lofi + g_pop * 0.35 + g_kpop * 0.35;
        (f_g - t_g) * 0.65
    } else {
        0.0
    };
    let balance_t = (mood_balance - 0.58) * 0.25;
    let f_t = mood_ft * 0.45 + liked_ft + genre_ft - balance_t;

    // Axis 4: J (+) vs P (-)
    let j_pos = (streak_norm - 0.45) * 0.45
        + (0.68 - hour_entropy) * 0.55
        + (full_album_depth - 0.42) * 0.40
        + (playlist_norm - 0.45) * 0.28
        + (replay_focus - 0.26) * 0.45;
    let p_neg = (track_variety - 0.56) * 0.55
        + (artist_variety - 0.35) * 0.45
        + (genre_entropy - 0.55) * 0.25;
    let j_p = j_pos - p_neg;

    let c0 = if e_i >= 0.0 { 'E' } else { 'I' };
    let c1 = if n_s >= 0.0 { 'N' } else { 'S' };
    let c2 = if f_t >= 0.0 { 'F' } else { 'T' };
    let c3 = if j_p >= 0.0 { 'J' } else { 'P' };
    let code: String = [c0, c1, c2, c3].into_iter().collect();

    let lead_artist = ctx
        .top_artists
        .first()
        .map(|a| a.name.as_str())
        .filter(|n| !is_placeholder_artist(n))
        .unwrap_or("your #1 artist");
    let (archetype, roast_line, traits) = mbti_archetype_and_copy(&code, lead_artist, top_genre);

    let night_pct = ctx.time_quadrant_pcts[3];
    let discovery_pct = (track_variety * 100.0).round() as u32;
    let replay_pct = (replay_focus * 100.0).round() as u32;
    let letter_breakdown = [
        (
            c0.to_string(),
            if c0 == 'E' {
                format!(
                    "{}% afternoon/evening lift & kinetic {} energy keep the room moving.",
                    ctx.time_quadrant_pcts[1] + ctx.time_quadrant_pcts[2],
                    m.energetic
                )
            } else {
                format!(
                    "{night_pct}% after-dark sessions & mellow depth power your solo headspace."
                )
            },
        ),
        (
            c1.to_string(),
            if c1 == 'N' {
                format!(
                    "{discovery_pct}% unique-track discovery across {} artists keeps things expansive.",
                    ctx.unique_artists
                )
            } else {
                format!(
                    "{replay_pct}% core replay focus & {}% lead artist loyalty ground your taste.",
                    ctx.top_artist_share
                )
            },
        ),
        (
            c2.to_string(),
            if c2 == 'F' {
                format!(
                    "Led by emotional resonance ({top_genre}) and {} liked tracks saved by heart.",
                    ctx.library_liked_count
                )
            } else {
                format!(
                    "Driven by production craft & balanced sound architecture across {top_genre}."
                )
            },
        ),
        (
            c3.to_string(),
            if c3 == 'J' {
                format!(
                    "{}-day streak & {full_album_count} deep multi-track albums lock in your ritual.",
                    ctx.longest_streak_days
                )
            } else {
                "Spontaneous listening flow across varied hours & fresh queue switches.".to_string()
            },
        ),
    ];

    RecapMusicMbti {
        code: code.clone(),
        archetype: archetype.to_string(),
        top_genre: top_genre.to_string(),
        roast_line,
        traits,
        letter_breakdown,
        style_tags,
        visual_motif: mbti_motif_for_code(&code).to_string(),
    }
}

/// Computes a full Year / Month / All-Time Record Labs Recap summary from `snapshot`.
pub fn compute_recap(
    snapshot: &WindowsLibrarySnapshot,
    period: RecapPeriod,
    source_filter: RecapSourceFilter,
    tz_offset_secs: i64,
) -> RecapSummary {
    let mut track_lookup: HashMap<String, Track> = HashMap::new();
    for tr in snapshot
        .liked
        .iter()
        .chain(snapshot.history.iter())
        .chain(snapshot.pinned.iter())
        .chain(snapshot.listened_tracks.iter().map(|lt| &lt.track))
        .chain(snapshot.playlists.iter().flat_map(|p| p.tracks.iter()))
    {
        if rl_jvm::is_blank(&tr.id) {
            continue;
        }
        match track_lookup.get_mut(&tr.id) {
            Some(cur) => {
                if is_placeholder_artist(&cur.artist) && !is_placeholder_artist(&tr.artist) {
                    *cur = tr.clone();
                } else {
                    if cur.artwork_url.is_none() && tr.artwork_url.is_some() {
                        cur.artwork_url = tr.artwork_url.clone();
                    }
                    if is_placeholder_album(&cur.album) && !is_placeholder_album(&tr.album) {
                        cur.album = tr.album.clone();
                    }
                    if cur.duration_ms <= 0 && tr.duration_ms > 0 {
                        cur.duration_ms = tr.duration_ms;
                    }
                }
            }
            None => {
                track_lookup.insert(tr.id.clone(), tr.clone());
            }
        }
    }

    let mut artwork_album_map: HashMap<(String, String), String> = HashMap::new();
    let mut title_artist_album_map: HashMap<(String, String), String> = HashMap::new();
    for tr in track_lookup.values() {
        let alb_clean = rl_jvm::trim(&tr.album);
        if is_placeholder_album(alb_clean) {
            continue;
        }
        let aname_low = primary_artist_name(&tr.artist).to_lowercase();
        if let Some(ref url) = tr.artwork_url
            && !rl_jvm::is_blank(url)
        {
            artwork_album_map
                .entry((url.clone(), aname_low.clone()))
                .or_insert_with(|| alb_clean.to_string());
        }
        let title_low = rl_jvm::trim(&tr.title).to_lowercase();
        if !title_low.is_empty() {
            title_artist_album_map
                .entry((title_low, aname_low))
                .or_insert_with(|| alb_clean.to_string());
        }
    }

    let source_matches = |src: &str| match source_filter {
        RecapSourceFilter::Combined => true,
        RecapSourceFilter::RecordLabsOnly => src == "record_labs",
        RecapSourceFilter::YouTubeMusicOnly => src == "ytm_history" || src == "takeout",
    };

    let mut years_set: BTreeSet<i32> = BTreeSet::new();
    let mut months_set: BTreeSet<(i32, u32)> = BTreeSet::new();
    let mut rl_count = 0usize;
    let mut ytm_count = 0usize;

    let mut filtered_events = Vec::new();
    for ev in &snapshot.listen_events {
        if ev.at_ms <= 0 || rl_jvm::is_blank(&ev.track_id) {
            continue;
        }
        let (y, m, _, _, _, _) = unix_ms_to_ymd_hms(ev.at_ms, tz_offset_secs);
        years_set.insert(y);
        months_set.insert((y, m));

        if !source_matches(&ev.source) {
            continue;
        }
        let in_period = match period {
            RecapPeriod::AllTime => true,
            RecapPeriod::Year(ty) => y == ty,
            RecapPeriod::Month { year, month } => y == year && m == month,
        };
        if !in_period {
            continue;
        }
        if ev.source == "record_labs" {
            rl_count += 1;
        } else {
            ytm_count += 1;
        }
        filtered_events.push(ev);
    }

    let available_years: Vec<i32> = years_set.into_iter().rev().collect();
    let available_months: Vec<(i32, u32)> = months_set.into_iter().rev().collect();

    // Legacy KMP fallback for All-Time if only aggregated `listened_tracks` exist without timestamped events.
    if filtered_events.is_empty()
        && period == RecapPeriod::AllTime
        && source_filter != RecapSourceFilter::YouTubeMusicOnly
        && !snapshot.listened_tracks.is_empty()
    {
        return compute_alltime_fallback(
            snapshot,
            source_filter,
            available_years,
            available_months,
        );
    }

    let mut total_play_time_ms: i64 = 0;
    let mut has_estimated_ytm = false;
    let mut hourly_ms = [0i64; 24];
    let mut dow_ms = [0i64; 7];
    let mut quadrant_ms = [0i64; 4];
    let mut day_indices: BTreeSet<i64> = BTreeSet::new();

    struct DayAgg {
        label: String,
        play_time_ms: i64,
        play_count: usize,
    }
    struct EraAgg {
        chapter_label: String,
        play_time_ms: i64,
        play_count: usize,
        hourly_ms: [i64; 24],
        track_ms: HashMap<String, i64>,
        artist_ms: HashMap<String, (String, i64)>,
    }

    let mut day_map: HashMap<i64, DayAgg> = HashMap::new();
    let mut day_track_map: HashMap<(i64, String), (i64, usize, String)> = HashMap::new();
    let mut quarter_map: HashMap<(i32, usize), EraAgg> = HashMap::new();

    struct TrackAgg {
        track: Track,
        play_time_ms: i64,
        play_count: usize,
    }
    struct ArtistAgg {
        name: String,
        artwork_url: Option<String>,
        play_time_ms: i64,
        play_count: usize,
    }
    struct AlbumAgg {
        title: String,
        artist: String,
        artwork_url: Option<String>,
        play_time_ms: i64,
        play_count: usize,
        track_ids: HashSet<String>,
    }
    struct MonthAgg {
        play_time_ms: i64,
        play_count: usize,
        track_totals: HashMap<String, i64>,
    }

    let mut track_map: HashMap<String, TrackAgg> = HashMap::new();
    let mut artist_map: HashMap<String, ArtistAgg> = HashMap::new();
    let mut album_map: HashMap<String, AlbumAgg> = HashMap::new();
    let mut month_map: HashMap<(i32, u32), MonthAgg> = HashMap::new();

    let mut timed_events: Vec<&WindowsListenEvent> = Vec::with_capacity(filtered_events.len());

    for ev in &filtered_events {
        let dur = ev.play_time_ms.max(0);
        total_play_time_ms += dur;
        if ev.estimated {
            has_estimated_ytm = true;
        }
        let (y, m, d_of_m, hour, _, _) = unix_ms_to_ymd_hms(ev.at_ms, tz_offset_secs);
        let local_day = (ev.at_ms.div_euclid(1_000) + tz_offset_secs).div_euclid(86_400);
        let dow_idx = (local_day + 3).rem_euclid(7) as usize;
        dow_ms[dow_idx.min(6)] += dur;

        if !ev.estimated {
            let h_idx = (hour as usize).min(23);
            hourly_ms[h_idx] += dur;
            let q_idx = match hour {
                5..=11 => 0,
                12..=16 => 1,
                17..=20 => 2,
                _ => 3,
            };
            quadrant_ms[q_idx] += dur;
        }
        day_indices.insert(local_day);

        let day_label = format!("{} {d_of_m}", month_short_name(m));
        let d_agg = day_map.entry(local_day).or_insert_with(|| DayAgg {
            label: day_label.clone(),
            play_time_ms: 0,
            play_count: 0,
        });
        d_agg.play_time_ms += dur;
        d_agg.play_count += 1;

        let dt_entry = day_track_map
            .entry((local_day, ev.track_id.clone()))
            .or_insert_with(|| (0, 0, day_label.clone()));
        dt_entry.0 += dur;
        dt_entry.1 += 1;

        let quarter_idx = ((m.saturating_sub(1)) / 3).min(3) as usize;
        let q_label = match quarter_idx {
            0 => "Q1 • Jan–Mar",
            1 => "Q2 • Apr–Jun",
            2 => "Q3 • Jul–Sep",
            _ => "Q4 • Oct–Dec",
        };
        let q_entry = quarter_map
            .entry((y, quarter_idx))
            .or_insert_with(|| EraAgg {
                chapter_label: if matches!(period, RecapPeriod::AllTime) {
                    format!("{q_label} '{:02}", y.rem_euclid(100))
                } else {
                    q_label.to_string()
                },
                play_time_ms: 0,
                play_count: 0,
                hourly_ms: [0; 24],
                track_ms: HashMap::new(),
                artist_ms: HashMap::new(),
            });

        let tr = track_lookup
            .get(&ev.track_id)
            .cloned()
            .unwrap_or_else(|| Track {
                id: ev.track_id.clone(),
                title: "Unknown Track".to_string(),
                artist: UNKNOWN_ARTIST.to_string(),
                ..Track::default()
            });

        let tagg = track_map.entry(tr.id.clone()).or_insert_with(|| TrackAgg {
            track: tr.clone(),
            play_time_ms: 0,
            play_count: 0,
        });
        tagg.play_time_ms += dur;
        tagg.play_count += 1;

        let artist_name = primary_artist_name(&tr.artist);
        let artist_key = artist_name.to_lowercase();
        let aagg = artist_map
            .entry(artist_key.clone())
            .or_insert_with(|| ArtistAgg {
                name: artist_name.clone(),
                artwork_url: tr.artwork_url.clone(),
                play_time_ms: 0,
                play_count: 0,
            });
        aagg.play_time_ms += dur;
        aagg.play_count += 1;
        if aagg.artwork_url.is_none() && tr.artwork_url.is_some() {
            aagg.artwork_url = tr.artwork_url.clone();
        }

        q_entry.play_time_ms += dur;
        q_entry.play_count += 1;
        q_entry.hourly_ms[(hour as usize).min(23)] += dur;
        *q_entry.track_ms.entry(tr.id.clone()).or_insert(0) += dur;
        let qa = q_entry
            .artist_ms
            .entry(artist_key)
            .or_insert_with(|| (artist_name.clone(), 0));
        qa.1 += dur;
        timed_events.push(ev);

        let alb_clean = rl_jvm::trim(&tr.album);
        let artist_low = artist_name.to_lowercase();
        let resolved_album = if !is_placeholder_album(alb_clean) {
            Some(alb_clean.to_string())
        } else {
            tr.artwork_url
                .as_ref()
                .and_then(|u| {
                    artwork_album_map
                        .get(&(u.clone(), artist_low.clone()))
                        .cloned()
                })
                .or_else(|| {
                    title_artist_album_map
                        .get(&(rl_jvm::trim(&tr.title).to_lowercase(), artist_low.clone()))
                        .cloned()
                })
        };
        if let Some(alb_title) = resolved_album {
            let alb_key = format!("{}|{}", alb_title.to_lowercase(), artist_low);
            let alagg = album_map.entry(alb_key).or_insert_with(|| AlbumAgg {
                title: alb_title,
                artist: artist_name.clone(),
                artwork_url: tr.artwork_url.clone(),
                play_time_ms: 0,
                play_count: 0,
                track_ids: HashSet::new(),
            });
            alagg.play_time_ms += dur;
            alagg.play_count += 1;
            alagg.track_ids.insert(tr.id.clone());
            if alagg.artwork_url.is_none() && tr.artwork_url.is_some() {
                alagg.artwork_url = tr.artwork_url.clone();
            }
        }

        let magg = month_map.entry((y, m)).or_insert_with(|| MonthAgg {
            play_time_ms: 0,
            play_count: 0,
            track_totals: HashMap::new(),
        });
        magg.play_time_ms += dur;
        magg.play_count += 1;
        *magg.track_totals.entry(tr.id.clone()).or_insert(0) += dur;
    }

    let total_plays = filtered_events.len();
    let unique_tracks = track_map.len();
    let unique_artists = artist_map.len();
    let longest_streak_days = compute_longest_streak(&day_indices);

    let mut hourly_minutes = [0u64; 24];
    let mut peak_hour: u32 = 20;
    let mut peak_val: i64 = -1;
    for (idx, &ms) in hourly_ms.iter().enumerate() {
        hourly_minutes[idx] = (ms.max(0) / 60_000) as u64;
        if ms > peak_val {
            peak_val = ms;
            peak_hour = idx as u32;
        }
    }
    if peak_val <= 0 {
        peak_hour = 19;
    }

    let mut top_tracks: Vec<RecapTrackStat> = track_map
        .into_values()
        .map(|a| RecapTrackStat {
            track: a.track,
            play_time_ms: a.play_time_ms,
            play_count: a.play_count,
        })
        .collect();
    top_tracks.sort_by_key(|t| (Reverse(t.play_time_ms), Reverse(t.play_count)));
    top_tracks.truncate(50);

    let denom_ms = total_play_time_ms.max(1);
    let mut top_artists: Vec<RecapArtistStat> = artist_map
        .into_values()
        .map(|a| {
            let pct = ((a.play_time_ms * 100) / denom_ms).clamp(0, 100) as u32;
            RecapArtistStat {
                name: a.name,
                artwork_url: a.artwork_url,
                play_time_ms: a.play_time_ms,
                play_count: a.play_count,
                share_pct: pct,
            }
        })
        .collect();
    top_artists.sort_by_key(|a| (Reverse(a.play_time_ms), Reverse(a.play_count)));
    top_artists.truncate(20);

    let mut top_albums: Vec<RecapAlbumStat> = album_map
        .into_values()
        .map(|a| RecapAlbumStat {
            title: a.title,
            artist: a.artist,
            artwork_url: a.artwork_url,
            play_time_ms: a.play_time_ms,
            play_count: a.play_count,
            unique_tracks: a.track_ids.len().max(1),
        })
        .collect();
    top_albums.sort_by_key(|a| {
        (
            Reverse(album_rotation_score(
                a.play_time_ms,
                a.play_count,
                a.unique_tracks,
            )),
            Reverse(a.unique_tracks),
            Reverse(a.play_count),
            Reverse(a.play_time_ms),
        )
    });
    supplement_top_albums_from_rotation(&mut top_albums, &top_tracks);
    top_albums.truncate(20);

    let mut monthly_buckets: Vec<RecapMonthBucket> = Vec::new();
    match period {
        RecapPeriod::Year(ty) => {
            for m in 1..=12_u32 {
                let bucket = month_map.get(&(ty, m));
                let top_id = bucket.and_then(|b| {
                    b.track_totals
                        .iter()
                        .max_by_key(|(_, ms)| **ms)
                        .map(|(id, _)| id.clone())
                });
                monthly_buckets.push(RecapMonthBucket {
                    year: ty,
                    month: m,
                    label: month_short_name(m).to_string(),
                    play_time_ms: bucket.map_or(0, |b| b.play_time_ms),
                    play_count: bucket.map_or(0, |b| b.play_count),
                    top_track: top_id.and_then(|id| track_lookup.get(&id).cloned()),
                });
            }
        }
        RecapPeriod::Month { year, month } => {
            let bucket = month_map.get(&(year, month));
            let top_id = bucket.and_then(|b| {
                b.track_totals
                    .iter()
                    .max_by_key(|(_, ms)| **ms)
                    .map(|(id, _)| id.clone())
            });
            monthly_buckets.push(RecapMonthBucket {
                year,
                month,
                label: format!("{} {year}", month_short_name(month)),
                play_time_ms: bucket.map_or(0, |b| b.play_time_ms),
                play_count: bucket.map_or(0, |b| b.play_count),
                top_track: top_id.and_then(|id| track_lookup.get(&id).cloned()),
            });
        }
        RecapPeriod::AllTime => {
            let mut keys: Vec<(i32, u32)> = month_map.keys().copied().collect();
            keys.sort();
            if keys.len() > 12 {
                keys = keys.split_off(keys.len() - 12);
            }
            for (y, m) in keys {
                if let Some(b) = month_map.get(&(y, m)) {
                    let top_id = b
                        .track_totals
                        .iter()
                        .max_by_key(|(_, ms)| **ms)
                        .map(|(id, _)| id.clone());
                    monthly_buckets.push(RecapMonthBucket {
                        year: y,
                        month: m,
                        label: format!("{} {}", month_short_name(m), y % 100),
                        play_time_ms: b.play_time_ms,
                        play_count: b.play_count,
                        top_track: top_id.and_then(|id| track_lookup.get(&id).cloned()),
                    });
                }
            }
        }
    }

    let q_total: i64 = quadrant_ms.iter().sum();
    let time_quadrant_pcts = if q_total > 0 {
        let mut pcts = [0u32; 4];
        for i in 0..4 {
            pcts[i] = ((quadrant_ms[i] * 100) / q_total).clamp(0, 100) as u32;
        }
        pcts
    } else {
        [25, 25, 25, 25]
    };

    let top_artist_name = top_artists
        .first()
        .map_or(UNKNOWN_ARTIST, |a| a.name.as_str());
    let top_artist_share = top_artists.first().map_or(0, |a| a.share_pct);
    let persona = derive_persona(
        total_plays,
        unique_tracks,
        unique_artists,
        peak_hour,
        top_artist_name,
        top_artist_share,
        time_quadrant_pcts,
    );
    let genre_scores = score_genres(&top_tracks, &top_artists, &top_albums);
    let genre_breakdown = derive_genre_breakdown(&genre_scores, total_plays);
    let mood_scores = derive_mood_scores(
        &genre_scores,
        time_quadrant_pcts,
        total_plays,
        top_artist_share,
    );
    let (library_liked_count, library_saved_count) = library_collection_counts(snapshot);
    let mut day_of_week_minutes = [0u64; 7];
    let mut peak_weekday_index = 4usize;
    let mut peak_dow_ms = -1i64;
    for (idx, &ms) in dow_ms.iter().enumerate() {
        day_of_week_minutes[idx] = (ms.max(0) / 60_000) as u64;
        if ms > peak_dow_ms {
            peak_dow_ms = ms;
            peak_weekday_index = idx;
        }
    }
    let music_mbti = derive_music_mbti(&MbtiContext {
        genre_scores: &genre_scores,
        genre_breakdown: &genre_breakdown,
        top_tracks: &top_tracks,
        top_artists: &top_artists,
        top_albums: &top_albums,
        mood_scores: &mood_scores,
        total_plays,
        unique_tracks,
        unique_artists,
        longest_streak_days,
        top_artist_share,
        time_quadrant_pcts,
        hourly_minutes: &hourly_minutes,
        day_of_week_minutes: &day_of_week_minutes,
        library_liked_count,
        playlist_count: snapshot.playlists.len(),
    });
    let vibe = derive_vibe(&music_mbti, &mood_scores, time_quadrant_pcts, total_plays);

    let active_days_count = day_indices.len();
    let (biggest_day_label, biggest_day_ms, biggest_day_plays) = day_map
        .into_values()
        .max_by_key(|d| (d.play_time_ms, d.play_count))
        .map_or((String::new(), 0, 0), |d| {
            (d.label, d.play_time_ms, d.play_count)
        });

    let (binge_track, binge_day_label) = day_track_map
        .into_iter()
        .max_by_key(|(_, (ms, cnt, _))| (*cnt, *ms))
        .map(|((_, tid), (ms, cnt, d_lbl))| {
            let tr = track_lookup.get(&tid).cloned().unwrap_or_else(|| Track {
                id: tid,
                title: "Unknown Track".to_string(),
                artist: UNKNOWN_ARTIST.to_string(),
                ..Track::default()
            });
            (
                Some(RecapTrackStat {
                    track: tr,
                    play_time_ms: ms,
                    play_count: cnt,
                }),
                d_lbl,
            )
        })
        .unwrap_or_else(|| (top_tracks.first().cloned(), String::new()));
    if peak_dow_ms <= 0 {
        peak_weekday_index = 4;
    }

    let build_era_entry = |agg: EraAgg, era_idx: usize| -> RecapEra {
        let top_art = agg
            .artist_ms
            .into_values()
            .max_by_key(|(_, ms)| *ms)
            .map_or_else(|| UNKNOWN_ARTIST.to_string(), |(name, _)| name);
        let top_tr = agg
            .track_ms
            .into_iter()
            .max_by_key(|(_, ms)| *ms)
            .and_then(|(id, _)| track_lookup.get(&id).cloned());
        let era_peak_h = agg
            .hourly_ms
            .iter()
            .enumerate()
            .max_by_key(|(_, ms)| **ms)
            .map_or(19, |(h, _)| h as u32);
        let era_title = match era_peak_h {
            0..=4 | 22..=23 => "Late-Night Velvet Era",
            5..=10 => "Golden Morning Era",
            11..=16 => "Daydream Flow Era",
            _ if era_idx % 2 == 1 => "Full-Volume Repeat Era",
            _ => "Sunset Drive Era",
        }
        .to_string();
        RecapEra {
            chapter_label: agg.chapter_label,
            era_title,
            top_artist: top_art,
            top_track_title: top_tr
                .as_ref()
                .map_or_else(String::new, |t| t.title.clone()),
            artwork_url: top_tr.and_then(|t| t.artwork_url),
            play_time_ms: agg.play_time_ms,
            play_count: agg.play_count,
        }
    };

    let mut q_entries: Vec<((i32, usize), EraAgg)> = quarter_map.into_iter().collect();
    q_entries.sort_by_key(|((y, q), _)| (*y, *q));
    let mut eras: Vec<RecapEra> = if q_entries.len() >= 2 {
        q_entries
            .into_iter()
            .rev()
            .take(4)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .enumerate()
            .map(|(i, (_, agg))| build_era_entry(agg, i))
            .collect()
    } else if timed_events.len() >= 6 {
        timed_events.sort_by_key(|e| e.at_ms);
        let chunk_sz = (timed_events.len() / 3).max(2);
        let chapter_names = ["Opening Act", "Peak Chapter", "Latest Wave"];
        timed_events
            .chunks(chunk_sz)
            .take(3)
            .enumerate()
            .map(|(i, chunk)| {
                let mut agg = EraAgg {
                    chapter_label: chapter_names
                        .get(i)
                        .copied()
                        .unwrap_or("Chapter")
                        .to_string(),
                    play_time_ms: 0,
                    play_count: 0,
                    hourly_ms: [0; 24],
                    track_ms: HashMap::new(),
                    artist_ms: HashMap::new(),
                };
                for ev in chunk {
                    let dur = ev.play_time_ms.max(0);
                    let (_, _, _, hour, _, _) = unix_ms_to_ymd_hms(ev.at_ms, tz_offset_secs);
                    agg.play_time_ms += dur;
                    agg.play_count += 1;
                    agg.hourly_ms[(hour as usize).min(23)] += dur;
                    *agg.track_ms.entry(ev.track_id.clone()).or_insert(0) += dur;
                    let aname = track_lookup
                        .get(&ev.track_id)
                        .map(|t| primary_artist_name(&t.artist))
                        .unwrap_or_else(|| UNKNOWN_ARTIST.to_string());
                    let qa = agg
                        .artist_ms
                        .entry(aname.to_lowercase())
                        .or_insert_with(|| (aname, 0));
                    qa.1 += dur;
                }
                build_era_entry(agg, i)
            })
            .collect()
    } else {
        q_entries
            .into_iter()
            .enumerate()
            .map(|(i, (_, agg))| build_era_entry(agg, i))
            .collect()
    };
    eras.truncate(4);

    RecapSummary {
        period,
        source_filter,
        total_play_time_ms,
        total_plays,
        unique_tracks,
        unique_artists,
        longest_streak_days,
        peak_hour,
        peak_window_label: peak_window_description(peak_hour).to_string(),
        hourly_minutes,
        monthly_buckets,
        top_tracks,
        top_artists,
        top_albums,
        persona,
        music_mbti,
        genre_breakdown,
        mood_scores,
        vibe,
        library_liked_count,
        library_saved_count,
        available_years,
        available_months,
        has_estimated_ytm,
        record_labs_events: rl_count,
        ytm_events: ytm_count,
        active_days_count,
        biggest_day_label,
        biggest_day_ms,
        biggest_day_plays,
        binge_track,
        binge_day_label,
        day_of_week_minutes,
        peak_weekday_index,
        time_quadrant_pcts,
        eras,
    }
}

fn library_collection_counts(snapshot: &WindowsLibrarySnapshot) -> (usize, usize) {
    let mut saved_ids: HashSet<&str> = HashSet::new();
    for tr in snapshot
        .liked
        .iter()
        .chain(snapshot.pinned.iter())
        .chain(snapshot.playlists.iter().flat_map(|pl| pl.tracks.iter()))
    {
        if !rl_jvm::is_blank(&tr.id) {
            saved_ids.insert(tr.id.as_str());
        }
    }
    (snapshot.liked.len(), saved_ids.len())
}

fn compute_alltime_fallback(
    snapshot: &WindowsLibrarySnapshot,
    source_filter: RecapSourceFilter,
    available_years: Vec<i32>,
    available_months: Vec<(i32, u32)>,
) -> RecapSummary {
    struct FallbackAlbumAgg {
        title: String,
        artist: String,
        artwork_url: Option<String>,
        play_time_ms: i64,
        play_count: usize,
        track_ids: HashSet<String>,
    }

    let mut total_ms: i64 = 0;
    let mut total_plays = 0usize;
    let mut track_stats = Vec::new();
    let mut artist_map: HashMap<String, (String, Option<String>, i64, usize)> = HashMap::new();
    let mut album_map: HashMap<String, FallbackAlbumAgg> = HashMap::new();

    for lt in &snapshot.listened_tracks {
        if lt.total_play_time_ms <= 0 || rl_jvm::is_blank(&lt.track.id) {
            continue;
        }
        let est_plays =
            ((lt.total_play_time_ms / lt.track.duration_ms.max(MIN_LISTEN_MS)).max(1)) as usize;
        total_ms += lt.total_play_time_ms;
        total_plays += est_plays;
        track_stats.push(RecapTrackStat {
            track: lt.track.clone(),
            play_time_ms: lt.total_play_time_ms,
            play_count: est_plays,
        });
        let aname = primary_artist_name(&lt.track.artist);
        let entry = artist_map
            .entry(aname.to_lowercase())
            .or_insert_with(|| (aname.clone(), lt.track.artwork_url.clone(), 0, 0));
        entry.2 += lt.total_play_time_ms;
        entry.3 += est_plays;

        let alb = rl_jvm::trim(&lt.track.album);
        if !is_placeholder_album(alb) {
            let aentry = album_map
                .entry(format!("{}|{}", alb.to_lowercase(), aname.to_lowercase()))
                .or_insert_with(|| FallbackAlbumAgg {
                    title: alb.to_string(),
                    artist: aname,
                    artwork_url: lt.track.artwork_url.clone(),
                    play_time_ms: 0,
                    play_count: 0,
                    track_ids: HashSet::new(),
                });
            aentry.play_time_ms += lt.total_play_time_ms;
            aentry.play_count += est_plays;
            aentry.track_ids.insert(lt.track.id.clone());
        }
    }

    track_stats.sort_by_key(|t| Reverse(t.play_time_ms));
    let unique_tracks = track_stats.len();
    track_stats.truncate(50);

    let denom = total_ms.max(1);
    let mut top_artists: Vec<RecapArtistStat> = artist_map
        .into_values()
        .map(|(name, artwork_url, ms, count)| RecapArtistStat {
            name,
            artwork_url,
            play_time_ms: ms,
            play_count: count,
            share_pct: ((ms * 100) / denom).clamp(0, 100) as u32,
        })
        .collect();
    let unique_artists = top_artists.len();
    top_artists.sort_by_key(|a| Reverse(a.play_time_ms));
    top_artists.truncate(20);

    let mut top_albums: Vec<RecapAlbumStat> = album_map
        .into_values()
        .map(|a| RecapAlbumStat {
            title: a.title,
            artist: a.artist,
            artwork_url: a.artwork_url,
            play_time_ms: a.play_time_ms,
            play_count: a.play_count,
            unique_tracks: a.track_ids.len().max(1),
        })
        .collect();
    top_albums.sort_by_key(|a| {
        (
            Reverse(album_rotation_score(
                a.play_time_ms,
                a.play_count,
                a.unique_tracks,
            )),
            Reverse(a.unique_tracks),
            Reverse(a.play_count),
            Reverse(a.play_time_ms),
        )
    });
    supplement_top_albums_from_rotation(&mut top_albums, &track_stats);
    top_albums.truncate(20);

    let top_artist_name = top_artists
        .first()
        .map_or(UNKNOWN_ARTIST, |a| a.name.as_str());
    let top_share = top_artists.first().map_or(0, |a| a.share_pct);
    let binge_track = track_stats.first().cloned();
    let streak = usize::from(total_plays > 0);
    let genre_scores = score_genres(&track_stats, &top_artists, &top_albums);
    let genre_breakdown = derive_genre_breakdown(&genre_scores, total_plays);
    let mood_scores = derive_mood_scores(&genre_scores, [25, 25, 25, 25], total_plays, top_share);
    let (library_liked_count, library_saved_count) = library_collection_counts(snapshot);
    let zero_hours = [0u64; 24];
    let zero_days = [0u64; 7];
    let music_mbti = derive_music_mbti(&MbtiContext {
        genre_scores: &genre_scores,
        genre_breakdown: &genre_breakdown,
        top_tracks: &track_stats,
        top_artists: &top_artists,
        top_albums: &top_albums,
        mood_scores: &mood_scores,
        total_plays,
        unique_tracks,
        unique_artists,
        longest_streak_days: streak,
        top_artist_share: top_share,
        time_quadrant_pcts: [25, 25, 25, 25],
        hourly_minutes: &zero_hours,
        day_of_week_minutes: &zero_days,
        library_liked_count,
        playlist_count: snapshot.playlists.len(),
    });
    let vibe = derive_vibe(&music_mbti, &mood_scores, [25, 25, 25, 25], total_plays);
    let persona = derive_persona(
        total_plays,
        unique_tracks,
        unique_artists,
        19,
        top_artist_name,
        top_share,
        [25, 25, 25, 25],
    );
    RecapSummary {
        period: RecapPeriod::AllTime,
        source_filter,
        total_play_time_ms: total_ms,
        total_plays,
        unique_tracks,
        unique_artists,
        longest_streak_days: streak,
        peak_hour: 19,
        peak_window_label: peak_window_description(19).to_string(),
        hourly_minutes: [0; 24],
        monthly_buckets: Vec::new(),
        top_tracks: track_stats,
        top_artists,
        top_albums,
        persona,
        music_mbti,
        genre_breakdown,
        mood_scores,
        vibe,
        library_liked_count,
        library_saved_count,
        available_years,
        available_months,
        has_estimated_ytm: false,
        record_labs_events: total_plays,
        ytm_events: 0,
        active_days_count: usize::from(total_plays > 0),
        biggest_day_label: String::new(),
        biggest_day_ms: 0,
        biggest_day_plays: 0,
        binge_track,
        binge_day_label: String::new(),
        day_of_week_minutes: [0; 7],
        peak_weekday_index: 4,
        time_quadrant_pcts: [25, 25, 25, 25],
        eras: Vec::new(),
    }
}

/// Parses Google Takeout `watch-history.json`, extracting YouTube Music listens `(Track, at_ms, play_time_ms)`.
pub fn parse_google_takeout_watch_history(
    raw_json: &str,
) -> Result<Vec<(Track, i64, i64)>, String> {
    let val: Value =
        serde_json::from_str(raw_json).map_err(|e| format!("Invalid Google Takeout JSON: {e}"))?;
    let Some(arr) = val.as_array() else {
        return Err("Expected a JSON array from Google Takeout watch-history.json".to_string());
    };
    let mut out = Vec::new();
    let mut seen_exact: HashSet<(String, i64)> = HashSet::new();

    for item in arr {
        let header = item.get("header").and_then(|v| v.as_str()).unwrap_or("");
        let title_url = item.get("titleUrl").and_then(|v| v.as_str()).unwrap_or("");
        let sub_name = item
            .get("subtitles")
            .and_then(|v| v.as_array())
            .and_then(|a| a.first())
            .and_then(|o| o.get("name"))
            .and_then(|v| v.as_str())
            .unwrap_or("");

        let is_ytm = header.eq_ignore_ascii_case("YouTube Music")
            || title_url.contains("music.youtube.com/")
            || sub_name.ends_with(" - Topic");
        if !is_ytm {
            continue;
        }
        let Some(video_id) = extract_video_id_from_url(title_url) else {
            continue;
        };
        let Some(time_str) = item.get("time").and_then(|v| v.as_str()) else {
            continue;
        };
        let Some(at_ms) = parse_iso8601_utc_ms(time_str) else {
            continue;
        };
        if !seen_exact.insert((video_id.clone(), at_ms)) {
            continue;
        }
        let raw_title = item.get("title").and_then(|v| v.as_str()).unwrap_or("");
        let title = raw_title
            .strip_prefix("Watched ")
            .or_else(|| raw_title.strip_prefix("Menonton "))
            .unwrap_or(raw_title)
            .trim()
            .to_string();
        if rl_jvm::is_blank(&title) {
            continue;
        }
        let artist_raw = sub_name.strip_suffix(" - Topic").unwrap_or(sub_name).trim();
        let artist = if rl_jvm::is_blank(artist_raw) {
            UNKNOWN_ARTIST.to_string()
        } else {
            artist_raw.to_string()
        };
        let artwork_url = Some(format!("https://i.ytimg.com/vi/{video_id}/hqdefault.jpg"));
        let track = Track {
            id: video_id,
            title,
            artist,
            artwork_url,
            ..Track::default()
        };
        out.push((track, at_ms, 180_000));
    }
    Ok(out)
}

fn extract_video_id_from_url(url: &str) -> Option<String> {
    let (_, query) = url.split_once('?')?;
    for pair in query.split('&') {
        if let Some((k, v)) = pair.split_once('=')
            && k == "v"
        {
            let clean = v.trim();
            if !clean.is_empty() && clean.len() <= 32 {
                return Some(clean.to_string());
            }
        }
    }
    None
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecapSyncTrack {
    pub id: String,
    pub title: String,
    pub artist: String,
    #[serde(default)]
    pub album: String,
    #[serde(default)]
    pub artwork_url: Option<String>,
    #[serde(default)]
    pub duration_ms: i64,
}

impl From<&Track> for RecapSyncTrack {
    fn from(t: &Track) -> Self {
        Self {
            id: t.id.clone(),
            title: t.title.clone(),
            artist: t.artist.clone(),
            album: t.album.clone(),
            artwork_url: t.artwork_url.clone(),
            duration_ms: t.duration_ms,
        }
    }
}

impl RecapSyncTrack {
    pub fn into_track(self) -> Track {
        Track {
            id: self.id,
            title: self.title,
            artist: self.artist,
            album: self.album,
            artwork_url: self.artwork_url,
            duration_ms: self.duration_ms,
            ..Track::default()
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecapSyncPacket {
    #[serde(default = "default_recap_sync_version")]
    pub v: u32,
    #[serde(default)]
    pub request_reply: bool,
    #[serde(default)]
    pub tracks: Vec<RecapSyncTrack>,
    #[serde(default)]
    pub events: Vec<WindowsListenEvent>,
}

fn default_recap_sync_version() -> u32 {
    1
}

/// Splits local `listen_events` (newest-first up to the 5-year store cap) into compact JSON chunks
/// matching KMP's `RecapSyncPacket` schema so every chunk fits well below Connect's 80 KB frame limit.
pub fn build_recap_sync_chunks(
    snapshot: &WindowsLibrarySnapshot,
    max_events_per_chunk: usize,
    request_reply_on_last: bool,
) -> Vec<String> {
    let chunk_cap = max_events_per_chunk.clamp(1, 200);
    if snapshot.listen_events.is_empty() {
        if !request_reply_on_last {
            return Vec::new();
        }
        let pkt = RecapSyncPacket {
            v: 1,
            request_reply: true,
            tracks: Vec::new(),
            events: Vec::new(),
        };
        return serde_json::to_string(&pkt).into_iter().collect();
    }

    let mut track_lookup: HashMap<&str, &Track> = HashMap::new();
    for tr in snapshot
        .liked
        .iter()
        .chain(snapshot.history.iter())
        .chain(snapshot.pinned.iter())
        .chain(snapshot.listened_tracks.iter().map(|lt| &lt.track))
        .chain(snapshot.playlists.iter().flat_map(|pl| pl.tracks.iter()))
    {
        if !rl_jvm::is_blank(&tr.id) {
            track_lookup
                .entry(tr.id.as_str())
                .and_modify(|existing| {
                    if is_placeholder_artist(&existing.artist) && !is_placeholder_artist(&tr.artist)
                    {
                        *existing = tr;
                    }
                })
                .or_insert(tr);
        }
    }

    let mut events = snapshot.listen_events.clone();
    events.sort_by_key(|ev| Reverse(ev.at_ms));
    let total_chunks = events.len().div_ceil(chunk_cap);
    let mut out = Vec::with_capacity(total_chunks);

    for (idx, chunk) in events.chunks(chunk_cap).enumerate() {
        let mut seen_ids = HashSet::new();
        let mut tracks = Vec::new();
        for ev in chunk {
            if seen_ids.insert(ev.track_id.as_str())
                && let Some(&tr) = track_lookup.get(ev.track_id.as_str())
            {
                tracks.push(RecapSyncTrack::from(tr));
            }
        }
        let pkt = RecapSyncPacket {
            v: 1,
            request_reply: request_reply_on_last && idx + 1 == total_chunks,
            tracks,
            events: chunk.to_vec(),
        };
        if let Ok(json) = serde_json::to_string(&pkt) {
            out.push(json);
        }
    }
    out
}

/// Encodes one newly recorded listen event for immediate broadcast to online Connect peers.
pub fn build_single_event_recap_sync(track: &Track, event: &WindowsListenEvent) -> Option<String> {
    if rl_jvm::is_blank(&track.id) || rl_jvm::is_blank(&event.track_id) {
        return None;
    }
    let pkt = RecapSyncPacket {
        v: 1,
        request_reply: false,
        tracks: vec![RecapSyncTrack::from(track)],
        events: vec![event.clone()],
    };
    serde_json::to_string(&pkt).ok()
}

/// Decodes a `RecapSyncPacket` received over Connect.
pub fn parse_recap_sync_packet(raw: &str) -> Result<RecapSyncPacket, String> {
    serde_json::from_str::<RecapSyncPacket>(raw)
        .map_err(|e| format!("Invalid recap sync packet: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::library::WindowsListenEvent;

    fn mk_track(id: &str, title: &str, artist: &str, album: &str) -> Track {
        Track {
            id: id.into(),
            title: title.into(),
            artist: artist.into(),
            album: album.into(),
            duration_ms: 200_000,
            ..Track::default()
        }
    }

    #[test]
    fn compute_recap_ranks_tracks_artists_streak_persona_and_source_filters() {
        let day1 = ymd_to_unix_ms(2026, 3, 10) + 23 * 3_600 * 1_000;
        let day2 = ymd_to_unix_ms(2026, 3, 11) + 23 * 3_600 * 1_000;
        let day3 = ymd_to_unix_ms(2026, 3, 12) + 23 * 3_600 * 1_000;
        let other_year = ymd_to_unix_ms(2025, 11, 20) + 10 * 3_600 * 1_000;

        let t1 = mk_track("t1", "Run Away With Me", "Carly Rae Jepsen", "Emotion");
        let t2 = mk_track("t2", "Clarity", "Zedd", "Clarity");

        let snap = WindowsLibrarySnapshot {
            liked: vec![t1.clone(), t2.clone()],
            listen_events: vec![
                WindowsListenEvent {
                    track_id: "t1".into(),
                    at_ms: day1,
                    play_time_ms: 240_000,
                    source: "record_labs".into(),
                    estimated: false,
                },
                WindowsListenEvent {
                    track_id: "t1".into(),
                    at_ms: day2,
                    play_time_ms: 240_000,
                    source: "record_labs".into(),
                    estimated: false,
                },
                WindowsListenEvent {
                    track_id: "t2".into(),
                    at_ms: day3,
                    play_time_ms: 180_000,
                    source: "takeout".into(),
                    estimated: false,
                },
                WindowsListenEvent {
                    track_id: "t2".into(),
                    at_ms: other_year,
                    play_time_ms: 300_000,
                    source: "ytm_history".into(),
                    estimated: true,
                },
            ],
            ..Default::default()
        };

        let recap_2026 = compute_recap(
            &snap,
            RecapPeriod::Year(2026),
            RecapSourceFilter::Combined,
            0,
        );
        assert_eq!(recap_2026.total_plays, 3);
        assert_eq!(recap_2026.total_play_time_ms, 660_000);
        assert_eq!(recap_2026.longest_streak_days, 3);
        assert_eq!(recap_2026.peak_hour, 23);
        assert_eq!(recap_2026.persona.title, "Night Owl");
        assert!(recap_2026.persona.why_reason.contains("Night Owl"));
        assert_eq!(recap_2026.music_mbti.top_genre, "Pop");
        assert!(
            recap_2026.music_mbti.code.starts_with('I'),
            "100% hour-23 listening should classify as Introverted (got {})",
            recap_2026.music_mbti.code
        );
        assert_eq!(recap_2026.music_mbti.code.len(), 4);
        assert_eq!(recap_2026.top_tracks[0].track.id, "t1");
        assert_eq!(recap_2026.top_artists[0].name, "Carly Rae Jepsen");
        assert_eq!(recap_2026.top_albums[0].title, "Emotion");
        assert_eq!(recap_2026.top_albums.len(), 2);
        assert_eq!(recap_2026.monthly_buckets.len(), 12);
        assert_eq!(recap_2026.monthly_buckets[2].play_time_ms, 660_000);
        assert_eq!(recap_2026.active_days_count, 3);
        assert!(!recap_2026.biggest_day_label.is_empty());
        assert_eq!(recap_2026.biggest_day_ms, 240_000);
        assert_eq!(recap_2026.biggest_day_plays, 1);
        assert!(recap_2026.binge_track.is_some());
        assert_eq!(recap_2026.time_quadrant_pcts.iter().sum::<u32>(), 100);
        assert_eq!(recap_2026.day_of_week_minutes.len(), 7);

        let rl_only = compute_recap(
            &snap,
            RecapPeriod::Year(2026),
            RecapSourceFilter::RecordLabsOnly,
            0,
        );
        assert_eq!(rl_only.total_plays, 2);
        assert_eq!(rl_only.top_tracks.len(), 1);

        let ytm_only = compute_recap(
            &snap,
            RecapPeriod::AllTime,
            RecapSourceFilter::YouTubeMusicOnly,
            0,
        );
        assert_eq!(ytm_only.total_plays, 2);
        assert!(ytm_only.has_estimated_ytm);
    }

    #[test]
    fn parse_google_takeout_filters_youtube_music_only() {
        let json = r#"[
            {
                "header": "YouTube Music",
                "title": "Watched Punisher",
                "titleUrl": "https://music.youtube.com/watch?v=abc123XYZ",
                "subtitles": [{"name": "Phoebe Bridgers - Topic"}],
                "time": "2026-04-12T15:30:45.123Z"
            },
            {
                "header": "YouTube",
                "title": "Watched Tech Review",
                "titleUrl": "https://www.youtube.com/watch?v=notmusic1",
                "subtitles": [{"name": "Reviewer"}],
                "time": "2026-04-12T16:00:00Z"
            }
        ]"#;
        let parsed = parse_google_takeout_watch_history(json).expect("valid takeout");
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].0.id, "abc123XYZ");
        assert_eq!(parsed[0].0.title, "Punisher");
        assert_eq!(parsed[0].0.artist, "Phoebe Bridgers");
        assert_eq!(parsed[0].2, 180_000);
    }

    #[test]
    fn recap_sync_packet_chunking_roundtrips() {
        let t1 = mk_track("s1", "Track One", "Artist A", "Album A");
        let t2 = mk_track("s2", "Track Two", "Artist B", "Album B");
        let mut events = Vec::new();
        for i in 0..5 {
            events.push(WindowsListenEvent {
                track_id: if i % 2 == 0 { "s1".into() } else { "s2".into() },
                at_ms: ymd_to_unix_ms(2026, 6, 1 + i as u32),
                play_time_ms: 195_000,
                source: "record_labs".into(),
                estimated: false,
            });
        }
        let snap = WindowsLibrarySnapshot {
            liked: vec![t1.clone(), t2.clone()],
            listen_events: events,
            ..Default::default()
        };
        let chunks = build_recap_sync_chunks(&snap, 2, true);
        assert_eq!(chunks.len(), 3);
        let p0 = parse_recap_sync_packet(&chunks[0]).expect("chunk 0");
        let p2 = parse_recap_sync_packet(&chunks[2]).expect("chunk 2");
        assert_eq!(p0.events.len(), 2);
        assert!(!p0.request_reply);
        assert_eq!(p2.events.len(), 1);
        assert!(p2.request_reply);
        assert!(!p2.tracks.is_empty());

        let single = build_single_event_recap_sync(&t1, &snap.listen_events[0]).expect("single");
        let ps = parse_recap_sync_packet(&single).expect("single parse");
        assert_eq!(ps.events.len(), 1);
        assert_eq!(ps.tracks[0].clone().into_track().title, "Track One");
    }

    #[test]
    fn top_albums_prefers_multi_track_album_rotation_over_single_track_loop() {
        let base = ymd_to_unix_ms(2026, 5, 1) + 20 * 3_600 * 1_000;
        let looped_track = mk_track(
            "loop-1",
            "Blood",
            "The Middle East",
            "The Recordings of the Middle East",
        );
        let multi_tracks: Vec<Track> = (1..=5)
            .map(|i| {
                mk_track(
                    &format!("ls-{i}"),
                    &format!("Track {i}"),
                    "Lomba Sihir",
                    "Selamat Datang di Ujung Dunia",
                )
            })
            .collect();

        let mut liked = vec![looped_track.clone()];
        liked.extend(multi_tracks.clone());

        let mut events = Vec::new();
        // Loop 1 single track for 114 min (38 * 3 min)
        for i in 0..38 {
            events.push(WindowsListenEvent {
                track_id: "loop-1".into(),
                at_ms: base + i * 200_000,
                play_time_ms: 180_000,
                source: "record_labs".into(),
                estimated: false,
            });
        }
        // Listen to 5 distinct tracks on the real album for 60 min total (5 * 4 * 3 min)
        let mut step = 0i64;
        for tr in &multi_tracks {
            for _ in 0..4 {
                events.push(WindowsListenEvent {
                    track_id: tr.id.clone(),
                    at_ms: base + 90_000_000 + step * 200_000,
                    play_time_ms: 180_000,
                    source: "record_labs".into(),
                    estimated: false,
                });
                step += 1;
            }
        }

        let snap = WindowsLibrarySnapshot {
            liked,
            listen_events: events,
            ..Default::default()
        };
        let recap = compute_recap(
            &snap,
            RecapPeriod::Year(2026),
            RecapSourceFilter::Combined,
            0,
        );
        assert_eq!(recap.top_albums.len(), 2);
        assert_eq!(recap.top_albums[0].title, "Selamat Datang di Ujung Dunia");
        assert_eq!(recap.top_albums[0].unique_tracks, 5);
        assert_eq!(recap.top_albums[0].play_time_ms, 60 * 60_000);
        assert_eq!(
            recap.top_albums[1].title,
            "The Recordings of the Middle East"
        );
        assert_eq!(recap.top_albums[1].unique_tracks, 1);
        assert_eq!(recap.top_albums[1].play_time_ms, 114 * 60_000);
    }

    #[test]
    fn top_albums_single_song_loop_ranks_below_multi_track_albums() {
        let base = ymd_to_unix_ms(2026, 6, 1) + 18 * 3_600 * 1_000;
        let mut liked = Vec::new();
        let mut events = Vec::new();

        // 1-song single looped 54x @ 4.5m (~243 min) -> must NOT beat real multi-track albums
        liked.push(mk_track(
            "single-1",
            "Single Song",
            "Artist A",
            "Single Loop",
        ));
        for i in 0..54 {
            events.push(WindowsListenEvent {
                track_id: "single-1".into(),
                at_ms: base + i * 300_000,
                play_time_ms: 270_000,
                source: "record_labs".into(),
                estimated: false,
            });
        }

        // 5-track album, 34 plays total across all 5 tracks @ 3.2m
        let mut t_offset = 0i64;
        for i in 0..34 {
            let tid = format!("alb5-{}", i % 5);
            if i < 5 {
                liked.push(mk_track(&tid, &format!("T{i}"), "Artist B", "Real Album 5"));
            }
            events.push(WindowsListenEvent {
                track_id: tid,
                at_ms: base + 50_000_000 + t_offset * 220_000,
                play_time_ms: 192_000,
                source: "record_labs".into(),
                estimated: false,
            });
            t_offset += 1;
        }

        // 3-track album, 20 plays total across all 3 tracks @ 3.2m
        for i in 0..20 {
            let tid = format!("alb3-{}", i % 3);
            if i < 3 {
                liked.push(mk_track(&tid, &format!("M{i}"), "Artist C", "Real Album 3"));
            }
            events.push(WindowsListenEvent {
                track_id: tid,
                at_ms: base + 90_000_000 + t_offset * 220_000,
                play_time_ms: 192_000,
                source: "record_labs".into(),
                estimated: false,
            });
            t_offset += 1;
        }

        let snap = WindowsLibrarySnapshot {
            liked,
            listen_events: events,
            ..Default::default()
        };
        let recap = compute_recap(
            &snap,
            RecapPeriod::Year(2026),
            RecapSourceFilter::Combined,
            0,
        );
        let titles: Vec<&str> = recap.top_albums.iter().map(|a| a.title.as_str()).collect();
        assert_eq!(titles, vec!["Real Album 5", "Real Album 3", "Single Loop"]);
    }

    #[test]
    fn recap_story_metrics_include_genres_moods_vibe_and_mbti_metadata() {
        let base = ymd_to_unix_ms(2026, 7, 14) + 22 * 3_600 * 1_000;
        let t1 = mk_track(
            "g1",
            "Motion Sickness",
            "Phoebe Bridgers",
            "Stranger in the Alps",
        );
        let t2 = mk_track("g2", "Espresso", "Sabrina Carpenter", "Short n' Sweet");
        let t3 = mk_track("g3", "Clarity", "Zedd", "Clarity");
        let snap = WindowsLibrarySnapshot {
            liked: vec![t1.clone(), t2.clone()],
            pinned: vec![t3.clone()],
            listen_events: vec![
                WindowsListenEvent {
                    track_id: "g1".into(),
                    at_ms: base,
                    play_time_ms: 210_000,
                    source: "record_labs".into(),
                    estimated: false,
                },
                WindowsListenEvent {
                    track_id: "g1".into(),
                    at_ms: base + 300_000,
                    play_time_ms: 210_000,
                    source: "record_labs".into(),
                    estimated: false,
                },
                WindowsListenEvent {
                    track_id: "g2".into(),
                    at_ms: base + 600_000,
                    play_time_ms: 180_000,
                    source: "record_labs".into(),
                    estimated: false,
                },
                WindowsListenEvent {
                    track_id: "g3".into(),
                    at_ms: base + 900_000,
                    play_time_ms: 195_000,
                    source: "record_labs".into(),
                    estimated: false,
                },
            ],
            ..Default::default()
        };

        let recap = compute_recap(
            &snap,
            RecapPeriod::Year(2026),
            RecapSourceFilter::Combined,
            0,
        );
        assert!(!recap.genre_breakdown.is_empty());
        assert!(recap.genre_breakdown.len() <= 5);
        let pct_sum: u32 = recap.genre_breakdown.iter().map(|g| g.share_pct).sum();
        assert_eq!(pct_sum, 100);

        for score in [
            recap.mood_scores.happy,
            recap.mood_scores.chill,
            recap.mood_scores.sad,
            recap.mood_scores.energetic,
            recap.mood_scores.calm,
        ] {
            assert!(
                (28..=96).contains(&score),
                "mood score out of bounds: {score}"
            );
        }
        assert!(!recap.mood_scores.dominant_mood.is_empty());
        assert!(!recap.vibe.word.is_empty());
        assert!(!recap.vibe.word.contains(char::is_whitespace));
        assert!(!recap.music_mbti.style_tags.is_empty());
        assert!(!recap.music_mbti.visual_motif.is_empty());
        assert_eq!(recap.library_liked_count, 2);
        assert_eq!(recap.library_saved_count, 3);
    }

    #[test]
    fn genre_rules_reject_false_positive_substrings() {
        assert!(!contains_whole_token("stadium arcadium", "iu"));
        assert!(!contains_whole_token("guns n' roses", "rose"));
        assert!(!contains_whole_token("museum", "muse"));
        assert!(contains_whole_token("lo-fi beats", "lo-fi"));

        let tracks = vec![
            RecapTrackStat {
                track: mk_track(
                    "fp1",
                    "Stadium Arcadium",
                    "Red Hot Chili Peppers",
                    "Stadium Arcadium",
                ),
                play_time_ms: 240_000,
                play_count: 4,
            },
            RecapTrackStat {
                track: mk_track("fp2", "Stick Season", "Noah Kahan", "Stick Season"),
                play_time_ms: 220_000,
                play_count: 4,
            },
            RecapTrackStat {
                track: mk_track(
                    "fp3",
                    "Sweet Child O' Mine",
                    "Guns N' Roses",
                    "Appetite for Destruction",
                ),
                play_time_ms: 300_000,
                play_count: 5,
            },
        ];
        let scores = score_genres(&tracks, &[], &[]);
        // Should NOT trigger Indo Pop ("noah") or K-Pop ("iu", "rose")!
        assert_eq!(scores[3], 0, "Noah Kahan must not trigger Indo Pop");
        assert_eq!(scores[6], 0, "Stadium/Guns N' Roses must not trigger K-Pop");
        assert!(scores[7] > 0, "Guns N' Roses / RHCP must match Rock");
    }

    #[test]
    fn four_axis_mbti_reaches_contrasting_types_cleanly() {
        let mut t1 = mk_track("m1", "Fake Plastic Trees", "Radiohead", "The Bends");
        t1.artist = "Radiohead".into();
        let top_tracks_istj: Vec<RecapTrackStat> = (0..3)
            .map(|i| RecapTrackStat {
                track: mk_track(
                    &format!("r{i}"),
                    &format!("Track {i}"),
                    "Radiohead",
                    "OK Computer",
                ),
                play_time_ms: 600_000,
                play_count: 15,
            })
            .collect();
        let istj_mbti = derive_music_mbti(&MbtiContext {
            genre_scores: &[0, 0, 0, 0, 0, 0, 0, 90, 20],
            genre_breakdown: &[],
            top_tracks: &top_tracks_istj,
            top_artists: &[RecapArtistStat {
                name: "Radiohead".into(),
                play_time_ms: 1_800_000,
                play_count: 45,
                share_pct: 65,
                artwork_url: None,
            }],
            top_albums: &[RecapAlbumStat {
                title: "OK Computer".into(),
                artist: "Radiohead".into(),
                play_time_ms: 1_800_000,
                play_count: 45,
                unique_tracks: 5,
                artwork_url: None,
            }],
            mood_scores: &RecapMoodScores {
                happy: 44,
                chill: 70,
                sad: 58,
                energetic: 45,
                calm: 65,
                dominant_mood: "Chill".into(),
                summary: String::new(),
            },
            total_plays: 48,
            unique_tracks: 4,
            unique_artists: 2,
            longest_streak_days: 14,
            top_artist_share: 65,
            time_quadrant_pcts: [10, 25, 25, 40],
            hourly_minutes: &[
                0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 30, 50, 20,
            ],
            day_of_week_minutes: &[20, 20, 20, 20, 10, 5, 5],
            library_liked_count: 1,
            playlist_count: 5,
        });
        assert_eq!(istj_mbti.code, "ISTJ");

        let enfp_tracks: Vec<RecapTrackStat> = (0..10)
            .map(|i| RecapTrackStat {
                track: mk_track(
                    &format!("p{i}"),
                    &format!("Pop {i}"),
                    &format!("Artist {i}"),
                    &format!("Alb {i}"),
                ),
                play_time_ms: 180_000,
                play_count: 2,
            })
            .collect();
        let enfp_mbti = derive_music_mbti(&MbtiContext {
            genre_scores: &[70, 25, 0, 0, 0, 20, 0, 0, 0],
            genre_breakdown: &[],
            top_tracks: &enfp_tracks,
            top_artists: &[RecapArtistStat {
                name: "Sabrina Carpenter".into(),
                play_time_ms: 360_000,
                play_count: 2,
                share_pct: 12,
                artwork_url: None,
            }],
            top_albums: &[],
            mood_scores: &RecapMoodScores {
                happy: 82,
                chill: 52,
                sad: 38,
                energetic: 84,
                calm: 42,
                dominant_mood: "Energetic".into(),
                summary: String::new(),
            },
            total_plays: 20,
            unique_tracks: 16,
            unique_artists: 12,
            longest_streak_days: 2,
            top_artist_share: 12,
            time_quadrant_pcts: [10, 40, 40, 10],
            hourly_minutes: &[
                5, 5, 5, 5, 5, 5, 5, 5, 10, 10, 10, 10, 10, 10, 10, 10, 10, 10, 10, 10, 10, 10, 5,
                5,
            ],
            day_of_week_minutes: &[5, 5, 5, 10, 25, 25, 25],
            library_liked_count: 10,
            playlist_count: 1,
        });
        assert_eq!(enfp_mbti.code, "ENFP");
    }

    #[test]
    fn mbti_reflects_diverse_listening_profiles_without_infj_collapse() {
        let mk_top = |n: usize, plays: usize, album_prefix: &str| -> Vec<RecapTrackStat> {
            (0..n)
                .map(|i| RecapTrackStat {
                    track: mk_track(
                        &format!("{album_prefix}-{i}"),
                        &format!("Song {i}"),
                        &format!("Artist {i}"),
                        &format!("{album_prefix} Album {}", i % 4),
                    ),
                    play_time_ms: (plays as i64) * 200_000,
                    play_count: plays,
                })
                .collect()
        };
        let flat_hours: [u64; 24] = [12; 24];
        let structured_hours: [u64; 24] = [
            0, 0, 0, 0, 0, 0, 0, 0, 40, 60, 40, 0, 0, 0, 0, 0, 0, 30, 50, 40, 20, 0, 0, 0,
        ];
        let late_hours: [u64; 24] = [
            50, 40, 20, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 10, 30, 60, 70,
        ];
        let albums_many: Vec<RecapAlbumStat> = (0..9)
            .map(|i| RecapAlbumStat {
                title: format!("Deep Album {i}"),
                artist: format!("Artist {i}"),
                play_time_ms: 900_000,
                play_count: 15,
                unique_tracks: 5,
                artwork_url: None,
            })
            .collect();

        // 1. Late-night indie/R&B album devotee -> I + F
        let p_indie_album = derive_music_mbti(&MbtiContext {
            genre_scores: &[10, 80, 40, 15, 0, 0, 0, 0, 0],
            genre_breakdown: &[],
            top_tracks: &mk_top(5, 8, "ind"),
            top_artists: &[RecapArtistStat {
                name: "Beabadoobee".into(),
                play_time_ms: 1_200_000,
                play_count: 30,
                share_pct: 42,
                artwork_url: None,
            }],
            top_albums: &albums_many,
            mood_scores: &RecapMoodScores {
                happy: 46,
                chill: 68,
                sad: 72,
                energetic: 40,
                calm: 66,
                dominant_mood: "Melancholic".into(),
                summary: String::new(),
            },
            total_plays: 90,
            unique_tracks: 22,
            unique_artists: 10,
            longest_streak_days: 19,
            top_artist_share: 42,
            time_quadrant_pcts: [5, 15, 30, 50],
            hourly_minutes: &late_hours,
            day_of_week_minutes: &[20; 7],
            library_liked_count: 18,
            playlist_count: 14,
        });

        // 2. Casual eclectic midnight dreamy explorer -> INFP
        let p_dreamy_explorer = derive_music_mbti(&MbtiContext {
            genre_scores: &[15, 65, 25, 30, 0, 0, 0, 0, 0],
            genre_breakdown: &[],
            top_tracks: &mk_top(5, 2, "dr"),
            top_artists: &[RecapArtistStat {
                name: "Lany".into(),
                play_time_ms: 400_000,
                play_count: 3,
                share_pct: 8,
                artwork_url: None,
            }],
            top_albums: &[],
            mood_scores: &RecapMoodScores {
                happy: 52,
                chill: 70,
                sad: 74,
                energetic: 44,
                calm: 68,
                dominant_mood: "Melancholic".into(),
                summary: String::new(),
            },
            total_plays: 50,
            unique_tracks: 44,
            unique_artists: 32,
            longest_streak_days: 3,
            top_artist_share: 8,
            time_quadrant_pcts: [10, 20, 30, 40],
            hourly_minutes: &flat_hours,
            day_of_week_minutes: &[10, 10, 10, 10, 20, 20, 20],
            library_liked_count: 32,
            playlist_count: 3,
        });

        // 3. Structured daytime hip-hop/rock commute listener -> ESTJ
        let p_structured_hip_rock = derive_music_mbti(&MbtiContext {
            genre_scores: &[10, 0, 0, 0, 70, 30, 0, 60, 0],
            genre_breakdown: &[],
            top_tracks: &mk_top(5, 12, "rk"),
            top_artists: &[RecapArtistStat {
                name: "Kendrick Lamar".into(),
                play_time_ms: 2_000_000,
                play_count: 36,
                share_pct: 40,
                artwork_url: None,
            }],
            top_albums: &albums_many,
            mood_scores: &RecapMoodScores {
                happy: 66,
                chill: 50,
                sad: 38,
                energetic: 82,
                calm: 46,
                dominant_mood: "Energetic".into(),
                summary: String::new(),
            },
            total_plays: 100,
            unique_tracks: 28,
            unique_artists: 12,
            longest_streak_days: 20,
            top_artist_share: 40,
            time_quadrant_pcts: [20, 45, 30, 5],
            hourly_minutes: &structured_hours,
            day_of_week_minutes: &[25, 25, 25, 25, 15, 10, 10],
            library_liked_count: 6,
            playlist_count: 14,
        });

        // 4. Analytical late-night lo-fi / progressive rock explorer -> INTP
        let p_analytical = derive_music_mbti(&MbtiContext {
            genre_scores: &[0, 10, 0, 0, 15, 20, 0, 55, 65],
            genre_breakdown: &[],
            top_tracks: &mk_top(5, 2, "an"),
            top_artists: &[RecapArtistStat {
                name: "Nujabes".into(),
                play_time_ms: 400_000,
                play_count: 3,
                share_pct: 9,
                artwork_url: None,
            }],
            top_albums: &[],
            mood_scores: &RecapMoodScores {
                happy: 42,
                chill: 78,
                sad: 44,
                energetic: 54,
                calm: 82,
                dominant_mood: "Calm".into(),
                summary: String::new(),
            },
            total_plays: 60,
            unique_tracks: 48,
            unique_artists: 30,
            longest_streak_days: 4,
            top_artist_share: 9,
            time_quadrant_pcts: [10, 15, 25, 50],
            hourly_minutes: &flat_hours,
            day_of_week_minutes: &[15; 7],
            library_liked_count: 10,
            playlist_count: 2,
        });

        // 5. Upbeat Pop / K-Pop daytime repeater -> ESFJ
        let p_pop_fan = derive_music_mbti(&MbtiContext {
            genre_scores: &[85, 0, 10, 0, 0, 0, 65, 0, 0],
            genre_breakdown: &[],
            top_tracks: &mk_top(5, 14, "pop"),
            top_artists: &[RecapArtistStat {
                name: "NewJeans".into(),
                play_time_ms: 2_400_000,
                play_count: 45,
                share_pct: 48,
                artwork_url: None,
            }],
            top_albums: &albums_many[..6],
            mood_scores: &RecapMoodScores {
                happy: 88,
                chill: 50,
                sad: 32,
                energetic: 78,
                calm: 38,
                dominant_mood: "Happy".into(),
                summary: String::new(),
            },
            total_plays: 110,
            unique_tracks: 24,
            unique_artists: 9,
            longest_streak_days: 18,
            top_artist_share: 48,
            time_quadrant_pcts: [15, 45, 35, 5],
            hourly_minutes: &structured_hours,
            day_of_week_minutes: &[10, 10, 10, 15, 30, 35, 30],
            library_liked_count: 22,
            playlist_count: 12,
        });

        // 6. Genre-hopping EDM / Rock / Hip-Hop rave listener -> ENTP
        let p_rave_hopper = derive_music_mbti(&MbtiContext {
            genre_scores: &[10, 20, 0, 0, 45, 75, 0, 50, 0],
            genre_breakdown: &[],
            top_tracks: &mk_top(5, 2, "edm"),
            top_artists: &[RecapArtistStat {
                name: "Fred again..".into(),
                play_time_ms: 360_000,
                play_count: 2,
                share_pct: 6,
                artwork_url: None,
            }],
            top_albums: &[],
            mood_scores: &RecapMoodScores {
                happy: 68,
                chill: 48,
                sad: 34,
                energetic: 92,
                calm: 42,
                dominant_mood: "Energetic".into(),
                summary: String::new(),
            },
            total_plays: 75,
            unique_tracks: 62,
            unique_artists: 45,
            longest_streak_days: 2,
            top_artist_share: 6,
            time_quadrant_pcts: [10, 38, 42, 10],
            hourly_minutes: &flat_hours,
            day_of_week_minutes: &[5, 5, 5, 10, 30, 35, 35],
            library_liked_count: 8,
            playlist_count: 2,
        });

        // 7. Focused deep-catalog hip-hop/lo-fi repeat listener -> ISTJ
        let p_focused_repeat = derive_music_mbti(&MbtiContext {
            genre_scores: &[0, 0, 0, 0, 40, 0, 0, 35, 45],
            genre_breakdown: &[],
            top_tracks: &mk_top(5, 11, "lofi"),
            top_artists: &[RecapArtistStat {
                name: "J Dilla".into(),
                play_time_ms: 1_500_000,
                play_count: 35,
                share_pct: 44,
                artwork_url: None,
            }],
            top_albums: &albums_many[..6],
            mood_scores: &RecapMoodScores {
                happy: 44,
                chill: 76,
                sad: 50,
                energetic: 56,
                calm: 78,
                dominant_mood: "Calm".into(),
                summary: String::new(),
            },
            total_plays: 90,
            unique_tracks: 20,
            unique_artists: 8,
            longest_streak_days: 16,
            top_artist_share: 44,
            time_quadrant_pcts: [10, 20, 25, 45],
            hourly_minutes: &late_hours,
            day_of_week_minutes: &[25, 25, 25, 20, 10, 10, 10],
            library_liked_count: 4,
            playlist_count: 11,
        });

        // 8. Daytime EDM / Hip-Hop workout sprinter with open mix -> ESTP
        let p_workout = derive_music_mbti(&MbtiContext {
            genre_scores: &[25, 0, 0, 0, 55, 65, 10, 20, 0],
            genre_breakdown: &[],
            top_tracks: &mk_top(5, 4, "gym"),
            top_artists: &[RecapArtistStat {
                name: "Calvin Harris".into(),
                play_time_ms: 800_000,
                play_count: 12,
                share_pct: 28,
                artwork_url: None,
            }],
            top_albums: &[],
            mood_scores: &RecapMoodScores {
                happy: 74,
                chill: 44,
                sad: 30,
                energetic: 94,
                calm: 36,
                dominant_mood: "Energetic".into(),
                summary: String::new(),
            },
            total_plays: 70,
            unique_tracks: 28,
            unique_artists: 16,
            longest_streak_days: 3,
            top_artist_share: 28,
            time_quadrant_pcts: [25, 45, 25, 5],
            hourly_minutes: &flat_hours,
            day_of_week_minutes: &[10, 10, 10, 10, 25, 25, 25],
            library_liked_count: 6,
            playlist_count: 3,
        });

        let cohort = [
            &p_indie_album.code,
            &p_dreamy_explorer.code,
            &p_structured_hip_rock.code,
            &p_analytical.code,
            &p_pop_fan.code,
            &p_rave_hopper.code,
            &p_focused_repeat.code,
            &p_workout.code,
        ];
        let unique_codes: std::collections::HashSet<&str> =
            cohort.iter().map(|c| c.as_str()).collect();
        assert!(
            unique_codes.len() >= 6,
            "expected >= 6 distinct MBTI types across 8 distinct listeners, got {cohort:?}"
        );
        for (axis_idx, (a, b)) in [('E', 'I'), ('N', 'S'), ('F', 'T'), ('J', 'P')]
            .into_iter()
            .enumerate()
        {
            let has_a = cohort.iter().any(|c| c.chars().nth(axis_idx) == Some(a));
            let has_b = cohort.iter().any(|c| c.chars().nth(axis_idx) == Some(b));
            assert!(
                has_a && has_b,
                "axis {a}/{b} collapsed in cohort: {cohort:?}"
            );
        }
    }

    #[test]
    fn bidirectional_recap_sync_converges_desktop_and_android_histories() {
        let dir_a = std::env::temp_dir().join(format!(
            "rl_recap_sync_a_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        ));
        let dir_b = std::env::temp_dir().join(format!(
            "rl_recap_sync_b_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(1, |d| d.as_nanos())
        ));

        let mut desktop = crate::library::LibraryStore::load(&dir_a);
        let mut android = crate::library::LibraryStore::load(&dir_b);

        let tr1 = mk_track("trk_1", "Song One", "Artist Alpha", "Album One");
        let tr2 = mk_track("trk_2", "Song Two", "Artist Beta", "Album Two");
        let t0 = ymd_to_unix_ms(2026, 6, 1) + 12 * 3_600 * 1_000;

        // Desktop plays Song One back-to-back (3 minutes apart)
        assert!(desktop.record_listen(tr1.clone(), 180_000, t0, 30_000, false));
        assert!(desktop.record_listen(tr1.clone(), 180_000, t0 + 180_000, 30_000, false));
        // Android plays Song Two twice (3 minutes apart)
        assert!(android.record_listen(tr2.clone(), 200_000, t0 + 60_000, 30_000, false));
        assert!(android.record_listen(tr2.clone(), 200_000, t0 + 240_000, 30_000, false));

        // Desktop -> Android chunks
        let chunks_a_to_b = build_recap_sync_chunks(desktop.snapshot(), 50, true);
        for raw in &chunks_a_to_b {
            let pkt = parse_recap_sync_packet(raw).expect("valid packet a->b");
            let tracks: Vec<Track> = pkt
                .tracks
                .into_iter()
                .map(RecapSyncTrack::into_track)
                .collect();
            android.merge_recap_sync_events(&tracks, &pkt.events);
        }

        // Android -> Desktop chunks
        let chunks_b_to_a = build_recap_sync_chunks(android.snapshot(), 50, false);
        for raw in &chunks_b_to_a {
            let pkt = parse_recap_sync_packet(raw).expect("valid packet b->a");
            let tracks: Vec<Track> = pkt
                .tracks
                .into_iter()
                .map(RecapSyncTrack::into_track)
                .collect();
            desktop.merge_recap_sync_events(&tracks, &pkt.events);
        }

        let sum_a = compute_recap(
            desktop.snapshot(),
            RecapPeriod::AllTime,
            RecapSourceFilter::Combined,
            0,
        );
        let sum_b = compute_recap(
            android.snapshot(),
            RecapPeriod::AllTime,
            RecapSourceFilter::Combined,
            0,
        );

        assert_eq!(sum_a.total_plays, 4);
        assert_eq!(sum_b.total_plays, 4);
        assert_eq!(sum_a.total_play_time_ms, sum_b.total_play_time_ms);
        assert_eq!(sum_a.top_tracks.len(), sum_b.top_tracks.len());
        assert_eq!(sum_a.top_artists.len(), sum_b.top_artists.len());

        let _ = std::fs::remove_dir_all(&dir_a);
        let _ = std::fs::remove_dir_all(&dir_b);
    }
}
