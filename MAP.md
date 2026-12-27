# Peta migrasi Record Labs ke Rust

Tujuan: aplikasi Pure Rust Desktop (`record-labs` untuk Windows, semua distro Linux, dan macOS dengan `Iced` + WGSL + Pure Rust Audio) sekaligus satu core workspace Rust yang diekspos ke Android & iOS lewat UniFFI dengan UX masing-masing platform (ADR-009..ADR-013). Milestone: **v0.9-alpha** (Browse, Library, Login, Pure Rust Audio, Lyrics, OS Media Controls, Settings inti) -> **v1.0** (Connect, Listen Together, MV, Animated Artwork, Recognition, Floating PiP, Discord/Last.fm, Updater, UniFFI Android/iOS).

## Keputusan

Lihat [DECISIONS.md](DECISIONS.md): ADR-001..008 (strategi dasar, harness paritas, UniFFI, standar output, Unicode JVM, gate) dan ADR-009..013 (Iced + WGSL, kontrak stabilitas PiP Linux Debian/RedHat, Pure Rust audio + migrator data lama, Cargo workspace, milestone v0.9-alpha -> v1.0). Istilah: [GLOSSARY.md](GLOSSARY.md).

## Cara kerja per unit

1. Klaim unit di tabel di bawah.
2. Tambah subperintah di `parity-harness/src/main/kotlin/com/recordlabs/parity/Main.kt`, lalu build dengan `./gradlew :parity-harness:installDist`.
3. Tambah kasus input di `rust/inputs/make_<unit>.py` (nama kasus maksimal 24 karakter) dan rekam ulang semua input gabungan (`rust/inputs/all.jsonl`).
4. Tulis crate Rust (`rust/crates/rl-*`), lalu glue di `rust/app/src/units/`. Jalankan pemeriksaan gate (ADR-008) dan `app replay` terhadap front door `rust/target/release/rl-core-cli.exe` sampai 100%.
5. Tandai `done` beserta hasil gate dan replay.

## Unit

Status: `open`, `claimed <sesi> <tanggal>`, `done`.

