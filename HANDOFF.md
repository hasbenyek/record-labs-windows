# Handoff

Terakhir diperbarui: 2026-12-01.

## Posisi sekarang

- **Gelombang 1, 2, 3 & Gelombang 4 (Batch A + B + C) selesai 100%**:
  - **Gelombang 1**: `rl-jvm`, `rl-lyrics` (`lyrics-parse`, `lyrics-ttml`, `lyrics-lrc-plain`, `romanize`), `rl-core` (`stream-index`, `playback-effects`, `player-color`, `search-ranking`), `rl-media` (`captions`), `rl-recognize` (`song-signature`).
  - **Gelombang 2 (`rl-store`)**: `prefs` (+ migrator Registry Windows `HKCU\Software\JavaSoft\Prefs` & `~/.java/.userPrefs` XML + `installId`), `library-store` (`WindowsLibrarySnapshot`, `mostPlayed`, `mergeRemote`, `SearchHistoryStore`), `playlist-migration`, `backup` (`.zip` v1 manifest), dan `local-library` (`lofty` + SHA-256 `local:` ID).
  - **Gelombang 3 (`rl-lyrics`, `rl-ytm`, `rl-social`, `rl-update`)**: `lyrics-translate` (`rl-lyrics::translate`), `lyrics-providers` (`rl-lyrics::providers`: Paxsenix, BetterLyrics, Musixmatch, KuGou, LRCLIB), `ytm-parse` (`rl-ytm`: home, search, album/artist/playlist catalog, counterpart), `artwork` (`rl-ytm::artwork` + `rl-ytm::artist_logo`), `lastfm` (`rl-social::lastfm`), dan `updater` (`rl-update`: GitHub Releases Desktop Win/Linux/macOS `.dmg` + Android `.apk`).
  - **Gelombang 4 Batch A**: `alignment` (`rl-media::alignment`: 16-band log-FFT + Viterbi DP + EBML WebM block extractor), `discord` (`rl-social::discord`: Rich Presence activity + Windows Named Pipe / Unix/Flatpak/Snap IPC), dan `cache` (`rl-cache`: prefetch cache, eviction, 1 MB ranged downloader, loopback range proxy, offline artwork cache, magic-byte container sniffer).
  - **Gelombang 4 Batch B**: `rl-ytm` (`auth` + `client`: RFC 3174 SHA-1, `SAPISIDHASH` 1P/3P, `RotateCookies`, Scotty resumable upload) dan `rl-stream` (`cipher` extractor + `boa_engine 0.21` JS worker, `MusicVideoStream` + 160 MiB LRU `MusicVideoStreamServer`, `PLAYBACK_CLIENTS` stream race + `yt-dlp` fallback).
  - **Gelombang 4 Batch C (`rl-connect`)**: `connect` LAN UDP `45922` / TCP `45923` JSON v3 (`fingerprint`, `stable_device_order`, `parse_playback_state`, `owner_wins`, `packet_dedup_key`, `LanConnectEngine`), `ConnectRelay` (`tungstenite` WS + `AES-256-GCM` + GZIP + room AAD + outbox), dan `ListenTogether` (Protobuf wire codec + gzip envelope + `X-RecordLabs-Auth` HMAC-SHA256 lewat XOR-masked `build.rs`).
- **Gelombang 5 Batch A (`rl-media` Pure Rust Desktop Audio Engine) selesai 100%**:
  - `rl-media::decoder`: `HttpRangeMediaSource` (4 MiB chunked `ureq` range cache), magic-byte container sniffing (`rl-cache`), `symphonia 0.6.1` + `symphonia-opus 0.1.3` decoding + seeking + `decode_audio_to_8khz_mono`.
  - `rl-media::dsp`: `TempoPitchDsp` (WSOLA time-stretch `0.5..=2.0` + linear stereo resampler `-12..=+12` semitones) + loudness normalization (`rl-core`) + soft-clipping knee (`0.95`).
  - `rl-media::microphone`: `PcmCollector` (RMS/peak meter + 16 kHz mono downsample + `amplify_quiet_samples` AGC hingga `24x`) & `DesktopMicrophone` (`cpal` + auto-switch silent device `1.2 s`).
  - `rl-media::player`: `AudioPlayer` dengan `cpal 0.18` (`try_lock` ring buffer), true overlapping dual-deck equal-power crossfade, dan `rl-core-cli media self-test`.
