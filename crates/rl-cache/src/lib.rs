//! Audio disk cache, 1 MB range offline downloader, loopback HTTP range proxy,
//! full-resolution artwork cache, and magic-byte container detection.

pub mod artwork_cache;
pub mod audio_cache;
pub mod container;
pub mod proxy;
pub mod range;