| Gelombang | Unit | Sumber Kotlin | Crate | Status |
| --- | --- | --- | --- | --- |
| 0 | workspace-jvm | `rust/rl-lyrics/src/jvm.rs` + `format_java_double` | `rl-jvm` | done 2026-11-27: cargo test 5/5, gate-checks lolos |
| 1 | lyrics-parse | `WindowsRichLyrics.parse` | `rl-lyrics` | done 2026-11-27: replay 297/297, gate-checks lolos (ADR-008) |
| 1 | lyrics-ttml | `WindowsRichLyrics.ttmlToEnhancedLrc`, `TtmlLyrics.jvm.kt` | `rl-lyrics` | done 2026-11-27: replay 297/297, gate-checks lolos (ADR-008) |
| 1 | lyrics-lrc-plain | `WindowsMusicRepository.parseLrc` | `rl-lyrics` | done 2026-11-27: replay 325/325, gate-checks lolos (ADR-008) |
| 1 | stream-index | `StreamIndex.kt` | `rl-core` | done 2026-11-27: replay 297/297, gate-checks lolos (ADR-008) |
| 1 | song-signature | `SongSignature.kt` | `rl-recognize` | done 2026-11-27: replay 297/297, gate-checks lolos (ADR-008) |
| 1 | playback-effects | `PlaybackEffects.kt` | `rl-core` | done 2026-11-27: replay 325/325, gate-checks lolos (ADR-008) |
| 1 | captions | `MusicVideoCaptions.kt` | `rl-media` | done 2026-11-27: replay 297/297, gate-checks lolos (ADR-008) |
| 1 | romanize | `WindowsRomanizer` (ICU4J + Kuromoji -> lindera) | `rl-lyrics` | done 2026-11-27: replay 345/345, gate-checks lolos (ADR-008) |
| 1 | player-color | `PlayerColorExtractor.kt`, `AmbientArtworkBackground` OKLab | `rl-core` | done 2026-11-27: replay 325/325, gate-checks lolos (ADR-008) |
| 1 | search-ranking | `SearchRanking.kt`, `RecordLabsContracts.kt` | `rl-core` | done 2026-11-27: replay 325/325, gate-checks lolos (ADR-008) |
| 2 | prefs | `WindowsPreferences`, `AppSettings` + migrator Registry/XML | `rl-store` | done 2026-11-27: unit tests & migrator lolos, gate-checks lolos |
| 2 | library-store | `WindowsLibraryStore`, `WindowsLibrarySnapshot` | `rl-store` | done 2026-11-27: replay 361/361, gate-checks lolos (ADR-008) |
| 2 | playlist-migration | `PlaylistMigration.kt` | `rl-store` | done 2026-11-27: replay 361/361, gate-checks lolos (ADR-008) |
| 2 | backup | `AppBackup.kt` | `rl-store` | done 2026-11-27: unit test round-trip .zip lolos, gate-checks lolos |
| 2 | local-library | `WindowsLocalMusicLibrary` (tag file -> lofty) | `rl-store` | done 2026-11-27: lofty + local_track_id test lolos, gate-checks lolos |
| 3 | ytm-parse | parser di `WindowsMusicRepository` (home, search, album, artist, playlist) | `rl-ytm` | done 2026-11-27: replay 427/427, gate-checks lolos (ADR-008) |
| 3 | lyrics-providers | respons Paxsenix, BetterLyrics, Musixmatch, KuGou, LRCLIB | `rl-lyrics` | done 2026-11-27: replay 427/427, gate-checks lolos (ADR-008) |
| 3 | lyrics-translate | `WindowsLyricsTranslator` | `rl-lyrics` | done 2026-11-27: replay 402/402, gate-checks lolos (ADR-008) |
| 3 | artwork | `WindowsAnimatedArtworkRepository`, `WindowsArtistLogoRepository` | `rl-ytm` | done 2026-11-27: replay 402/402, gate-checks lolos (ADR-008) |
| 3 | lastfm | `LastFmScrobbler` | `rl-social` | done 2026-11-27: replay 402/402, gate-checks lolos (ADR-008) |
| 3 | updater | `AppUpdater`, `AndroidUpdates` | `rl-update` | done 2026-11-27: replay 402/402, gate-checks lolos (ADR-008) |
| 4 | alignment | `AudioAlignment` (Opus) | `rl-media` | done 2026-11-27: replay 438/438, gate-checks lolos (ADR-008) |
| 4 | cipher | `cipher/*` (Deno -> `boa_engine`, ekstraksi fungsi & param URL) | `rl-stream` | done 2026-11-27: replay 461/461, Boa JS runtime & gate-checks lolos (ADR-008) |
| 4 | stream-resolve | `PLAYBACK_CLIENTS` race, audio/MV/caption selection, `MusicVideoStream` + `MusicVideoStreamServer` | `rl-stream` | done 2026-11-27: replay 461/461, unit tests & gate-checks lolos (ADR-008) |
| 4 | innertube | `WindowsMusicRepository` auth (`SAPISIDHASH`, `RotateCookies`, Scotty upload, browse/search/playlist client) | `rl-ytm` | done 2026-11-27: replay 461/461, unit tests & gate-checks lolos (ADR-008) |
| 4 | connect | `WindowsRecordLabsConnect`, `ConnectRelay` | `rl-connect` | done 2026-11-27: replay 471/471 (AES-256-GCM relay + LAN UDP/TCP protocol), gate-checks lolos (ADR-008) |
| 4 | listen-together | `WindowsListenTogetherClient`, `ListenTogetherAuth` | `rl-connect` | done 2026-11-27: replay 471/471 (Protobuf + HMAC-SHA256 build key), gate-checks lolos (ADR-008) |
| 4 | discord | `DiscordRichPresence` | `rl-social` | done 2026-11-27: replay 438/438, gate-checks lolos (ADR-008) |
| 4 | cache | `WindowsAudioCache`, `WindowsAudioProxy`, `OfflineDownloads` | `rl-cache` | done 2026-11-27: replay 438/438 + magic-byte sniffer, gate-checks lolos (ADR-008) |
| 5 | desktop-audio | `rl-media` (`symphonia 0.6` + `symphonia-opus` + `cpal 0.18` + WSOLA tempo/pitch DSP + overlapping crossfade + 16 kHz mic) | `rl-media` | done 2026-11-27: unit tests 13/13, `media self-test` ok (`48 kHz` Realtek WASAPI detected), replay 471/471 |
| 5 | desktop-os | `rl-platform` (WinRT SMTC/RFCOMM/`WH_KEYBOARD_LL`/DWM, Linux MPRIS+PiP ADR-010, macOS Now Playing, CDP/Firefox login) & `rl-media::video` | `rl-platform`, `rl-media` | done 2026-11-27: unit tests 12/12 (`rl-media` 15/15), `platform self-test` ok (Edge/Chrome/Brave + WinRT SMTC/RFCOMM), replay 471/471 |
| 5 | binding | `rl-uniffi` (`uniffi 0.33` + Kotlin `com.recordlabs.core` + Swift `RecordLabsCore` + skrip Android/iOS) | `rl-uniffi` | done 2026-11-27: binding Kotlin (84.5 KB) & Swift (55.8 KB) ter-generate, `rl-media --no-default-features` ok, test 123/123, replay 471/471 |
| 6 | ui-spike | Spike Iced 0.14 + WGSL: Pemutar (Liquid Glass + Ambient OKLab), Lirik, Home + ikon Record Labs baru | `rl-ui` | done 2026-11-27: unit tests 3/3 (workspace 126/126), `record-labs-spike.exe --self-test` ok (`512x512` PNG + `.ico` tertanam), replay 471/471 |
| 7 | ui-desktop | Full Desktop UI KMP-parity (`Main.kt`, `GlassUi.kt`, `LiquidGlass.kt`, `LiquidGlassDesktop.kt`, `SwipeToOpen.kt`, `PageScrollbar.kt`, `IosMenu.kt`, `SleepTimer.kt`, `PortraitPlayer.kt`, `PageTransition.kt`, `LyricsWaitIndicators.kt`, `FloatingLetterSpritesDesktop.kt`, `SpeedDial.kt`, `SettingsPages.kt`, `SongRecognitionUi.kt`, `PlaylistUi.kt`, `LibrarySearch.kt`, `LineIcons`/`Heroicons`, `Segoe UI`/`Selawik` + `Inter Display`) + packaging multi-OS | `rl-ui`, `desktop` | done 2026-12-01: KMP 1:1 paritas penuh — real GPU Liquid Glass blur (`liquid_glass_blur.wgsl` + `liquid_glass.wgsl` single rim tanpa ghosting & `kmp_child_transform`) & tanpa header black fade (`scrim_bar`), swipe-right-to-queue (`swipe_row.rs`), fokus Search Box & Space/shortcut typing guard (`is_typing_in_input`), shortcut `\`, 10-worker artwork + exponential retry & cover lokal, transisi blur-fade static->animated/MV & track crossfade, sidebar Playlists chip (`OpenLibraryPlaylists`), MV playback (`mv_stream.url_for`, `avc1` fallback, Opus chunked `AudioAlignment` sync lirik<->MV, icon-only draggable 3s auto-hide `TrackVersionPill`), "Lyrics from ***" anchor stabil hingga baris 1, klik-kanan context menu (`OpenContextMenuAtPointer`) lintas Home/Artist/Search/Library/Queue, halaman Artist (`=w1920` hero + logo `560x128`/`320x84` + Show all albums `VISITOR_DATA`/header/continuation lengkap), ikon `Sync`/`Refresh`/`Timer` paritas KMP, Search Lyrics 2-mode + 6-provider paralel + 12 LRU cache, Settings lengkap, `PageTransition`, dan `LibrarySearch`; workspace `--lib` `189/189` (`15` suite `--test-threads=1`; `rl-ui` `56/56`, `rl-ytm` `15/15`, `rl-stream` `8/8`), clippy `--lib` `0` warning / `fmt --check` bersih, `record-labs.exe` (`94,190,592 B`), `--self-test` ok (`512x512` icon, `liquidGlassShaderBytes: 6064`), portable zip `26.36 MB` (`27,636,969 B`), ADR-008 `0` non-test hits di `rl-ui/src`, replay `471/471` |

## Pertanyaan terbuka

- Helper .NET di Windows diganti panggilan WinRT langsung dari Rust?
- Pemutar Android/iOS tetap ExoPlayer/AVPlayer (rekomendasi)?
- Ambang "tampilan sama" untuk uji screenshot.
- Urutan platform untuk rilis pertama berbasis Rust (usul: Linux dulu, iOS terakhir).

## Di luar cakupan sekarang

- `rust-anything analyze` dan `bridge`: tidak membaca Kotlin, jadi tidak dipakai (ADR-003).
