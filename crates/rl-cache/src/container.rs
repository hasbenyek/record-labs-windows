//! Magic-byte audio container detection so cached/offline `.m4a` files carrying
//! WebM/Opus bytes (e.g. YouTube itag 251) are decoded accurately without trusting extensions.

use std::fs::File;
use std::io::{self, Read};
use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AudioContainer {
    Mp4,
    Webm,
    Ogg,
    Flac,
    Mp3,
    Wav,
    Unknown,
}

impl AudioContainer {
    pub fn mime_type(self) -> &'static str {
        match self {
            Self::Mp4 => "audio/mp4",
            Self::Webm => "audio/webm",
            Self::Ogg => "audio/ogg",
            Self::Flac => "audio/flac",
            Self::Mp3 => "audio/mpeg",
            Self::Wav => "audio/wav",
            Self::Unknown => "application/octet-stream",
        }
    }
}

pub fn detect_audio_container(header: &[u8]) -> AudioContainer {
    if header.len() >= 8 && &header[4..8] == b"ftyp" {
        return AudioContainer::Mp4;
    }
    if header.len() >= 4 && header[..4] == [0x1A, 0x45, 0xDF, 0xA3] {
        return AudioContainer::Webm;
    }
    if header.len() >= 4 && &header[..4] == b"OggS" {
        return AudioContainer::Ogg;
    }
    if header.len() >= 4 && &header[..4] == b"fLaC" {
        return AudioContainer::Flac;
    }
    if header.len() >= 12 && &header[..4] == b"RIFF" && &header[8..12] == b"WAVE" {
        return AudioContainer::Wav;
    }
    if (header.len() >= 3 && &header[..3] == b"ID3")
        || (header.len() >= 2 && header[0] == 0xFF && (header[1] & 0xE0) == 0xE0)
    {
        return AudioContainer::Mp3;
    }
    AudioContainer::Unknown
}

pub fn detect_file_container(path: &Path) -> io::Result<AudioContainer> {
    let mut file = File::open(path)?;
    let mut buf = [0_u8; 32];
    let n = file.read(&mut buf)?;
    Ok(detect_audio_container(&buf[..n]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sniffs_mp4_webm_ogg_flac_wav_mp3() {
        assert_eq!(
            detect_audio_container(b"\x00\x00\x00\x20ftypM4A "),
            AudioContainer::Mp4
        );
        assert_eq!(
            detect_audio_container(&[0x1A, 0x45, 0xDF, 0xA3, 0x9F, 0x42]),
            AudioContainer::Webm
        );
        assert_eq!(detect_audio_container(b"OggS\x00"), AudioContainer::Ogg);
        assert_eq!(detect_audio_container(b"fLaC\x00"), AudioContainer::Flac);
        assert_eq!(
            detect_audio_container(b"RIFF\x24\x00\x00\x00WAVEfmt "),
            AudioContainer::Wav
        );
        assert_eq!(detect_audio_container(b"ID3\x04\x00"), AudioContainer::Mp3);
    }
}
