//! Bundled UI fonts (`Segoe UI` / `Selawik`) + Lyrics `Inter Display` fonts,
//! official UI PNG/SVG assets, and KMP vector icon set.
//!
//! Ported from `AppFonts.kt`, `AppText.kt`, `LineIcons.kt`, `Heroicons.kt`, and `CustomPlayerIcons.kt`.

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

use iced::font::{Family, Stretch, Style, Weight};
use iced::widget::{image, row, svg};
use iced::{Alignment, Color, ContentFit, Font, Length};

pub const INTER_DISPLAY_FAMILY: &str = "Inter Display";
pub const STORY_SERIF_FAMILY: &str = "Cormorant Garamond";
pub const STORY_BODY_FAMILY: &str = "PT Sans";
pub const STORY_MONO_FAMILY: &str = "PT Mono";
#[cfg(target_os = "windows")]
pub const UI_FONT_FAMILY: &str = "Segoe UI";
#[cfg(any(target_os = "ios", target_os = "android"))]
pub const UI_FONT_FAMILY: &str = INTER_DISPLAY_FAMILY;
#[cfg(all(
    not(target_os = "windows"),
    not(target_os = "ios"),
    not(target_os = "android")
))]
pub const UI_FONT_FAMILY: &str = "Selawik";

pub const INTER_REGULAR_BYTES: &[u8] =
    include_bytes!("../../../assets/fonts/InterDisplay-Regular.ttf");
pub const INTER_MEDIUM_BYTES: &[u8] =
    include_bytes!("../../../assets/fonts/InterDisplay-Medium.ttf");
pub const INTER_SEMIBOLD_BYTES: &[u8] =
    include_bytes!("../../../assets/fonts/InterDisplay-SemiBold.ttf");
pub const INTER_BOLD_BYTES: &[u8] = include_bytes!("../../../assets/fonts/InterDisplay-Bold.ttf");

pub const CORMORANT_SEMIBOLD_BYTES: &[u8] =
    include_bytes!("../../../assets/fonts/CormorantGaramond-SemiBold.ttf");
pub const CORMORANT_BOLD_BYTES: &[u8] =
    include_bytes!("../../../assets/fonts/CormorantGaramond-Bold.ttf");
pub const CORMORANT_SEMIBOLD_ITALIC_BYTES: &[u8] =
    include_bytes!("../../../assets/fonts/CormorantGaramond-SemiBoldItalic.ttf");
pub const CORMORANT_BOLD_ITALIC_BYTES: &[u8] =
    include_bytes!("../../../assets/fonts/CormorantGaramond-BoldItalic.ttf");
pub const PT_SANS_REGULAR_BYTES: &[u8] = include_bytes!("../../../assets/fonts/PTSans-Regular.ttf");
pub const PT_SANS_BOLD_BYTES: &[u8] = include_bytes!("../../../assets/fonts/PTSans-Bold.ttf");
pub const PT_MONO_REGULAR_BYTES: &[u8] = include_bytes!("../../../assets/fonts/PTMono-Regular.ttf");

pub const SELAWIK_REGULAR_BYTES: &[u8] =
    include_bytes!("../../../assets/fonts/Selawik-Regular.ttf");
pub const SELAWIK_SEMILIGHT_BYTES: &[u8] =
    include_bytes!("../../../assets/fonts/Selawik-Semilight.ttf");
pub const SELAWIK_SEMIBOLD_BYTES: &[u8] =
    include_bytes!("../../../assets/fonts/Selawik-Semibold.ttf");
pub const SELAWIK_BOLD_BYTES: &[u8] = include_bytes!("../../../assets/fonts/Selawik-Bold.ttf");

pub const CONNECT_SVG_BYTES: &[u8] = include_bytes!("../../../assets/ui/record_labs_connect.svg");
pub const EXPLICIT_PNG_BYTES: &[u8] = include_bytes!("../../../assets/ui/explicit.png");
pub const LYRICS_PNG_BYTES: &[u8] = include_bytes!("../../../assets/ui/lyrics_icon.png");
pub const REPEAT_PNG_BYTES: &[u8] = include_bytes!("../../../assets/ui/repeat_icon.png");
pub const REPEAT_ONE_PNG_BYTES: &[u8] = include_bytes!("../../../assets/ui/repeat_one_icon.png");
pub const SHUFFLE_PNG_BYTES: &[u8] = include_bytes!("../../../assets/ui/shuffle_icon.png");
pub const SLEEP_TIMER_PNG_BYTES: &[u8] = include_bytes!("../../../assets/ui/sleep_timer_icon.png");
pub const BRAND_BADGE_PNG_BYTES: &[u8] = include_bytes!("../../../assets/ui/record_labs_badge.png");
pub const BRAND_WORDMARK_PNG_BYTES: &[u8] =
    include_bytes!("../../../assets/ui/record_labs_wordmark.png");
pub const BRAND_MARK_PNG_BYTES: &[u8] = include_bytes!("../../../assets/ui/record_labs_mark.png");
pub const BRAND_STORY_BADGE_PNG_BYTES: &[u8] =
    include_bytes!("../../../assets/ui/record_labs_story_badge.png");
pub const BRAND_WORDMARK_LIGHT_PNG_BYTES: &[u8] =
    include_bytes!("../../../assets/ui/record_labs_wordmark_light.png");

/// Returns the KMP global UI font (`Segoe UI` on Windows, bundled `Selawik` elsewhere).
pub const fn ui_font(weight: Weight) -> Font {
    Font {
        family: Family::Name(UI_FONT_FAMILY),
        weight,
        stretch: Stretch::Normal,
        style: Style::Normal,
    }
}

/// Returns the bundled `Inter Display` font with the requested weight (used by Lyrics).
pub const fn inter(weight: Weight) -> Font {
    Font {
        family: Family::Name(INTER_DISPLAY_FAMILY),
        weight,
        stretch: Stretch::Normal,
        style: Style::Normal,
    }
}

pub const FONT_REGULAR: Font = ui_font(Weight::Normal);
pub const FONT_MEDIUM: Font = ui_font(Weight::Medium);
pub const FONT_SEMIBOLD: Font = ui_font(Weight::Semibold);
pub const FONT_BOLD: Font = ui_font(Weight::Bold);
pub const LYRICS_DISPLAY_BOLD: Font = inter(Weight::Bold);

/// Recap Story editorial fonts matching the Stitch design system (`Cormorant Garamond` + `PT Sans` + `PT Mono`).
pub const STORY_SERIF_SEMIBOLD: Font = Font {
    family: Family::Name(STORY_SERIF_FAMILY),
    weight: Weight::Semibold,
    stretch: Stretch::Normal,
    style: Style::Normal,
};
pub const STORY_SERIF_BOLD: Font = Font {
    family: Family::Name(STORY_SERIF_FAMILY),
    weight: Weight::Bold,
    stretch: Stretch::Normal,
    style: Style::Normal,
};
pub const STORY_SERIF_ITALIC: Font = Font {
    family: Family::Name(STORY_SERIF_FAMILY),
    weight: Weight::Semibold,
    stretch: Stretch::Normal,
    style: Style::Italic,
};
pub const STORY_SERIF_BOLD_ITALIC: Font = Font {
    family: Family::Name(STORY_SERIF_FAMILY),
    weight: Weight::Bold,
    stretch: Stretch::Normal,
    style: Style::Italic,
};
pub const STORY_BODY_REGULAR: Font = Font {
    family: Family::Name(STORY_BODY_FAMILY),
    weight: Weight::Normal,
    stretch: Stretch::Normal,
    style: Style::Normal,
};
pub const STORY_BODY_BOLD: Font = Font {
    family: Family::Name(STORY_BODY_FAMILY),
    weight: Weight::Bold,
    stretch: Stretch::Normal,
    style: Style::Normal,
};
pub const STORY_MONO: Font = Font {
    family: Family::Name(STORY_MONO_FAMILY),
    weight: Weight::Normal,
    stretch: Stretch::Normal,
    style: Style::Normal,
};
pub const STORY_MONO_BOLD: Font = Font {
    family: Family::Name(STORY_MONO_FAMILY),
    weight: Weight::Bold,
    stretch: Stretch::Normal,
    style: Style::Normal,
};

