//! Media utilities and pure Rust playback engine (`symphonia 0.6`, `symphonia-opus`, `cpal 0.18`).

pub mod alignment;
pub mod captions;
#[cfg(feature = "desktop-audio")]
pub mod decoder;
#[cfg(feature = "desktop-audio")]
pub mod dsp;
#[cfg(feature = "desktop-audio")]
pub mod microphone;
#[cfg(feature = "desktop-audio")]
pub mod player;
#[cfg(feature = "desktop-audio")]
pub mod video;
