"""Generates parity test fixtures for Wave 3 Batch A (wave3a.jsonl)."""
import json
import pathlib


def case(name: str, args: list[str], stdin_obj) -> str:
    assert len(name) <= 24, f"case name too long ({len(name)}): {name}"
    stdin = json.dumps(stdin_obj, ensure_ascii=False)
    return json.dumps({"name": name, "args": args, "stdin": stdin}, ensure_ascii=False)


def main() -> None:
    lines: list[str] = []

    # lyrics translate-casual (6 cases)
    casual_cases = [
        ("tr_cas_id_start", "Saya akan menunggu Anda. Anda tidak tahu, saya yakin.", "id"),
        ("tr_cas_quote", "\"Saya tidak bisa!\" ('Anda' bilang)... tidak?", "ms-MY"),
        ("tr_cas_hyphen", "Tidak-tidak saja, sayapku tidak sakit, andai saya bisa", "id-ID"),
        ("tr_cas_en_noop", "Saya akan menunggu Anda selamanya", "en"),
        ("tr_cas_mid_caps", "Kalau Anda mau, Saya juga bisa", "id"),
        ("tr_cas_ellipsis", "Entahlah… Saya rasa tidak.", "ms"),
    ]
    for name, text, target in casual_cases:
        lines.append(case(name, ["lyrics", "translate-casual"], {"text": text, "target": target}))

    # lyrics translate-meta (5 cases)
    lines.append(
        case(
            "tr_meta_iw_he",
            ["lyrics", "translate-meta"],
            {
                "detected": "iw",
                "target": "he-IL",
                "lines": ["Shalom", "Don't stop"],
                "entity": "Don&#39;t say &quot;hi&#34;",
                "escape": "a\tb\nc\\d",
            },
        )
    )
    lines.append(
        case(
            "tr_meta_in_id",
            ["lyrics", "translate-meta"],
            {
                "detected": "in",
                "target": "id",
                "lines": ["Baris satu", "Baris dua"],
                "entity": "Plain text",
                "escape": "single",
            },
        )
    )
    lines.append(
        case(
            "tr_meta_zh_diff",
            ["lyrics", "translate-meta"],
            {
                "detected": "zh-CN",
                "target": "zh-TW",
                "lines": [f"Line {i}" for i in range(45)],
                "entity": "&quot;Quote&quot;",
                "escape": "\n\t\\",
            },
        )
    )
    lines.append(
        case(
            "tr_meta_utf16_batch",
            ["lyrics", "translate-meta"],
            {
                "detected": "jv",
                "target": "jw",
                "lines": ["🎵" * 1500, "🎵" * 1500, "end"],
                "entity": "a&#39;b",
                "escape": "foo\nbar",
            },
        )
    )
    lines.append(
        case(
            "tr_meta_null_det",
            ["lyrics", "translate-meta"],
            {
                "detected": None,
                "target": "en",
                "lines": [],
                "entity": "",
                "escape": "",
            },
        )
    )

    # social lastfm-sign (4 cases)
    lines.append(
        case(
            "lfm_sign_std",
            ["social", "lastfm-sign"],
            {
                "params": {"method": "track.updateNowPlaying", "artist": "NewJeans", "track": "Ditto", "api_key": "k1"},
                "secret": "sec123",
            },
        )
    )
    lines.append(
        case(
            "lfm_sign_utf8",
            ["social", "lastfm-sign"],
            {
                "params": {"track": "夜に駆ける", "artist": "YOASOBI", "sk": "sess_99"},
                "secret": "秘密鍵",
            },
        )
    )
    lines.append(
        case(
            "lfm_sign_empty",
            ["social", "lastfm-sign"],
            {"params": {}, "secret": ""},
        )
    )
    lines.append(
        case(
            "lfm_sign_bracket",
            ["social", "lastfm-sign"],
            {
                "params": {"artist[0]": "A", "track[0]": "B", "timestamp[0]": "1700000000", "api_key": "k"},
                "secret": "s",
            },
        )
    )

    # social lastfm-error (5 cases)
    for name, payload in [
        ("lfm_err_9", {"error": 9, "message": "Invalid session key"}),
        ("lfm_err_4", {"error": 4, "message": "Authentication Failed"}),
        ("lfm_err_29", {"error": 29, "message": "Rate limit"}),
        ("lfm_err_custom", {"error": 77, "message": "   "}),
        ("lfm_err_none", {"session": {"name": "u", "key": "k"}}),
    ]:
        lines.append(case(name, ["social", "lastfm-error"], payload))

    # social lastfm-params (4 cases)
    for name, payload in [
        ("lfm_prm_now", {"title": "Super Shy", "artist": "NewJeans", "album": "Get Up", "durationSec": 154, "timestampSec": None}),
        ("lfm_prm_scrobble", {"title": "Song", "artist": "Artist", "album": "Album", "durationSec": 210, "timestampSec": 1700000123}),
        ("lfm_prm_blank_art", {"title": "Demo", "artist": "   ", "album": "  ", "durationSec": 0, "timestampSec": 1700000999}),
        ("lfm_prm_zero_dur", {"title": "Intro", "artist": "Band", "album": "EP", "durationSec": -5, "timestampSec": None}),
    ]:
        lines.append(case(name, ["social", "lastfm-params"], payload))

    # update version (6 cases)
    for name, payload in [
        ("upd_v_newer", {"a": "v0.1.10", "b": "0.1.9", "fileName": "RecordLabs-0.1.10.msi"}),
        ("upd_v_equal", {"a": "V1.2", "b": "1.2.0", "fileName": "RecordLabs-1.2.0-beta.1.AppImage.part"}),
        ("upd_v_pre", {"a": "0.2.0-rc1+build9", "b": "0.2.0", "fileName": "RecordLabs-0.2.0.deb.sha256"}),
        ("upd_v_android_c", {"a": "1.9.9.c", "b": "1.9.9", "fileName": "RecordLabs-1.9.9.rpm"}),
        ("upd_v_bad_file", {"a": "vV2.0.1", "b": "1.9.9", "fileName": "other-1.0.msi"}),
        ("upd_v_invalid", {"a": "bad.version", "b": "1.0.0", "fileName": "RecordLabs-1.0.0.exe"}),
    ]:
        lines.append(case(name, ["update", "version"], payload))

    # artwork normalize (6 cases)
    for name, payload in [
        (
            "art_n_taylor",
            {
                "title": "All Too Well (10 Minute Version) (Taylor's Version) (Official Lyric Video)",
                "artist": "Taylor Swift",
                "album": "Red (Taylor's Version)",
                "streams": "",
                "expected": "All Too Well (10 Minute Version) (Taylor's Version)",
                "actual": "All Too Well (10 Minute Version) (Taylor’s Version)",
            },
        ),
        (
            "art_n_live_fail",
            {
                "title": "Someone Like You (Live Edition) - Official Audio",
                "artist": "Simon & Garfunkel",
                "album": "",
                "streams": "Bridge Over Troubled Water",
                "expected": "Someone Like You (Live)",
                "actual": "Someone Like You",
            },
        ),
        (
            "art_n_subset_ok",
            {
                "title": "Love Story (Deluxe Edition) [Official Music Video]",
                "artist": "ＡＢＣ & Co.",
                "album": "Fearless",
                "streams": "",
                "expected": "Love Story",
                "actual": "Love Story Piano",
            },
        ),
        (
            "art_n_subset_no",
            {
                "title": "Home",
                "artist": "BTS (방탄소년단)",
                "album": "Map of the Soul",
                "streams": "",
                "expected": "Home",
                "actual": "Home Sweet Long Remix Extra Words",
            },
        ),
        (
            "art_n_acappella",
            {
                "title": "Track (Acappella) [HD]",
                "artist": "Artist feat. Guest",
                "album": "",
                "streams": "",
                "expected": "Track (A Cappella Version)",
                "actual": "Track (Acappella)",
            },
        ),
        (
            "art_n_blank",
            {
                "title": "   ",
                "artist": "",
                "album": "",
                "streams": "",
                "expected": "",
                "actual": "x",
            },
        ),
    ]:
        lines.append(case(name, ["artwork", "normalize"], payload))

    # artwork hls (5 cases)
    master_1 = "\n".join([
        "#EXTM3U",
        "#EXT-X-STREAM-INF:BANDWIDTH=9000000,RESOLUTION=2160x2160,CODECS=\"avc1.640033\"",
        "too_big.m3u8",
        "#EXT-X-STREAM-INF:BANDWIDTH=3500000,RESOLUTION=1080x1080,CODECS=\"avc1.640028\"",
        "best_1080_first.m3u8",
        "#EXT-X-STREAM-INF:BANDWIDTH=3500000,RESOLUTION=1080x1080,CODECS=\"avc1.640028\"",
        "best_1080_second.m3u8",
        "#EXT-X-STREAM-INF:BANDWIDTH=4500000,RESOLUTION=720x1280,CODECS=\"avc1.64001f\"",
        "lower_720.m3u8",
        "#EXT-X-STREAM-INF:BANDWIDTH=5000000,RESOLUTION=1080x1080,CODECS=\"hvc1.1.6.L120.90\"",
        "hevc_ignored.m3u8",
    ])
    media_1 = "#EXTM3U\n#EXT-X-MAP:URI=\"init.mp4?token=1\"\n#EXTINF:4.5,\nseg1.mp4\n#EXTINF:3.5,\nseg2.mp4\n"
    media_2 = "#EXTM3U\n#EXTINF:2.0,\nseg1.mp4?x=2\n#EXTINF:3.0,\nseg2.m4s\n"
    lines.append(
        case(
            "art_hls_tie",
            ["artwork", "hls"],
            {"master": master_1, "media": media_1, "url": "https://mvod.itunes.apple.com/clip.m3u8"},
        )
    )
    lines.append(
        case(
            "art_hls_seg",
            ["artwork", "hls"],
            {"master": "#EXTM3U\n#EXT-X-STREAM-INF:RESOLUTION=1080x1080,CODECS=\"hvc1\"\nh.m3u8", "media": media_2, "url": "HTTPS://is1-ssl.mzstatic.com/a.mp4"},
        )
    )
    lines.append(
        case(
            "art_hls_http",
            ["artwork", "hls"],
            {"master": "", "media": "", "url": "http://mvod.itunes.apple.com/clip.mp4"},
        )
    )
    lines.append(
        case(
            "art_hls_badhost",
            ["artwork", "hls"],
            {"master": "", "media": "", "url": "https://apple.com.attacker.net/clip.mp4"},
        )
    )
    lines.append(
        case(
            "art_hls_bw",
            ["artwork", "hls"],
            {
                "master": "#EXTM3U\n#EXT-X-STREAM-INF:AVERAGE-BANDWIDTH=1000,RESOLUTION=720x720,CODECS=\"avc1.42\"\na.m3u8\n#EXT-X-STREAM-INF:BANDWIDTH=2000,RESOLUTION=720x720,CODECS=\"avc1.42\"\nb.m3u8",
                "media": "#EXTM3U\n#EXTINF:10,\nvideo.MP4",
                "url": "https://cdn.apple.com/v.mp4",
            },
        )
    )

    out_path = pathlib.Path(__file__).parent / "wave3a.jsonl"
    out_path.write_text("\n".join(lines) + "\n", encoding="utf-8", newline="\n")
    print(f"Wrote {len(lines)} cases -> {out_path}")


if __name__ == "__main__":
    main()