/// Monochrome vector icon variants matching KMP (`LineIcons`, `Heroicons`, `CustomPlayerIcons`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Icon {
    Home,
    LibraryMusic,
    Favorite,
    FavoriteFilled,
    Download,
    DownloadDone,
    QueueMusic,
    QueueList,
    PlaylistAdd,
    ArrowBack,
    ArrowForward,
    ChevronRight,
    ChevronLeft,
    ExpandMore,
    Search,
    Refresh,
    Sync,
    Timer,
    MusicNote,
    Movie,
    Close,
    Fullscreen,
    FullscreenExit,
    OpenInNew,
    DragHandle,
    PictureInPicture,
    Group,
    Person,
    Connect,
    Car,
    Play,
    Pause,
    SkipPrevious,
    SkipNext,
    Shuffle,
    Repeat,
    RepeatOne,
    AllInclusive,
    MotionPhotosOn,
    MotionPhotosOff,
    ReorderGrip,
    VolumeDown,
    VolumeUp,
    VolumeOff,
    MoreVert,
    MoreHoriz,
    Add,
    Remove,
    Delete,
    Edit,
    Share,
    SwapHoriz,
    Translate,
    Lyrics,
    GraphicEq,
    Mic,
    Stop,
    Radio,
    Album,
    AudioFile,
    Folder,
    Lock,
    Public,
    PushPin,
    Check,
    CheckCircle,
    Info,
    Settings,
    Tune,
    SleepTimer,
    Speed,
    Dice,
    Sparkles,
    VinylDisc,
    Headphones,
    Sun,
    Calendar,
    ClockOutline,
    CrescentMoon,
    RecordSleeve,
    Waveform,
    History,
    Link,
    QrCode,
    Wifi,
    Warning,
    Phone,
    Computer,
    Cast,
    AirPlay,
}

