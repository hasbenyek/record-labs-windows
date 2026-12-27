# Keputusan migrasi Record Labs ke Rust (ADR)

Nomor tidak pernah diubah. Keputusan yang berubah mendapat ADR baru yang menggantikan yang lama.

## ADR-001: Inti dulu, UI belakangan
Status: accepted (2026-11-18)
Context: Record Labs berisi ±73 ribu baris Kotlin di `:shared` dan ±11,5 ribu di `:innertube`, lima platform, dan UI Compose yang sangat kustom (liquid glass, shader ambient). Pemilik ingin seluruh app pindah ke Rust.
Decision: Logika non-UI dipindah ke Rust lebih dulu, unit per unit, dan dipakai di bawah UI Compose yang ada. UI dipindah sesudahnya.
Consequences: App tetap bisa dirilis di setiap tahap. Selama Tahap 1, desktop masih butuh JVM.

## ADR-002: Framework UI dipilih lewat spike
Status: accepted (2026-11-18)
Context: Belum ada framework UI Rust yang terbukti bisa meniru liquid glass dan shader ambient di lima platform.
Decision: Layar Pemutar, Lirik, dan Home dibangun ulang di dua kandidat (Skia langsung, Dioxus, Slint, Makepad), lalu diukur dengan skor diff screenshot, fps di MacBook Air 2019 dan Linux, CJK/IME, dan perkiraan usaha. Pilihan diambil dari hasilnya.
Consequences: Tidak ada kode UI Rust sebelum spike selesai.

## ADR-003: Paritas logika lewat CLI uji Kotlin
Status: accepted (2026-11-18)
Context: rust-anything tidak membaca Kotlin (Java hanya lewat `pom.xml` dan method `public static`), dan tidak menangani GUI/mobile.
Decision: Modul Gradle `:parity-harness` membangun `rl-core-cli`, CLI JVM yang memanggil fungsi `:shared` asli. Satu subperintah per unit, input lewat stdin, output JSON Lines di stdout. CLI ini direkam dengan `rust-anything app record`. Front door Rust (`rust/app`) meneruskan perintah yang belum di-port ke CLI Kotlin. Setiap unit harus lolos `gate` dan `app replay` 100%.
Consequences: Fungsi `internal` di `:shared` tidak bisa dipanggil dari harness. Fungsi seperti itu dibuat publik atau diuji lewat pemanggil publiknya.

## ADR-004: Binding produksi lewat UniFFI
Status: accepted (2026-11-18)
Context: Inti Rust harus dipanggil dari Kotlin/JVM (desktop, Android), Kotlin/Native (iOS), dan Swift (widget).
Decision: Crate Rust mengekspor API lewat UniFFI (Kotlin + Swift). Untuk KMP dipakai Gobley. Bridge JNI dari rust-anything hanya untuk pengujian, tidak dikirim ke pengguna.
Consequences: Tipe di batas API memakai tipe yang didukung UniFFI (record, enum, `Vec`, `String`, `i64`).

## ADR-005: Repo tujuan dan git
Status: accepted (2026-11-18)
Context: Kode tersebar di tiga repo (kmp, ios, macos) yang isinya sudah mulai berbeda.
Decision: `record-labs-kmp-latest` menjadi sumber kebenaran. Perbedaan dari repo iOS dan macOS digabung ke sini. Git hanya lokal, tidak di-push ke GitHub sampai pemilik memutuskan lain.
Consequences: Perbaikan yang perlu masuk ke build iOS/macOS sekarang dipasang juga ke repo masing-masing sampai penggabungan selesai.

## ADR-006: Standar kesamaan output
Status: accepted (2026-11-18)
Context: Output harness berupa JSON. Format angka dan escape string bisa berbeda antar pustaka JSON.
Decision: Output Rust harus sama byte per byte dengan output Kotlin: JSON Lines, satu objek per baris, urutan field sama dengan urutan properti data class Kotlin, `null` ditulis eksplisit. Teks tidak dinormalisasi.
Consequences: Kalau ada beda format yang memang disengaja, harus ada ADR baru dan persetujuan pemilik.

## ADR-007: Perilaku Unicode mengikuti JVM
Status: accepted (2026-11-18)
Context: Regex Java memperlakukan `\d`, `\s`, `\w`, dan `IGNORE_CASE` hanya untuk ASCII. `String.trim()` dan `Char.isWhitespace()` di Kotlin mengenali spasi Unicode. Indeks string dihitung per unit UTF-16.
Decision: Port meniru semantik JVM persis: kelas karakter ASCII ditulis eksplisit, `trim` memakai definisi whitespace Kotlin, dan indeks/panjang dihitung dalam unit UTF-16 di tempat hasilnya memengaruhi output.
Consequences: Setiap unit yang memakai regex wajib punya kasus rekaman dengan teks non-ASCII (lirik Jepang/Korea, spasi Unicode, emoji).