- **Gelombang 5 Batch B (`rl-media::video` + `rl-platform` Desktop OS) selesai 100%**:
  - `rl-media::video`: `VideoMemoryGuard` (cap 4 frame / 32 MiB), `compute_video_sync_action` (paritas `MusicVideoDecoder.kt`), `FfmpegVideoDecoder` decode-only ke RGBA + `generate_test_rgba_frame`.
  - `rl-platform`: `env` (`parse_os_release`, `detect_linux_pip_contract` ADR-010 Debian/RedHat/COSMIC, `recommend_mac_light_visuals`), `login` (`split_desktop_exec`, `parse_desktop_entry`, `discover_browsers`, Chromium CDP & Firefox arg builder, `CdpClient`), `linux_os` (MPRIS2 + PiP geometry clamp), `macos_os` (`MacNowPlayingTracker` + `MacDesktopConfig`), dan `windows_os` (WinRT `SystemMediaTransportControls` bridge, `RfcommServiceId` probe, `WH_KEYBOARD_LL` media keys + 180 ms debouncer, DWM dark titlebar, `WindowsKeepAwake`).
  - `rl-core-cli platform self-test` terverifikasi `ok: true` di Windows (`winrtRfcommServiceId`, `smtcStatus: "published"`, deteksi Edge/Chrome/Brave).
- **Gelombang 5 Batch C (`rl-uniffi` Android & iOS UniFFI bindings) selesai 100%**:
  - `rl-media` dipisah fitur `desktop-audio` (default aktif di desktop; `--no-default-features` kompilasi lean tanpa `cpal`/`symphonia` untuk mobile).
  - `rust/crates/rl-uniffi`: 24 `#[uniffi::export]` API lintas `rl-lyrics`, `rl-core`, `rl-recognize`, `rl-media`, `rl-ytm`, `rl-stream`, `rl-connect`, `rl-cache`, `rl-social`, `rl-store`, dan `rl-update` dengan binding ter-generate ke `rust/bindings/kotlin/com/recordlabs/core/rl_uniffi.kt` (Kotlin) dan `rust/bindings/swift/` (`RecordLabsCore.swift`, `RecordLabsCoreFFI.h`, `RecordLabsCoreFFI.modulemap`), serta skrip `rust/scripts/build-android-uniffi.ps1` & `build-ios-xcframework.sh`.
- **Gelombang 6 (`rl-ui` Iced 0.14 + WGSL UI Spike & Ikon Baru Record Labs) selesai 100%**:
  - Aset ikon app baru Record Labs di `rust/assets/icons/` (`record-labs-icon.png` 512x512 safe-padded 6% `73,307 B`, `record-labs-icon.ico` 7-entry 16..256 `49,259 B`, `icon_1024x1024.png` `179,076 B`, `hicolor/{64,128,256,512}/record-labs.png`) + tertanam otomatis via `winresource` di `record-labs-spike.exe`, `rl-core-cli.exe`, dan `record-labs.exe` (`32x32` ExtractAssociatedIcon) serta `window_icon()` Iced.
  - `rust/crates/rl-ui`: shader WGSL kustom `ambient_oklab.wgsl` (16-RBF OKLab drift) & `liquid_glass.wgsl` (SDF lens + specular rim), spike 3 layar interaktif (`Home`, `Player`, `Lyrics` + Mini Player + audio synth/tempo/pitch + romanisasi), serta `record-labs-spike.exe --self-test` (`ok: true`).