impl Icon {
    const fn svg_bytes(self) -> &'static [u8] {
        match self {
            Self::Home => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none"><path d="M2.25 12l8.954-8.955a1.126 1.126 0 0 1 1.591 0L21.75 12M4.5 9.75v10.125c0 .621.504 1.125 1.125 1.125H9.75v-4.875c0-.621.504-1.125 1.125-1.125h2.25c.621 0 1.125.504 1.125 1.125V21h4.125c.621 0 1.125-.504 1.125-1.125V9.75M8.25 21h8.25" stroke="#fff" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round"/></svg>"##,
            Self::LibraryMusic => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none"><path d="M4 6v14a2 2 0 0 0 2 2h12" stroke="#fff" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round"/><rect x="7.5" y="3" width="13" height="14" rx="2" stroke="#fff" stroke-width="1.9"/><path d="M12.5 13.2a1.4 1.4 0 1 0 0-2.8 1.4 1.4 0 0 0 0 2.8Zm1.4-1.4V6.8l3.2-.8v2.2l-3.2.8" stroke="#fff" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"/></svg>"##,
            Self::Favorite => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none"><path d="M21 8.25c0-2.485-2.099-4.5-4.688-4.5-1.935 0-3.597 1.126-4.312 2.733-.715-1.607-2.377-2.733-4.313-2.733C5.1 3.75 3 5.765 3 8.25c0 7.22 9 12 9 12s9-4.78 9-12Z" stroke="#fff" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round"/></svg>"##,
            Self::FavoriteFilled => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><path d="M11.645 20.91l-.007-.003-.022-.012a15.247 15.247 0 0 1-.383-.218 25.18 25.18 0 0 1-4.244-3.17C4.688 15.36 2.25 12.174 2.25 8.25 2.25 5.322 4.714 3 7.688 3A5.5 5.5 0 0 1 12 5.052 5.5 5.5 0 0 1 16.313 3c2.973 0 5.437 2.322 5.437 5.25 0 3.925-2.438 7.111-4.739 9.256a25.175 25.175 0 0 1-4.244 3.17 15.247 15.247 0 0 1-.383.219l-.022.012-.007.004-.003.001a.752.752 0 0 1-.704 0l-.003-.001Z" fill="#fff"/></svg>"##,
            Self::Download => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none"><path d="M3 16.5v2.25A2.25 2.25 0 0 0 5.25 21h13.5A2.25 2.25 0 0 0 21 18.75V16.5M16.5 12 12 16.5m0 0L7.5 12m4.5 4.5V3" stroke="#fff" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round"/></svg>"##,
            Self::DownloadDone => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none"><path d="M5 12.5 9.5 17 19 7.5M5 20.5h14" stroke="#fff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"/></svg>"##,
            Self::QueueMusic => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none"><path d="M3.75 6.75h12M3.75 11.25h12M3.75 15.75h8M17 17.5a2 2 0 1 1-4 0 2 2 0 0 1 4 0Zm0 0V8.5l3.5-1" stroke="#fff" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round"/></svg>"##,
            Self::QueueList => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none"><path d="M3.75 6.75h16.5M3.75 12h16.5M3.75 17.25h16.5" stroke="#fff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"/></svg>"##,
            Self::PlaylistAdd => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none"><path d="M3.75 6.75h12M3.75 11.25h12M3.75 15.75h8M17.5 12.5v6M14.5 15.5h6" stroke="#fff" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round"/></svg>"##,
            Self::ArrowBack => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none"><path d="M15.75 19.5 8.25 12l7.5-7.5" stroke="#fff" stroke-width="2.1" stroke-linecap="round" stroke-linejoin="round"/></svg>"##,
            Self::ArrowForward => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none"><path d="m8.25 4.5 7.5 7.5-7.5 7.5" stroke="#fff" stroke-width="2.1" stroke-linecap="round" stroke-linejoin="round"/></svg>"##,
            Self::ChevronRight => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none"><path d="m9 6 6 6-6 6" stroke="#fff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"/></svg>"##,
            Self::ChevronLeft => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none"><path d="m15 6-6 6 6 6" stroke="#fff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"/></svg>"##,
            Self::ExpandMore => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none"><path d="m6 9 6 6 6-6" stroke="#fff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"/></svg>"##,
            Self::Search => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none"><path d="m21 21-5.197-5.197m0 0A7.5 7.5 0 1 0 5.196 5.196a7.5 7.5 0 0 0 10.607 10.607Z" stroke="#fff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"/></svg>"##,
            Self::Refresh => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none"><path d="M19.5 12a7.5 7.5 0 1 1-2.2-5.3" stroke="#fff" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"/><path d="M19.5 4.5v4h-4" stroke="#fff" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"/></svg>"##,
            Self::Sync => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><path d="M12 4V1L8 5l4 4V6c3.31 0 6 2.69 6 6 0 1.01-.25 1.97-.7 2.8l1.46 1.46C19.54 15.03 20 13.57 20 12c0-4.42-3.58-8-8-8zm0 14c-3.31 0-6-2.69-6-6 0-1.01.25-1.97.7-2.8L5.24 7.74C4.46 8.97 4 10.43 4 12c0 4.42 3.58 8 8 8v3l4-4-4-4v3z" fill="#fff"/></svg>"##,
            Self::Timer => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none"><path d="M12 21a7.5 7.5 0 1 0 0-15a7.5 7.5 0 1 0 0 15z" stroke="#fff" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"/><path d="M12 9.5v4l2.5 1.6" stroke="#fff" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"/><path d="M9.5 3h5" stroke="#fff" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"/></svg>"##,
            Self::MusicNote => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><path d="M12 3v10.55c-.59-.34-1.27-.55-2-.55-2.21 0-4 1.79-4 4s1.79 4 4 4 4-1.79 4-4V7h4V3h-6z" fill="#fff"/></svg>"##,
            Self::Movie => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><path d="M18 4l2 4h-3l-2-4h-2l2 4h-3l-2-4H8l2 4H7L5 4H4c-1.1 0-1.99.9-1.99 2L2 18c0 1.1.9 2 2 2h16c1.1 0 2-.9 2-2V4h-4z" fill="#fff"/></svg>"##,
            Self::Close => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none"><path d="M6 18 18 6M6 6l12 12" stroke="#fff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"/></svg>"##,
            Self::Fullscreen => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none"><path d="M4 9V4h5M20 9V4h-5M4 15v5h5M20 15v5h-5" stroke="#fff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"/></svg>"##,
            Self::FullscreenExit => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none"><path d="M9 4v5H4M15 4v5h5M9 20v-5H4M15 20v-5h5" stroke="#fff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"/></svg>"##,
            Self::OpenInNew => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><path d="M19 19H5V5h7V3H5c-1.11 0-2 .9-2 2v14c0 1.1.89 2 2 2h14c1.1 0 2-.9 2-2v-7h-2v7zM14 3v2h3.59l-9.83 9.83 1.41 1.41L19 6.41V10h2V3h-7z" fill="#fff"/></svg>"##,
            Self::DragHandle => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><path d="M20 9H4v2h16V9zM4 15h16v-2H4v2z" fill="#fff"/></svg>"##,
            Self::PictureInPicture => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none"><rect x="3" y="5" width="18" height="14" rx="2" stroke="#fff" stroke-width="1.8"/><rect x="11.5" y="11" width="7" height="5" rx="1" fill="#fff"/></svg>"##,
            Self::Group => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none"><path d="M16 11c1.66 0 2.99-1.34 2.99-3S17.66 5 16 5s-3 1.34-3 3 1.34 3 3 3Zm-8 0c1.66 0 2.99-1.34 2.99-3S9.66 5 8 5 5 6.34 5 8s1.34 3 3 3Zm0 2c-2.33 0-7 1.17-7 3.5V19h14v-2.5c0-2.33-4.67-3.5-7-3.5Zm8 0c-.29 0-.62.02-.97.05 1.16.84 1.97 1.97 1.97 3.45V19h6v-2.5c0-2.33-4.67-3.5-7-3.5Z" stroke="#fff" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"/></svg>"##,
            Self::Person => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none"><path d="M15.75 7.5a3.75 3.75 0 1 1-7.5 0 3.75 3.75 0 0 1 7.5 0ZM4.5 20.118a7.5 7.5 0 0 1 15 0A17.933 17.933 0 0 1 12 21.75c-2.676 0-5.216-.584-7.5-1.632Z" stroke="#fff" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round"/></svg>"##,
            Self::Connect => CONNECT_SVG_BYTES,
            Self::Car => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none"><path d="M5 11 6.7 6.2A2 2 0 0 1 8.58 5h6.84a2 2 0 0 1 1.88 1.2L19 11M4 11h16a1.5 1.5 0 0 1 1.5 1.5V16a1 1 0 0 1-1 1H3.5a1 1 0 0 1-1-1v-3.5A1.5 1.5 0 0 1 4 11Z" stroke="#fff" stroke-width="1.8" stroke-linejoin="round"/><path d="M6.5 17v1.8M17.5 17v1.8" stroke="#fff" stroke-width="1.9" stroke-linecap="round"/><circle cx="7.2" cy="14" r="1.2" fill="#fff"/><circle cx="16.8" cy="14" r="1.2" fill="#fff"/></svg>"##,
            Self::Play => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><path d="M4.5 5.653c0-1.427 1.529-2.33 2.779-1.643l11.54 6.347c1.295.712 1.295 2.573 0 3.285L7.28 19.99c-1.25.687-2.78-.217-2.78-1.643V5.653Z" fill="#fff"/></svg>"##,
            Self::Pause => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><path d="M6.75 5.25A.75.75 0 0 1 7.5 4.5H9a.75.75 0 0 1 .75.75v13.5a.75.75 0 0 1-.75.75H7.5a.75.75 0 0 1-.75-.75V5.25Zm7.5 0a.75.75 0 0 1 .75-.75h1.5a.75.75 0 0 1 .75.75v13.5a.75.75 0 0 1-.75.75H15a.75.75 0 0 1-.75-.75V5.25Z" fill="#fff"/></svg>"##,
            Self::SkipPrevious => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><path d="M9.195 18.44c1.25.714 2.805-.189 2.805-1.628v-2.299l7.108 4.061c1.25.714 2.805-.189 2.805-1.628V8.688c0-1.44-1.555-2.342-2.805-1.628L12 11.121V8.812c0-1.44-1.555-2.342-2.805-1.628L2.087 11.246c-1.26.72-1.26 2.536 0 3.256l7.108 3.938Z" fill="#fff"/></svg>"##,
            Self::SkipNext => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><path d="M14.805 5.56C13.555 4.846 12 5.749 12 7.188V10.5L5.805 6.96C4.555 6.246 3 7.149 3 8.588v6.824c0 1.439 1.555 2.342 2.805 1.628L12 13.5v3.312c0 1.439 1.555 2.342 2.805 1.628l7.108-4.062c1.26-.72 1.26-2.536 0-3.256L14.805 5.56Z" fill="#fff"/></svg>"##,
            Self::Shuffle => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none"><path d="M16 3h5v5M3 21C9 21 15 3 21 3M16 21h5v-5M3 3C9 3 15 21 21 21" stroke="#fff" stroke-width="2.2" stroke-linecap="round" stroke-linejoin="round"/></svg>"##,
            Self::Repeat => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none"><path d="M17 2l5 4-5 4M22 6H7C4.5 6 3 7.5 3 10v1M7 22l-5-4 5-4M2 18h15c2.5 0 4-1.5 4-4v-1" stroke="#fff" stroke-width="2.2" stroke-linecap="round" stroke-linejoin="round"/></svg>"##,
            Self::RepeatOne => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none"><path d="M17 2l5 4-5 4M22 6H7C4.5 6 3 7.5 3 10v1M7 22l-5-4 5-4M2 18h15c2.5 0 4-1.5 4-4v-1M17.5 11L19 10v4" stroke="#fff" stroke-width="2.2" stroke-linecap="round" stroke-linejoin="round"/></svg>"##,
            Self::AllInclusive => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none"><path d="M18.6 6.62c-1.44 0-2.8.56-3.77 1.53L7.8 14.39a3.48 3.48 0 0 1-2.4.96C3.52 15.35 2 13.85 2 12s1.52-3.35 3.4-3.35c.92 0 1.79.37 2.44 1.03l1.13 1 1.51-1.34-1.27-1.12A5.36 5.36 0 0 0 5.4 6.65C2.42 6.65 0 9.05 0 12s2.42 5.35 5.4 5.35c1.44 0 2.8-.56 3.77-1.53l7.03-6.24c.64-.62 1.5-.96 2.4-.96 1.88 0 3.4 1.5 3.4 3.35s-1.52 3.35-3.4 3.35c-.9 0-1.79-.37-2.44-1.03l-1.13-1-1.51 1.34 1.27 1.12c1.02 1.01 2.38 1.57 3.81 1.57 2.98 0 5.4-2.4 5.4-5.35s-2.42-5.38-5.4-5.38Z" fill="#fff"/></svg>"##,
            Self::MotionPhotosOn => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><path d="M2.88 7.88l1.54 1.54C4.15 10.23 4 11.1 4 12c0 4.41 3.59 8 8 8s8-3.59 8-8-3.59-8-8-8c-.9 0-1.77.15-2.58.42L7.89 2.89C9.15 2.32 10.54 2 12 2c5.52 0 10 4.48 10 10s-4.48 10-10 10S2 17.52 2 12c0-1.46.32-2.85.88-4.12zM7 5.5C7 6.33 6.33 7 5.5 7S4 6.33 4 5.5 4.67 4 5.5 4 7 4.67 7 5.5zM9.5 16l6.5-4-6.5-4v8z" fill="#fff"/></svg>"##,
            Self::MotionPhotosOff => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><path d="M2.81 2.81 1.39 4.22l2.27 2.27C2.61 8.07 2 9.96 2 12c0 5.52 4.48 10 10 10 2.04 0 3.93-.61 5.51-1.66l2.27 2.27 1.41-1.41L2.81 2.81zM12 20c-4.41 0-8-3.59-8-8 0-1.48.41-2.86 1.12-4.06l10.94 10.94C14.86 19.59 13.48 20 12 20zM9.5 16V11.3l3.9 3.9L9.5 16zM12 4c4.41 0 8 3.59 8 8 0 1.39-.36 2.69-.98 3.83l1.46 1.46C21.44 15.74 22 13.94 22 12c0-5.52-4.48-10-10-10-1.94 0-3.74.56-5.29 1.52l1.46 1.46C9.31 4.36 10.61 4 12 4z" fill="#fff"/></svg>"##,
            Self::ReorderGrip => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none"><path d="M4 7.5h16M4 12h16M4 16.5h16" stroke="#fff" stroke-width="1.9" stroke-linecap="round"/></svg>"##,
            Self::VolumeDown => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><path d="M18.5 12c0-1.77-1.02-3.29-2.5-4.03v8.05c1.48-.73 2.5-2.25 2.5-4.02zM5 9v6h4l5 5V4L9 9H5z" fill="#fff"/></svg>"##,
            Self::VolumeUp => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none"><path d="M11 5 6 9H2v6h4l5 4V5ZM15.54 8.46a5 5 0 0 1 0 7.07M19.07 4.93a10 10 0 0 1 0 14.14" stroke="#fff" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round"/></svg>"##,
            Self::VolumeOff => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none"><path d="M11 5 6 9H2v6h4l5 4V5ZM22 9l-6 6M16 9l6 6" stroke="#fff" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round"/></svg>"##,
            Self::MoreVert => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><circle cx="12" cy="5.5" r="1.75" fill="#fff"/><circle cx="12" cy="12" r="1.75" fill="#fff"/><circle cx="12" cy="18.5" r="1.75" fill="#fff"/></svg>"##,
            Self::MoreHoriz => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><circle cx="5.5" cy="12" r="1.75" fill="#fff"/><circle cx="12" cy="12" r="1.75" fill="#fff"/><circle cx="18.5" cy="12" r="1.75" fill="#fff"/></svg>"##,
            Self::Add => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none"><path d="M12 4.5v15m7.5-7.5h-15" stroke="#fff" stroke-width="2.1" stroke-linecap="round" stroke-linejoin="round"/></svg>"##,
            Self::Remove => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none"><path d="M5 12h14" stroke="#fff" stroke-width="2.1" stroke-linecap="round"/></svg>"##,
            Self::Delete => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none"><path d="M4 7h16M10 11v6M14 11v6M5 7l1 12a2 2 0 0 0 2 2h8a2 2 0 0 0 2-2l1-12M9 7V4a1 1 0 0 1 1-1h4a1 1 0 0 1 1 1v3" stroke="#fff" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round"/></svg>"##,
            Self::Edit => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none"><path d="M16.862 4.487 18.55 2.8a1.875 1.875 0 1 1 2.652 2.652L10.582 16.07a4.5 4.5 0 0 1-1.897 1.13L6 18l.8-2.685a4.5 4.5 0 0 1 1.13-1.897l8.932-8.931Z" stroke="#fff" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round"/></svg>"##,
            Self::Share => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none"><path d="M8.684 13.342C8.886 12.938 9 12.482 9 12c0-.482-.114-.938-.316-1.342m0 2.684a3 3 0 1 1 0-2.684m0 2.684 6.632 3.316m-6.632-6 6.632-3.316m0 0a3 3 0 1 0 5.367-2.684 3 3 0 0 0-5.367 2.684Zm0 9.316a3 3 0 1 0 5.368 2.684 3 3 0 0 0-5.368-2.684Z" stroke="#fff" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round"/></svg>"##,
            Self::SwapHoriz => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none"><path d="M7.5 21 3 16.5m0 0L7.5 12M3 16.5h18m-4.5-13.5L21 7.5m0 0L16.5 12M21 7.5H3" stroke="#fff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"/></svg>"##,
            Self::Translate => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none"><path d="m10.5 21 5.25-11.25L21 21m-9-3h7.5M3 5.621a48.474 48.474 0 0 1 6-.371m0 0c1.12 0 2.233.038 3.334.114M9 5.25V3m3.334 2.364C11.176 10.658 7.69 15.08 3 17.502m9.334-12.138c.896.061 1.785.147 2.666.257m-4.589 8.495a18.023 18.023 0 0 1-3.827-5.802" stroke="#fff" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round"/></svg>"##,
            Self::Lyrics => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none"><path d="M4 4h16a2 2 0 0 1 2 2v9a2 2 0 0 1-2 2H9l-4 4v-4H4a2 2 0 0 1-2-2V6a2 2 0 0 1 2-2Z" stroke="#fff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"/><path d="M8.5 9a1.5 1.5 0 1 1-1.5 1.5A1.5 1.5 0 0 1 8.5 9Zm0 0c1 0 1.5 1 1.5 2 0 1.5-1.5 3-2.5 3.5M14.5 9a1.5 1.5 0 1 1-1.5 1.5A1.5 1.5 0 0 1 14.5 9Zm0 0c1 0 1.5 1 1.5 2 0 1.5-1.5 3-2.5 3.5" stroke="#fff" stroke-width="1.5" stroke-linecap="round" fill="#fff"/></svg>"##,
            Self::GraphicEq => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none"><path d="M4 10v4M8 7v10M12 4v16M16 7v10M20 10v4" stroke="#fff" stroke-width="2.1" stroke-linecap="round"/></svg>"##,
            Self::Mic => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none"><rect x="9" y="3" width="6" height="11" rx="3" stroke="#fff" stroke-width="2"/><path d="M5.5 11a6.5 6.5 0 0 0 13 0M12 17.5V21M8.5 21h7" stroke="#fff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"/></svg>"##,
            Self::Stop => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><rect x="6" y="6" width="12" height="12" rx="2.5" fill="#fff"/></svg>"##,
            Self::Radio => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none"><circle cx="12" cy="12" r="2.2" fill="#fff"/><path d="M8.5 15.5a5 5 0 0 1 0-7M15.5 8.5a5 5 0 0 1 0 7M5.5 18.5a9.2 9.2 0 0 1 0-13M18.5 5.5a9.2 9.2 0 0 1 0 13" stroke="#fff" stroke-width="1.9" stroke-linecap="round"/></svg>"##,
            Self::Album => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none"><circle cx="12" cy="12" r="9" stroke="#fff" stroke-width="1.9"/><circle cx="12" cy="12" r="2.6" stroke="#fff" stroke-width="1.9"/></svg>"##,
            Self::AudioFile => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none"><path d="M9 9l11.25-2.25M9 9v9M9 9l11.25-2.25v9M9 18a2.25 2.25 0 1 1-4.5 0 2.25 2.25 0 0 1 4.5 0Zm11.25-2.25a2.25 2.25 0 1 1-4.5 0 2.25 2.25 0 0 1 4.5 0Z" stroke="#fff" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round"/></svg>"##,
            Self::Folder => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none"><path d="M3.75 6.75A2.25 2.25 0 0 1 6 4.5h3.879a2.25 2.25 0 0 1 1.591.659l1.121 1.121a2.25 2.25 0 0 0 1.591.66H18a2.25 2.25 0 0 1 2.25 2.25v8.25a2.25 2.25 0 0 1-2.25 2.25H6a2.25 2.25 0 0 1-2.25-2.25V6.75Z" stroke="#fff" stroke-width="1.9" stroke-linejoin="round"/></svg>"##,
            Self::Lock => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none"><rect x="4.5" y="10.5" width="15" height="9.5" rx="2" stroke="#fff" stroke-width="1.9"/><path d="M7.5 10.5V7a4.5 4.5 0 0 1 9 0v3.5" stroke="#fff" stroke-width="1.9" stroke-linecap="round"/></svg>"##,
            Self::Public => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none"><circle cx="12" cy="12" r="9" stroke="#fff" stroke-width="1.8"/><path d="M3.5 9.5h17M3.5 14.5h17M12 3a14 14 0 0 0 0 18M12 3a14 14 0 0 1 0 18" stroke="#fff" stroke-width="1.7"/></svg>"##,
            Self::PushPin => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none"><path d="M15 4.5 19.5 9l-2 2-.5 4-4.5-4.5-6 6-1-1 6-6L7 5l4-.5 2-2Z" stroke="#fff" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"/></svg>"##,
            Self::Check => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none"><path d="m4.5 12.75 6 6 9-13.5" stroke="#fff" stroke-width="2.2" stroke-linecap="round" stroke-linejoin="round"/></svg>"##,
            Self::CheckCircle => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none"><circle cx="12" cy="12" r="9" stroke="#fff" stroke-width="1.9"/><path d="m8.5 12.5 2.5 2.5 4.5-5" stroke="#fff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"/></svg>"##,
            Self::Info => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none"><circle cx="12" cy="12" r="9" stroke="#fff" stroke-width="1.9"/><path d="M12 11v5M12 8h.01" stroke="#fff" stroke-width="2.1" stroke-linecap="round"/></svg>"##,
            Self::Settings => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none"><circle cx="12" cy="12" r="3" stroke="#fff" stroke-width="1.9"/><path d="M19.4 15a1.65 1.65 0 0 0 .33 1.82l.06.06a2 2 0 0 1-2.83 2.83l-.06-.06a1.65 1.65 0 0 0-1.82-.33 1.65 1.65 0 0 0-1 1.51V21a2 2 0 0 1-4 0v-.09a1.65 1.65 0 0 0-1-1.51 1.65 1.65 0 0 0-1.82.33l-.06.06a2 2 0 0 1-2.83-2.83l.06-.06a1.65 1.65 0 0 0 .33-1.82 1.65 1.65 0 0 0-1.51-1H3a2 2 0 0 1 0-4h.09a1.65 1.65 0 0 0 1.51-1 1.65 1.65 0 0 0-.33-1.82l-.06-.06a2 2 0 0 1 2.83-2.83l.06.06a1.65 1.65 0 0 0 1.82.33h.09a1.65 1.65 0 0 0 1-1.51V3a2 2 0 0 1 4 0v.09a1.65 1.65 0 0 0 1 1.51 1.65 1.65 0 0 0 1.82-.33l.06-.06a2 2 0 0 1 2.83 2.83l-.06.06a1.65 1.65 0 0 0-.33 1.82v.09a1.65 1.65 0 0 0 1.51 1H21a2 2 0 0 1 0 4h-.09a1.65 1.65 0 0 0-1.51 1Z" stroke="#fff" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"/></svg>"##,
            Self::Tune => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none"><path d="M4 6h16M4 12h16M4 18h16" stroke="#fff" stroke-width="1.9" stroke-linecap="round"/><circle cx="8" cy="6" r="2" fill="#fff"/><circle cx="16" cy="12" r="2" fill="#fff"/><circle cx="10" cy="18" r="2" fill="#fff"/></svg>"##,
            Self::SleepTimer => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none"><path d="M12 6v6l4.5 2.25M21 12a9 9 0 1 1-18 0 9 9 0 0 1 18 0Z" stroke="#fff" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round"/></svg>"##,
            Self::Speed => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none"><path d="M4.5 16.5a8.5 8.5 0 1 1 15 0M12 13l4-4" stroke="#fff" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round"/><circle cx="12" cy="14" r="1.5" fill="#fff"/></svg>"##,
            Self::Dice => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none"><rect x="3.5" y="3.5" width="17" height="17" rx="3.5" stroke="#fff" stroke-width="1.9"/><circle cx="8.5" cy="8.5" r="1.35" fill="#fff"/><circle cx="15.5" cy="8.5" r="1.35" fill="#fff"/><circle cx="12" cy="12" r="1.35" fill="#fff"/><circle cx="8.5" cy="15.5" r="1.35" fill="#fff"/><circle cx="15.5" cy="15.5" r="1.35" fill="#fff"/></svg>"##,
            Self::Sparkles => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none"><path d="m12 3 1.7 5.3L19 10l-5.3 1.7L12 17l-1.7-5.3L5 10l5.3-1.7L12 3Zm6.5 12 .8 2.2 2.2.8-2.2.8-.8 2.2-.8-2.2-2.2-.8 2.2-.8.8-2.2Z" stroke="#fff" stroke-width="1.7" stroke-linejoin="round"/></svg>"##,
            Self::VinylDisc => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none"><circle cx="12" cy="12" r="9" stroke="#fff" stroke-width="1.75"/><circle cx="12" cy="12" r="5.2" stroke="#fff" stroke-width="1.2" stroke-opacity="0.65"/><circle cx="12" cy="12" r="2" fill="#fff"/></svg>"##,
            Self::Headphones => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none"><path d="M4.5 14v-2a7.5 7.5 0 0 1 15 0v2" stroke="#fff" stroke-width="1.8" stroke-linecap="round"/><rect x="3.5" y="13.5" width="4" height="6.5" rx="2" stroke="#fff" stroke-width="1.8"/><rect x="16.5" y="13.5" width="4" height="6.5" rx="2" stroke="#fff" stroke-width="1.8"/></svg>"##,
            Self::Sun => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none"><circle cx="12" cy="12" r="4.2" stroke="#fff" stroke-width="1.8"/><path d="M12 2.8v2.2M12 19v2.2M4.8 4.8l1.6 1.6M17.6 17.6l1.6 1.6M2.8 12H5M19 12h2.2M4.8 19.2l1.6-1.6M17.6 6.4l1.6-1.6" stroke="#fff" stroke-width="1.8" stroke-linecap="round"/></svg>"##,
            Self::Calendar => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none"><rect x="3.5" y="5" width="17" height="15.5" rx="2.5" stroke="#fff" stroke-width="1.55"/><path d="M8 3.2v3.2M16 3.2v3.2M3.5 9.8h17" stroke="#fff" stroke-width="1.55" stroke-linecap="round"/><circle cx="8.5" cy="14" r="0.9" fill="#fff"/><circle cx="12" cy="14" r="0.9" fill="#fff"/><circle cx="15.5" cy="14" r="0.9" fill="#fff"/></svg>"##,
            Self::ClockOutline => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none"><circle cx="12" cy="12" r="8.5" stroke="#fff" stroke-width="1.55"/><path d="M12 7.5V12l3.2 2" stroke="#fff" stroke-width="1.55" stroke-linecap="round" stroke-linejoin="round"/></svg>"##,
            Self::CrescentMoon => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none"><path d="M19.2 14.6A7.6 7.6 0 0 1 9.4 4.8a7.8 7.8 0 1 0 9.8 9.8Z" stroke="#fff" stroke-width="1.55" stroke-linecap="round" stroke-linejoin="round"/></svg>"##,
            Self::RecordSleeve => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none"><rect x="3.5" y="4.5" width="12.5" height="15" rx="1.8" stroke="#fff" stroke-width="1.55"/><path d="M16 7.5a5 5 0 0 1 0 9" stroke="#fff" stroke-width="1.55" stroke-linecap="round"/><circle cx="16.4" cy="12" r="1.2" stroke="#fff" stroke-width="1.4"/></svg>"##,
            Self::Waveform => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none"><path d="M3.5 12h2.2l2.1-5.5 2.7 11 2.8-8.5 2.2 4.5 1.8-1.5h3.2" stroke="#fff" stroke-width="1.55" stroke-linecap="round" stroke-linejoin="round"/></svg>"##,
            Self::History => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none"><path d="M3 12a9 9 0 1 0 3-6.7L3 8m0 0V3m0 5h5M12 7v5l3.5 2" stroke="#fff" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round"/></svg>"##,
            Self::Link => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none"><path d="M10 13.5a4.5 4.5 0 0 0 6.36.02l2.12-2.12a4.5 4.5 0 0 0-6.36-6.36l-1.06 1.06M14 10.5a4.5 4.5 0 0 0-6.36-.02L5.52 12.6a4.5 4.5 0 0 0 6.36 6.36l1.06-1.06" stroke="#fff" stroke-width="1.9" stroke-linecap="round"/></svg>"##,
            Self::QrCode => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none"><rect x="4" y="4" width="6" height="6" rx="1" stroke="#fff" stroke-width="1.8"/><rect x="14" y="4" width="6" height="6" rx="1" stroke="#fff" stroke-width="1.8"/><rect x="4" y="14" width="6" height="6" rx="1" stroke="#fff" stroke-width="1.8"/><path d="M14 14h2v2h-2zm4 0h2v2h-2zm-4 4h2v2h-2zm4 0h2v2h-2z" fill="#fff"/></svg>"##,
            Self::Wifi => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none"><path d="M3 9a13 13 0 0 1 18 0M6.5 12.5a8 8 0 0 1 11 0M10 16a3 3 0 0 1 4 0" stroke="#fff" stroke-width="2" stroke-linecap="round"/><circle cx="12" cy="19" r="1.3" fill="#fff"/></svg>"##,
            Self::Warning => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none"><path d="M12 4 3.5 19h17L12 4Zm0 6v4.5M12 17h.01" stroke="#fff" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round"/></svg>"##,
            Self::Phone => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none"><rect x="7" y="2.5" width="10" height="19" rx="2.2" stroke="#fff" stroke-width="1.8"/><path d="M10.5 18h3" stroke="#fff" stroke-width="1.8" stroke-linecap="round"/></svg>"##,
            Self::Computer => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none"><rect x="4" y="4.5" width="16" height="11" rx="1.6" stroke="#fff" stroke-width="1.8"/><path d="M2 18.5h20" stroke="#fff" stroke-width="2" stroke-linecap="round"/></svg>"##,
            Self::Cast => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none"><path d="M2 8.5V6a2 2 0 0 1 2-2h16a2 2 0 0 1 2 2v12a2 2 0 0 1-2 2h-6" stroke="#fff" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round"/><path d="M2 16a4 4 0 0 1 4 4M2 12a8 8 0 0 1 8 8" stroke="#fff" stroke-width="1.9" stroke-linecap="round"/><circle cx="2.6" cy="19.4" r="1.2" fill="#fff"/></svg>"##,
            Self::AirPlay => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none"><path d="M5 17H4a2 2 0 0 1-2-2V6a2 2 0 0 1 2-2h16a2 2 0 0 1 2 2v9a2 2 0 0 1-2 2h-1" stroke="#fff" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round"/><path d="M12 14.5 17 20H7l5-5.5Z" stroke="#fff" stroke-width="1.9" stroke-linejoin="round"/></svg>"##,
        }
    }
}