## ADR-008: Unit disambungkan manual, gate dijalankan per pemeriksaan
Status: accepted (2026-11-18)
Context: `rust-anything app wire` dan `gate` membaca manifest `rust-anything.json` yang hanya dibuat `bridge`, dan `bridge` tidak menerima Kotlin.
Decision: Crate unit (`rust/rl-*`) adalah crate Rust biasa. Glue ditulis tangan di `rust/app/src/units/<unit>.rs` dan didaftarkan di `units/mod.rs`, lengkap dengan kill switch `RUST_ANYTHING_UNIT_<NAME>=original`. `app wire` tidak dijalankan lagi di repo ini. Pengganti `gate`: `cargo fmt --check`, `cargo clippy --all-targets -D warnings`, `cargo test`, tanpa `unsafe`/`unimplemented!`/`todo!`, `unwrap`/`expect`/`panic!` hanya dengan komentar `INFALLIBLE`, panjang port paling banyak 3x kode Kotlin, dan `rust-anything app replay . --build rust/app/target/release/rl-core-cli.exe` 100%.
Consequences: Glue yang tidak menangani argumen tertentu mengembalikan `None`, dan Kotlin yang menjawab. Pesan error milik harness sendiri (perintah tidak dikenal, exit 2) tetap di Kotlin, karena itu bagian alat uji, bukan logika app. Jadi fallback rate tidak akan pernah 0, dan `app lift` tidak dipakai. Hasil akhirnya crate yang dipanggil app lewat UniFFI (ADR-004), bukan binary CLI.

## ADR-009: Desktop UI memakai Iced + WGSL, Android/iOS memakai shell native via UniFFI
Status: accepted (2026-11-27) — supersedes ADR-002 for Desktop
Context: Pemilik meminta rewrite ke Pure Rust agar desktop (Windows, semua distro Linux, macOS) berjalan jauh lebih ringan tanpa JVM, JavaFX, .NET helper, atau libVLC audio, sekaligus tetap memanfaatkan core Rust di Android dan iOS dengan UX yang disesuaikan untuk tiap platform.
Decision:
1. Desktop UI dibangun di Pure Rust menggunakan `Iced` (`wgpu` + shader WGSL kustom untuk Liquid Glass dan Ambient OKLab + `cosmic-text` + software fallback `tiny-skia`), divalidasi lewat UI spike 3 layar (Player, Lyrics, Home).
2. Semua logika inti non-UI berada di workspace Cargo (`rust/crates/rl-*`) dan diekspos ke Android (Compose + Media3 ExoPlayer + Widget + WebView poToken) serta iOS (`record-labs-ios-latest` Swift/Compose + AVPlayer + WidgetKit + Apple Liquid Glass) lewat UniFFI (ADR-004) agar setiap platform mempertahankan UX terbaiknya.
Consequences: Desktop tidak lagi bergantung pada JVM/Compose setelah Fase 5 selesai; core crates wajib menjaga batas API kompatibel UniFFI.

## ADR-010: Kontrak Stabilitas Floating Lyrics PiP di Linux (Debian & RedHat)
Status: accepted (2026-11-27)
Context: Di Linux, perilaku PiP berbeda antara keluarga Debian/Ubuntu/Pop!_OS/COSMIC dan Fedora/RHEL (compositor Wayland, XWayland transparency, pointer grab AWT/X11, dan vsync saat window utama di-minimize). Versi KMP saat ini sudah stabil di kedua keluarga distro tersebut.
Decision: Implementasi Floating Lyrics PiP di `rl-platform`/`rl-ui` wajib mempertahankan seluruh kontrak stabilitas dari `LinuxLyricsOverlay.kt`, `FloatingLyrics.kt`, `LinuxX11Window.kt`, dan `LinuxMinimizedWindow.kt`:
1. Wayland dengan `zwlr_layer_shell_v1` (COSMIC, KDE, sway, Hyprland): layer surface `LAYER_TOP`, `keyboard_interactivity = 0`, namespace `record-labs-lyrics`, `wl_surface.frame` pacing, geometri multi-monitor via `zxdg_output_v1`, dan deteksi otomatis koordinat drag.
2. X11 / XWayland tanpa layer-shell (GNOME, dll.): `_NET_WM_MOVERESIZE` untuk drag/resize, pemulihan visual ARGB 32-bit saat pindah monitor/scale, serta mode opaque `#121214` di COSMIC XWayland untuk menghindari bug transparansi hitam.
3. Keluarga RedHat/Fedora (`isRedHatFamily`): lindungi performa saat transisi PiP (mode visual ringan/lite jika diperlukan) dan pastikan window utama yang di-minimize tidak memicu stall vsync 1 Hz pada renderer PiP.
Consequences: Setiap perubahan pada window PiP Linux wajib diuji di container/VM keluarga Debian dan Fedora sebelum dirilis.

