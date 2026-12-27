# Glosarium

| Istilah di Kotlin | Arti | Nama di Rust |
| --- | --- | --- |
| `RichLyricLine` | Satu baris lirik: waktu mulai, teks, kata bertimer, penyanyi (agent), penanda vokal latar | `rl_lyrics::RichLyricLine` |
| `TimedLyricWord` | Satu kata bertimer di lirik kata per kata (start, end, ada spasi setelahnya) | `rl_lyrics::TimedLyricWord` |
| eLRC / enhanced LRC | LRC dengan timer per kata: `<mm:ss.xx>kata` di dalam baris, atau baris `<kata:start:end\|...>` sesudahnya | modul `rl_lyrics::rich` |
| agent (`v1`, `v2`) | Penyanyi di lirik duet/multi-person | field `agent` |
| background / `{bg}` | Vokal latar, ditampilkan sebagai baris terpisah | field `is_background` |
| TTML | Format lirik Apple Music (XML), diubah ke eLRC sebelum diparse | `rl_lyrics::ttml` |
| `StreamIndex` | Pembuat playlist HLS v7 byte-range dari MP4 `sidx` box | `rl_core::stream_index` |
| `MusicVideoCaptionCue` | Satu baris subtitle video musik YouTube (`json3`, `srv3`, legacy XML) | `rl_media::captions::MusicVideoCaptionCue` |
| `SongSignature` | Sidik jari akustik biner kompatibel Shazam (16 kHz, 2048-pt FFT, CRC-32) | `rl_recognize::SongSignature` |
| Semantik JVM | Helper `trim`, `lines`, `toDoubleOrNull`, `indexOf` UTF-16, `format_java_double` | `rl_jvm` |
| `RomanWord` | Kata non-Latin dengan rentang UTF-16 `[start, end)` dan bacaan Latin | `rl_lyrics::RomanWord` |