/// Renders a crisp monochrome SVG icon tinted with `tint`.
pub fn icon_svg<'a, Message: 'a>(icon: Icon, size: f32, tint: Color) -> iced::Element<'a, Message> {
    let handle = svg::Handle::from_memory(icon.svg_bytes());
    svg(handle)
        .width(Length::Fixed(size))
        .height(Length::Fixed(size))
        .style(move |_theme, _status| svg::Style { color: Some(tint) })
        .into()
}

/// Renders one of the bundled transparent PNG icon assets (`EXPLICIT_PNG_BYTES`, etc.).
pub fn icon_png<'a, Message: 'a>(bytes: &'static [u8], size: f32) -> iced::Element<'a, Message> {
    static RAW_CACHE: OnceLock<Mutex<HashMap<usize, image::Handle>>> = OnceLock::new();
    let key = bytes.as_ptr() as usize;
    let cache = RAW_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    let handle = if let Ok(guard) = cache.lock()
        && let Some(existing) = guard.get(&key)
    {
        existing.clone()
    } else if let Ok(img) = ::image::load_from_memory(bytes) {
        let rgba = img.into_rgba8();
        let (w, h) = rgba.dimensions();
        let hnd = image::Handle::from_rgba(w, h, rgba.into_raw());
        if let Ok(mut guard) = cache.lock() {
            guard.insert(key, hnd.clone());
        }
        hnd
    } else {
        image::Handle::from_bytes(bytes)
    };
    image(handle)
        .width(Length::Fixed(size))
        .height(Length::Fixed(size))
        .into()
}

/// Decodes and caches a static bundled PNG into a stable RGBA `image::Handle` so animated UI never re-decodes per frame.
pub(crate) fn decoded_png_handle(
    cache_key: &'static str,
    bytes: &'static [u8],
) -> Option<image::Handle> {
    static CACHE: OnceLock<Mutex<HashMap<&'static str, image::Handle>>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Ok(guard) = cache.lock()
        && let Some(existing) = guard.get(cache_key)
    {
        return Some(existing.clone());
    }
    let decoded = ::image::load_from_memory(bytes).ok()?.into_rgba8();
    let (w, h) = decoded.dimensions();
    let handle = image::Handle::from_rgba(w, h, decoded.into_raw());
    if let Ok(mut guard) = cache.lock() {
        guard.insert(cache_key, handle.clone());
    }
    Some(handle)
}

fn color_key_u32(color: Color) -> u32 {
    let r = (color.r.clamp(0.0, 1.0) * 255.0).round() as u32;
    let g = (color.g.clamp(0.0, 1.0) * 255.0).round() as u32;
    let b = (color.b.clamp(0.0, 1.0) * 255.0).round() as u32;
    let a = (color.a.clamp(0.0, 1.0) * 255.0).round() as u32;
    (r << 24) | (g << 16) | (b << 8) | a
}

pub(crate) fn tinted_png_handle(
    cache_key: &'static str,
    bytes: &'static [u8],
    color: Color,
) -> Option<image::Handle> {
    static CACHE: OnceLock<Mutex<HashMap<(&'static str, u32), image::Handle>>> = OnceLock::new();
    let ckey = color_key_u32(color);
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Ok(guard) = cache.lock()
        && let Some(existing) = guard.get(&(cache_key, ckey))
    {
        return Some(existing.clone());
    }
    let decoded = ::image::load_from_memory(bytes).ok()?.into_rgba8();
    let (w, h) = decoded.dimensions();
    let tr = (color.r.clamp(0.0, 1.0) * 255.0).round() as u8;
    let tg = (color.g.clamp(0.0, 1.0) * 255.0).round() as u8;
    let tb = (color.b.clamp(0.0, 1.0) * 255.0).round() as u8;
    let ta = color.a.clamp(0.0, 1.0);
    let mut rgba = decoded.into_raw();
    let (chunks, _) = rgba.as_chunks_mut::<4>();
    for px in chunks {
        let src_a = px[3];
        if src_a == 0 {
            continue;
        }
        px[0] = tr;
        px[1] = tg;
        px[2] = tb;
        px[3] = ((f32::from(src_a)) * ta).round().clamp(0.0, 255.0) as u8;
    }
    let handle = image::Handle::from_rgba(w, h, rgba);
    if let Ok(mut guard) = cache.lock() {
        guard.insert((cache_key, ckey), handle.clone());
    }
    Some(handle)
}

pub(crate) fn alpha_png_handle(
    cache_key: &'static str,
    bytes: &'static [u8],
    alpha: f32,
) -> Option<image::Handle> {
    let alpha_clamped = alpha.clamp(0.0, 1.0);
    let alpha_u8 = (alpha_clamped * 255.0).round() as u8;
    if alpha_u8 == 255 {
        return decoded_png_handle(cache_key, bytes);
    }
    static CACHE: OnceLock<Mutex<HashMap<(&'static str, u8), image::Handle>>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Ok(guard) = cache.lock()
        && let Some(existing) = guard.get(&(cache_key, alpha_u8))
    {
        return Some(existing.clone());
    }
    let decoded = ::image::load_from_memory(bytes).ok()?.into_rgba8();
    let (w, h) = decoded.dimensions();
    let mut rgba = decoded.into_raw();
    let (chunks, _) = rgba.as_chunks_mut::<4>();
    for px in chunks {
        let src_a = px[3];
        if src_a == 0 {
            continue;
        }
        px[3] = (f32::from(src_a) * alpha_clamped).round().clamp(0.0, 255.0) as u8;
    }
    let handle = image::Handle::from_rgba(w, h, rgba);
    if let Ok(mut guard) = cache.lock() {
        guard.insert((cache_key, alpha_u8), handle.clone());
    }
    Some(handle)
}

pub fn icon_png_tinted<'a, Message: 'a>(
    cache_key: &'static str,
    bytes: &'static [u8],
    size: f32,
    color: Color,
) -> iced::Element<'a, Message> {
    if let Some(handle) = tinted_png_handle(cache_key, bytes, color) {
        return image(handle)
            .width(Length::Fixed(size))
            .height(Length::Fixed(size))
            .into();
    }
    icon_png(bytes, size)
}

/// Renders the official Record Labs rounded square app badge from cached RGBA memory.
pub fn brand_badge_icon<'a, Message: 'a>(size: f32) -> iced::Element<'a, Message> {
    let badge_handle = decoded_png_handle("brand_badge", BRAND_BADGE_PNG_BYTES)
        .unwrap_or_else(|| image::Handle::from_bytes(BRAND_BADGE_PNG_BYTES));
    image(badge_handle)
        .width(Length::Fixed(size))
        .height(Length::Fixed(size))
        .content_fit(ContentFit::Contain)
        .border_radius((size * 0.22).max(4.0))
        .into()
}

/// Renders the official Record Labs app badge logo alongside the white/tinted wordmark.
pub fn brand_lockup<'a, Message: 'a>(
    icon_size: f32,
    wordmark_tint: Color,
) -> iced::Element<'a, Message> {
    let badge_el: iced::Element<'a, Message> = brand_badge_icon(icon_size);

    let wm_h = (icon_size * 0.62).max(11.0);
    let wm_w = wm_h * (1024.0 / 144.0);
    let wm_handle = tinted_png_handle("brand_wordmark", BRAND_WORDMARK_PNG_BYTES, wordmark_tint)
        .unwrap_or_else(|| image::Handle::from_bytes(BRAND_WORDMARK_PNG_BYTES));
    let wm_el: iced::Element<'a, Message> = image(wm_handle)
        .width(Length::Fixed(wm_w))
        .height(Length::Fixed(wm_h))
        .content_fit(ContentFit::Contain)
        .into();

    row![badge_el, wm_el]
        .spacing((icon_size * 0.34).max(6.0))
        .align_y(Alignment::Center)
        .into()
}