- **Gelombang 7 (`ui-desktop`: Full KMP-parity Pure Rust Desktop App `record-labs.exe` + Multi-OS Packaging) selesai 100%**:
  - `rust/crates/rl-ui/src/` (`icons.rs`, `theme.rs`, `shaders.rs`, `shaders/{ambient_oklab,liquid_glass,liquid_glass_blur}.wgsl`, `swipe_row.rs`, `app/{mod.rs,runtime.rs,state.rs,chrome.rs,lyrics_canvas.rs,modals.rs,views_browse.rs,views_player.rs,views_profile.rs}`) + vendored `rust/vendor/iced_wgpu` + bundled fonts (`Segoe UI` / `Selawik` + `InterDisplay`) & UI icon assets + `rust/desktop/` (`record-labs.exe`, `94,190,592 B`, `rl-core-cli.exe`, `60,392,448 B`): paritas 1:1 KMP mencakup GPU Liquid Glass (`liquid_glass_blur.wgsl` 2-pass Gaussian blur + `liquid_glass.wgsl`), tanpa header black fade (`scrim_bar`), swipe-right-to-queue (`swipe_row.rs`), fokus Search Box + Space/shortcut typing guard (`is_typing_in_input`) + shortcut `\`, 10-worker artwork + retry eksponensial & cover lokal, transisi blur-fade static->animated/MV & crossfade ganti lagu, tombol sidebar kiri bawah Download ke Playlists (`OpenLibraryPlaylists`), halaman Artist (`=w1920` hero + logo `560x128`/`320x84` + Show all albums `VISITOR_DATA`/header/continuation lengkap), klik-kanan context menu (`OpenContextMenuAtPointer`) lintas Home/Artist/Search/Library/Queue, Music Video playback (`srv.url_for`, `avc1` fallback, chunked Opus `AudioAlignment` sync lirik<->MV, toggle icon-only `MusicNote`/`Movie` draggable + 3s auto-hide), anchor `"Lyrics from ***"` diam hingga baris aktif >= 1, ikon `Sync`/`Refresh`/`Timer` paritas KMP, Search Lyrics 2-mode + 6-provider + 12 LRU cache, Settings lengkap, `PageTransition`, dan `LibrarySearch`.
  - Multi-OS packaging di `rust/packaging/`: `windows/build-portable-zip.ps1` (menghasilkan `rust/dist/RecordLabs-0.2.0-rust-windows-x64-portable.zip`, **26.36 MB** / `27,636,969 B`, dengan dukungan `-SignPfx`/`-SignThumbprint`/`-SelfSignedDev`), `windows/sign-windows.ps1` & `windows/SIGNING.md`, `windows/record-labs.wxs`, `linux/*`, dan `macos/*`.
  - Verifikasi akhir: `record-labs.exe --self-test` (`"ok": true`, `libraryTabs: 7`, `settingsSections: 10`, `ambientShaderBytes: 3925`, `liquidGlassShaderBytes: 6064`), `ADR-008` non-test issues `0` di `rl-ui/src/`.
- **Replay front door**: **471/471 (100%)**, fallback rate **45.9%** (216/471 kasus trap perintah tidak dikenal; seluruh 255 kasus Rust dijawab langsung secara byte-identik).
- **Unit test workspace (`--lib`)**: **189/189 lulus** (`15` suite dengan `--test-threads=1`: `rl-ui` `56/56`, `rl-ytm` `15/15`, `rl-stream` `8/8`, `rl-store` `12/12`, `0` warning Clippy `--lib`, `rustfmt --check` bersih).

## Cara Menjalankan Langsung di Windows PowerShell (Tanpa Install)

```powershell
& "Z:\Record Labs Source Code\record-labs-kmp-latest\rust\target\release\record-labs.exe"
```

Atau headless self-test:

```powershell
& "Z:\Record Labs Source Code\record-labs-kmp-latest\rust\target\release\record-labs.exe" --self-test
```

## Perintah

```powershell
$env:PATH = "$env:USERPROFILE\.cargo\bin;$env:PATH"
.\gradlew.bat :parity-harness:installDist
.\gradlew.bat --stop   # bebaskan memori Gradle daemon sebelum spawn JVM di Windows
python rust/inputs/build_all_inputs.py
rust-anything app record . --name rl-core-cli --inputs rust/inputs/all.jsonl '--' java -Xmx512m -cp "Z:/Record Labs Source Code/record-labs-kmp-latest/parity-harness/build/install/rl-core-cli/lib/*" com.recordlabs.parity.MainKt
cargo build --manifest-path rust/Cargo.toml --release -p rl-core-cli
rust-anything app replay . --build rust/target/release/rl-core-cli.exe
cargo fmt --manifest-path rust/Cargo.toml --all -- --check
cargo clippy --manifest-path rust/Cargo.toml --workspace --all-targets -- -D warnings
cargo test --manifest-path rust/Cargo.toml --workspace
```