## ADR-011: Engine Audio Pure Rust, Decoder Video Minimal, dan API OS Langsung
Status: accepted (2026-11-27)
Context: Build desktop KMP 0.1.9 membengkak menjadi 587 MB karena JDK (154 MB), JavaFX dead code (118 MB), helper .NET 8 (95 MB), libVLC (88 MB), dan Deno/yt-dlp (130+ MB), serta memiliki inkonsistensi pitch-shift antara Windows dan Linux/macOS.
Decision:
1. Pemutaran audio desktop dipindah ke Pure Rust (`symphonia` dengan magic-byte container sniffing + `cpal` + DSP tempo/pitch independen + normalisasi loudness + crossfade) di `rl-media`.
2. Decoder video/animated artwork menggunakan decoder minimal (HW-accel OS / FFmpeg decode-only) ke tekstur GPU dengan memory guard.
3. Helper .NET di Windows dihapus dan digantikan panggilan langsung lewat crate `windows` (WinRT SMTC dengan metadata+artwork, `WH_KEYBOARD_LL` media keys, WinRT Bluetooth RFCOMM `8d865bce-0b1f-4ee0-a85d-81d53b6f70a2`, DWM dark titlebar). Linux memakai `mpris-server`/`zbus` + `x11rb`/`smithay-client-toolkit`; macOS memakai `objc2` (`MPNowPlayingInfoCenter` + `MPRemoteCommandCenter` + menu bar native).
4. Solver cipher/`n`-param YouTube memakai `rquickjs` tertanam (menggantikan Deno); `yt-dlp` hanya fallback opsional.
5. Startup pertama menyertakan migrator otomatis untuk membaca Java Preferences (Windows Registry `HKCU\Software\JavaSoft\Prefs\com\recordlabs\desktop\*` dan `~/.java/.userPrefs` / `$HOME/AppData/Local/RecordLabs` di Linux) dan `library_snapshot.json` agar data pengguna lama terbaca tanpa kehilangan apa pun.
Consequences: Android dan iOS tetap menggunakan ExoPlayer dan AVPlayer untuk pemutaran audio/video native.

## ADR-012: Struktur Workspace Cargo dan Crate Bersama `rl-jvm`
Status: accepted (2026-11-27)
Context: Helper semantik JVM/UTF-16 (`jvm.rs`) dibutuhkan oleh banyak crate (`rl-lyrics`, `rl-media`, `rl-core`, `rl-store`), bukan hanya `rl-lyrics`.
Decision: `rust/` diubah menjadi Cargo Workspace (`rust/Cargo.toml`) dengan anggota `crates/rl-jvm`, `rl-lyrics`, `crates/rl-core`, `crates/rl-media`, `crates/rl-recognize`, dst., serta `app/` (front door paritas) dan `desktop/` (binary aplikasi). `rl-lyrics` me-re-export `pub use rl_jvm as jvm;` untuk menjaga kompatibilitas internal.
Consequences: Binary front door paritas dikompilasi ke `rust/target/release/rl-core-cli.exe`.

## ADR-013: Milestone Bertahap v0.9-alpha ke v1.0 Penuh
Status: accepted (2026-11-27)
Context: Rewrite seluruh ~66 ribu baris Kotlin desktop + UI + native shell sekaligus berisiko menunda umpan balik pengguna.
Decision: Pengiriman dibagi menjadi dua milestone setelah Fase 0-3 (core crates + audio/platform):
1. **v0.9-alpha**: Browse (Home, Search, Library + migrator data lama), Login Google (CDP/Firefox SQLite), Pure Rust Audio + DSP, Lirik + romanisasi/terjemahan, kontrol media OS (SMTC/MPRIS/Now Playing), dan Settings inti.
2. **v1.0 penuh**: Connect LAN/Relay/Bluetooth, Listen Together, Music Video + Opus alignment, Animated Artwork, Song Recognition, Floating Lyrics PiP (dengan kontrak ADR-010), Discord/Last.fm, Auto-Updater, serta binding UniFFI produksi untuk Android & iOS.
Consequences: Setiap milestone dapat diuji dan dijalankan penuh di Windows, Linux, dan macOS.