/// Renders the full-color chromatic Record Labs story badge with controllable alpha.
pub fn story_brand_badge_icon<'a, Message: 'a>(
    size: f32,
    alpha: f32,
) -> iced::Element<'a, Message> {
    let badge_sz = size.max(12.0);
    let badge_handle = alpha_png_handle("brand_story_badge", BRAND_STORY_BADGE_PNG_BYTES, alpha)
        .unwrap_or_else(|| image::Handle::from_bytes(BRAND_STORY_BADGE_PNG_BYTES));
    image(badge_handle)
        .width(Length::Fixed(badge_sz))
        .height(Length::Fixed(badge_sz))
        .content_fit(ContentFit::Contain)
        .border_radius((badge_sz * 0.22).max(4.0))
        .into()
}

/// Renders the full-color chromatic Record Labs badge and white wordmark for the Recap Story header.
pub fn story_brand_lockup<'a, Message: 'a>(
    icon_size: f32,
    tint: Color,
) -> iced::Element<'a, Message> {
    let badge_sz = icon_size.max(12.0);
    let badge_el: iced::Element<'a, Message> = story_brand_badge_icon(badge_sz, tint.a);

    let wm_h = (badge_sz * 0.66).max(12.0);
    let wm_w = wm_h * (1028.0 / 145.0);
    let wm_handle = tinted_png_handle("brand_wordmark_light", BRAND_WORDMARK_LIGHT_PNG_BYTES, tint)
        .unwrap_or_else(|| image::Handle::from_bytes(BRAND_WORDMARK_LIGHT_PNG_BYTES));
    let wm_el: iced::Element<'a, Message> = image(wm_handle)
        .width(Length::Fixed(wm_w))
        .height(Length::Fixed(wm_h))
        .content_fit(ContentFit::Contain)
        .into();

    row![badge_el, wm_el]
        .spacing((badge_sz * 0.36).max(7.0))
        .align_y(Alignment::Center)
        .into()
}

