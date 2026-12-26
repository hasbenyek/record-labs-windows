//! Record Labs lyrics, ported from Kotlin (`shared/src/commonMain/.../data/WindowsRichLyrics.kt`,
//! `WindowsMusicRepository.kt`, `WindowsRomanizer.kt`, and `shared/src/jvmSharedMain/.../data/TtmlLyrics.jvm.kt`).
//!
//! Behaviour matches the Kotlin original byte for byte on the recorded cases in
//! `rust/app-cases` (rust/DECISIONS.md, ADR-006 and ADR-007).

pub use rl_jvm as jvm;
pub mod plain;
pub mod providers;
pub mod rich;
pub mod romanize;
pub mod translate;
pub mod ttml;

pub use plain::{LyricLine, parse_plain_lrc};
pub use rich::{RichLyricLine, TimedLyricWord, parse};
pub use romanize::{RomanWord, chinese_to_traditional, romanize, romanize_words};
pub use ttml::{extract_ttml_songwriters, ttml_to_enhanced_lrc};