const ANDROID_PAN_CJK_REGULAR_CANDIDATES: &[&str] = &[
    "/system/fonts/NotoSansCJK-Regular.ttc",
    "/product/fonts/NotoSansCJK-Regular.ttc",
    "/system/fonts/NotoSerifCJK-Regular.ttc",
    "/system/fonts/DroidSansFallback.ttf",
];

const ANDROID_PAN_CJK_BOLD_CANDIDATES: &[&str] = &[
    "/system/fonts/NotoSansCJK-Bold.ttc",
    "/product/fonts/NotoSansCJK-Bold.ttc",
];

const ANDROID_PER_LANG_CJK_CANDIDATES: &[&str] = &[
    "/system/fonts/NotoSansJP-Regular.otf",
    "/system/fonts/NotoSansKR-Regular.otf",
    "/system/fonts/NotoSansSC-Regular.otf",
    "/system/fonts/NotoSansTC-Regular.otf",
];

const ANDROID_SCRIPT_FALLBACK_GROUPS: &[&[&str]] = &[
    // Latin / Cyrillic / Greek / Vietnamese
    &[
        "/system/fonts/Roboto-Regular.ttf",
        "/system/fonts/NotoSans-Regular.ttf",
    ],
    // Arabic
    &[
        "/system/fonts/NotoNaskhArabic-Regular.ttf",
        "/system/fonts/NotoSansArabic-Regular.ttf",
        "/system/fonts/NotoSansArabic-VF.ttf",
    ],
    // Thai
    &[
        "/system/fonts/NotoSansThai-Regular.ttf",
        "/system/fonts/NotoSansThai-VF.ttf",
        "/system/fonts/NotoSansThaiUI-Regular.ttf",
    ],
    // Devanagari
    &[
        "/system/fonts/NotoSansDevanagari-VF.ttf",
        "/system/fonts/NotoSansDevanagari-Regular.ttf",
    ],
    // Hebrew
    &[
        "/system/fonts/NotoSansHebrew-Regular.ttf",
        "/system/fonts/NotoSansHebrew-VF.ttf",
    ],
    // Bengali
    &[
        "/system/fonts/NotoSansBengali-VF.ttf",
        "/system/fonts/NotoSansBengali-Regular.ttf",
    ],
    // Tamil
    &[
        "/system/fonts/NotoSansTamil-VF.ttf",
        "/system/fonts/NotoSansTamil-Regular.ttf",
    ],
    // Symbols (kept as separate groups so both subsetted fonts load when available)
    &["/system/fonts/NotoSansSymbols-Regular-Subsetted.ttf"],
    &["/system/fonts/NotoSansSymbols-Regular-Subsetted2.ttf"],
];

/// Returns the ordered global script fallback groups inspected on Android.
pub fn android_system_fallback_font_groups() -> &'static [&'static [&'static str]] {
    ANDROID_SCRIPT_FALLBACK_GROUPS
}

/// Selects curated Android system font paths using `exists` so the loader prefers a single
/// pan-CJK collection (avoiding duplicates) and falls back to per-language CJK fonts only
/// when no pan-CJK collection is present.
pub fn select_existing_fallback_font_paths<F>(exists: F) -> Vec<&'static str>
where
    F: Fn(&std::path::Path) -> bool,
{
    let mut selected = Vec::new();
    let pan_cjk = ANDROID_PAN_CJK_REGULAR_CANDIDATES
        .iter()
        .copied()
        .find(|p| exists(std::path::Path::new(p)));
    if let Some(cjk) = pan_cjk {
        selected.push(cjk);
        if let Some(cjk_bold) = ANDROID_PAN_CJK_BOLD_CANDIDATES
            .iter()
            .copied()
            .find(|p| exists(std::path::Path::new(p)))
        {
            selected.push(cjk_bold);
        }
    } else {
        for p in ANDROID_PER_LANG_CJK_CANDIDATES.iter().copied() {
            if exists(std::path::Path::new(p)) {
                selected.push(p);
            }
        }
    }

    for group in android_system_fallback_font_groups() {
        if let Some(p) = group
            .iter()
            .copied()
            .find(|p| exists(std::path::Path::new(p)))
        {
            selected.push(p);
        }
    }
    selected
}

/// Memory-maps curated Android `/system/fonts` files into `iced_graphics::text::font_system()`
/// because `fontdb::Database::load_system_fonts()` is a no-op on Android.
/// Returns a summary string on first execution.
pub fn load_android_system_fallback_fonts() -> Option<String> {
    static LOADED: OnceLock<()> = OnceLock::new();
    let mut summary = None;
    LOADED.get_or_init(|| {
        let paths = select_existing_fallback_font_paths(|p| p.is_file());
        let total = paths.len();
        if let Ok(mut fs) = iced_graphics::text::font_system().write() {
            let mut loaded = 0usize;
            let mut failed = 0usize;
            for path in &paths {
                match fs.raw().db_mut().load_font_file(path) {
                    Ok(()) => loaded += 1,
                    Err(_) => failed += 1,
                }
            }
            let faces = fs.raw().db().len();
            summary = Some(format!(
                "Loaded {loaded}/{total} Android system fallback fonts (failed={failed}, {faces} faces in fontdb)"
            ));
        } else {
            summary = Some(
                "Failed to lock iced_graphics font_system for Android fallback fonts".to_string(),
            );
        }
    });
    summary
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn android_fallback_selector_prefers_pan_cjk_and_avoids_duplicates() {
        let present = [
            "/system/fonts/NotoSansCJK-Regular.ttc",
            "/product/fonts/NotoSansCJK-Regular.ttc",
            "/system/fonts/NotoSansJP-Regular.otf",
            "/system/fonts/NotoSansKR-Regular.otf",
            "/system/fonts/Roboto-Regular.ttf",
            "/system/fonts/NotoSans-Regular.ttf",
            "/system/fonts/NotoSansSymbols-Regular-Subsetted.ttf",
            "/system/fonts/NotoSansSymbols-Regular-Subsetted2.ttf",
        ];
        let picked = select_existing_fallback_font_paths(|p| {
            p.to_str().is_some_and(|s| present.contains(&s))
        });
        assert_eq!(
            picked,
            vec![
                "/system/fonts/NotoSansCJK-Regular.ttc",
                "/system/fonts/Roboto-Regular.ttf",
                "/system/fonts/NotoSansSymbols-Regular-Subsetted.ttf",
                "/system/fonts/NotoSansSymbols-Regular-Subsetted2.ttf",
            ]
        );
    }

    #[test]
    fn android_fallback_selector_uses_per_language_cjk_when_pan_cjk_missing() {
        let present = [
            "/system/fonts/NotoSansJP-Regular.otf",
            "/system/fonts/NotoSansKR-Regular.otf",
            "/system/fonts/NotoSansSC-Regular.otf",
            "/system/fonts/NotoSansTC-Regular.otf",
            "/system/fonts/NotoSansArabic-VF.ttf",
        ];
        let picked = select_existing_fallback_font_paths(|p| {
            p.to_str().is_some_and(|s| present.contains(&s))
        });
        assert_eq!(
            picked,
            vec![
                "/system/fonts/NotoSansJP-Regular.otf",
                "/system/fonts/NotoSansKR-Regular.otf",
                "/system/fonts/NotoSansSC-Regular.otf",
                "/system/fonts/NotoSansTC-Regular.otf",
                "/system/fonts/NotoSansArabic-VF.ttf",
            ]
        );
    }

    #[test]
    fn kmp_control_png_assets_decode_and_tint_cleanly() {
        assert!(
            decoded_png_handle("brand_badge", BRAND_BADGE_PNG_BYTES).is_some(),
            "expected brand badge PNG asset to decode and cache cleanly"
        );
        assert!(
            alpha_png_handle("brand_story_badge", BRAND_STORY_BADGE_PNG_BYTES, 1.0).is_some(),
            "expected story brand badge PNG asset at alpha=1.0 to decode cleanly"
        );
        assert!(
            alpha_png_handle("brand_story_badge", BRAND_STORY_BADGE_PNG_BYTES, 0.5).is_some(),
            "expected story brand badge PNG asset at alpha=0.5 to scale alpha cleanly"
        );
        for (key, bytes) in [
            ("shuffle", SHUFFLE_PNG_BYTES),
            ("repeat", REPEAT_PNG_BYTES),
            ("repeat_one", REPEAT_ONE_PNG_BYTES),
            ("lyrics", LYRICS_PNG_BYTES),
            ("brand_wordmark", BRAND_WORDMARK_PNG_BYTES),
            ("brand_mark", BRAND_MARK_PNG_BYTES),
            ("brand_wordmark_light", BRAND_WORDMARK_LIGHT_PNG_BYTES),
        ] {
            assert!(
                tinted_png_handle(key, bytes, Color::WHITE).is_some(),
                "expected PNG asset `{key}` to decode and tint cleanly"
            );
            assert!(
                tinted_png_handle(key, bytes, Color::from_rgb(0.95, 0.25, 0.35)).is_some(),
                "expected accent tint on `{key}` to succeed"
            );
        }
        assert!(::image::load_from_memory(BRAND_BADGE_PNG_BYTES).is_ok());
    }

    #[test]
    fn global_ui_font_differs_from_lyrics_display_font() {
        assert!(!SELAWIK_REGULAR_BYTES.is_empty());
        assert!(!SELAWIK_SEMILIGHT_BYTES.is_empty());
        assert!(!SELAWIK_SEMIBOLD_BYTES.is_empty());
        assert!(!SELAWIK_BOLD_BYTES.is_empty());
        assert!(!CORMORANT_SEMIBOLD_BYTES.is_empty());
        assert!(!CORMORANT_BOLD_BYTES.is_empty());
        assert!(!CORMORANT_SEMIBOLD_ITALIC_BYTES.is_empty());
        assert!(!CORMORANT_BOLD_ITALIC_BYTES.is_empty());
        assert!(!PT_SANS_REGULAR_BYTES.is_empty());
        assert!(!PT_SANS_BOLD_BYTES.is_empty());
        assert!(!PT_MONO_REGULAR_BYTES.is_empty());
        assert_eq!(
            STORY_SERIF_SEMIBOLD.family,
            Family::Name(STORY_SERIF_FAMILY)
        );
        assert_eq!(STORY_BODY_REGULAR.family, Family::Name(STORY_BODY_FAMILY));
        assert_eq!(STORY_MONO.family, Family::Name(STORY_MONO_FAMILY));
        assert_eq!(FONT_REGULAR.family, Family::Name(UI_FONT_FAMILY));
        assert_eq!(
            LYRICS_DISPLAY_BOLD.family,
            Family::Name(INTER_DISPLAY_FAMILY)
        );
        #[cfg(not(any(target_os = "ios", target_os = "android")))]
        assert_ne!(FONT_BOLD.family, LYRICS_DISPLAY_BOLD.family);
        #[cfg(target_os = "ios")]
        assert_eq!(FONT_BOLD.family, Family::Name(INTER_DISPLAY_FAMILY));
    }
}
