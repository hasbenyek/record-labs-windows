"""Generates parity test fixtures for Wave 4 Batch B (wave4b.jsonl)."""
import base64
import json
import pathlib
import struct


def case(name: str, args: list[str], stdin_obj) -> str:
    assert len(name) <= 24, f"case name too long ({len(name)}): {name}"
    stdin = json.dumps(stdin_obj, ensure_ascii=False)
    return json.dumps({"name": name, "args": args, "stdin": stdin}, ensure_ascii=False)


def mp4_box(tag: bytes, payload: bytes, ext64: bool = False) -> bytes:
    if ext64:
        size = 16 + len(payload)
        return struct.pack(">I", 1) + tag + struct.pack(">Q", size) + payload
    size = 8 + len(payload)
    return struct.pack(">I", size) + tag + payload


def build_sidx_v0(timescale: int, earliest: int, first_offset: int, entries: list[tuple[int, int, int]]) -> bytes:
    # version(1)=0, flags(3)=0, reference_ID(4)=1, timescale(4), earliest(4), first_offset(4), reserved(2), count(2)
    header = struct.pack(">BB3sIIIIHH", 0, 0, b"\x00\x00\x00", 1, timescale, earliest, first_offset, 0, len(entries))
    # Fix header pack: version(1), flags(3 bytes), ref_id(I), timescale(I), earliest(I), first_offset(I), reserved(H), count(H)
    header = b"\x00\x00\x00\x00" + struct.pack(">IIIIHH", 1, timescale, earliest, first_offset, 0, len(entries))
    body = b"".join(struct.pack(">III", ref_word, dur, 0) for ref_word, dur, _ in entries)
    return mp4_box(b"sidx", header + body)


def build_sidx_v1(timescale: int, earliest: int, first_offset: int, entries: list[tuple[int, int]]) -> bytes:
    header = b"\x01\x00\x00\x00" + struct.pack(">IIQQHH", 1, timescale, earliest, first_offset, 0, len(entries))
    body = b"".join(struct.pack(">III", ref_word, dur, 0) for ref_word, dur in entries)
    return mp4_box(b"sidx", header + body)


def main() -> None:
    lines: list[str] = []

    # --- 1. stream cipher-extract (8 cases) ---
    lines.append(case(
        "cipher_mod2025",
        ["stream", "cipher-extract"],
        {
            "playerJs": 'var Q="a}b}c".split("}");var jsUrl="https://www.youtube.com/s/player/9c249f6f/player_ias.vflset/en_US/base.js";var cfg={signatureTimestamp:20145,sts:19000};c&&(a=xy(48,decodeURIComponent(a)));f.get("n"))&&(b=nFn[2](a));',
            "knownHash": None,
            "signatureCipher": "s=abc%2B123&sp=sig&url=https%3A%2F%2Fexample.com%2Fvp%3Fn%3DoldVal%26itag%3D251",
            "sampleUrl": "https://cdn.example/videoplayback?n=abc%2Fdef&itag=251",
            "newN": "new+N/1",
        },
    ))
    lines.append(case(
        "cipher_apr26_backref",
        ["stream", "cipher-extract"],
        {
            "playerJs": '/* player_ias.vflset/en_US/deadbeef/base.js */ {sts:20333}; &&(z=hJ(17,decodeURIComponent(h.s))); a.get("n"))&&(x=badFn[0](y)); b.get("n"))&&(k=goodFn[1](k));',
            "knownHash": None,
            "signatureCipher": "s=SIG99&url=https%3A%2F%2Fexample.com%2Fp%3Fitag%3D140",
            "sampleUrl": "https://cdn.example/videoplayback?itag=251&n=nOld",
            "newN": "nNew_99",
        },
    ))
    lines.append(case(
        "cipher_classic_c",
        ["stream", "cipher-extract"],
        {
            "playerJs": 'c&&d.set("sig",encodeURIComponent(deob(a))); .get("n");if(m){var M=n.match(/x/);} (nn=String.fromCharCode(110));',
            "knownHash": None,
            "signatureCipher": "s=ZZ&sp=signature&url=https%3A%2F%2Fex.com%2F",
            "sampleUrl": "https://ex.com/?itag=140",
            "newN": "ignored",
        },
    ))
    lines.append(case(
        "cipher_classic_m_enh",
        ["stream", "cipher-extract"],
        {
            "playerJs": 'var z=0; m=sigFn(decodeURIComponent(h.s)); nTr=function(a){return "enhanced_except_123"};',
            "knownHash": None,
            "signatureCipher": "",
            "sampleUrl": "https://ex.com/?foo=1&n=tok",
            "newN": "tok2",
        },
    ))
    lines.append(case(
        "cipher_md5_utf16",
        ["stream", "cipher-extract"],
        {
            "playerJs": "var emoji='" + ("\U0001F3B5" * 200) + ("x" * 10500) + "';",
            "knownHash": None,
            "signatureCipher": "url=https%3A%2F%2Fonlyurl.example",
            "sampleUrl": "",
            "newN": "",
        },
    ))
    lines.append(case(
        "cipher_known_hash",
        ["stream", "cipher-extract"],
        {
            "playerJs": 'b&&c.set("s",encodeURIComponent(fnB(h))); c&&d.set("s",encodeURIComponent(fnC(h)));',
            "knownHash": "abcd1234",
            "signatureCipher": "s=1&url=https%3A%2F%2Fex.com%2Fv",
            "sampleUrl": "https://ex.com/v?n=x&n=y",
            "newN": "z",
        },
    ))
    lines.append(case(
        "cipher_pat2_cs",
        ["stream", "cipher-extract"],
        {
            "playerJs": 'if(c&&a.set("sig",encodeURIComponent(sFunc(x)))){}; "signatureTimestamp":"20456";',
            "knownHash": None,
            "signatureCipher": "s=val&sp=lsig&url=https%3A%2F%2Fex.com%2Fplayback%3Fa%3D1",
            "sampleUrl": "https://ex.com/playback?a=1&n=n1",
            "newN": "n2",
        },
    ))
    lines.append(case(
        "cipher_empty",
        ["stream", "cipher-extract"],
        {
            "playerJs": "",
            "knownHash": None,
            "signatureCipher": "",
            "sampleUrl": "",
            "newN": "",
        },
    ))

    # --- 2. stream mv-parse (6 cases) ---
    ftyp = mp4_box(b"ftyp", b"mp42" + b"\x00" * 4)
    moov = mp4_box(b"moov", b"\x01" * 16)
    sidx_v0 = build_sidx_v0(1000, 0, 0, [(400, 1500, 0), (500, 2000, 0), (600, 2500, 0)])
    head_v0 = ftyp + moov + sidx_v0
    start_off = len(head_v0)
    lines.append(case(
        "mv_v0_three_frags",
        ["stream", "mv-parse"],
        {
            "videoId": "mv1",
            "remoteUrl": "https://cdn.example/v1.mp4",
            "userAgent": "UA",
            "contentLength": start_off + 400 + 500 + 600,
            "headBase64": base64.b64encode(head_v0).decode("ascii"),
            "positionsMs": [0, 1499, 1500, 3499, 3500, 99999],
            "offsets": [0, start_off, start_off + 399, start_off + 400, start_off + 900, start_off + 1400],
        },
    ))

    sidx_v1 = build_sidx_v1(90000, 90000, 128, [(1000, 180000), (2000, 270000)])
    head_v1 = ftyp + moov + sidx_v1
    off_v1 = len(head_v1) + 128
    lines.append(case(
        "mv_v1_ext_ept",
        ["stream", "mv-parse"],
        {
            "videoId": "mv2",
            "remoteUrl": "https://cdn.example/v2.mp4",
            "userAgent": "UA",
            "contentLength": off_v1 + 3500,
            "headBase64": base64.b64encode(head_v1).decode("ascii"),
            "positionsMs": [0, 1000, 2999, 3000],
            "offsets": [off_v1, off_v1 + 999, off_v1 + 1000],
        },
    ))

    moov64 = mp4_box(b"moov", b"\x02" * 12, ext64=True)
    head_64 = ftyp + moov64 + build_sidx_v0(1000, 500, 0, [(300, 1000, 0), (400, 1000, 0)])
    lines.append(case(
        "mv_ext64_moov",
        ["stream", "mv-parse"],
        {
            "videoId": "mv64",
            "remoteUrl": "https://cdn.example/v64.mp4",
            "userAgent": "UA",
            "contentLength": len(head_64) + 1000,
            "headBase64": base64.b64encode(head_64).decode("ascii"),
            "positionsMs": [500, 1499, 1500],
            "offsets": [len(head_64), len(head_64) + 300],
        },
    ))

    sidx_reftype = build_sidx_v0(1000, 0, 0, [(0x80000400, 1500, 0)])
    lines.append(case(
        "mv_reftype_reject",
        ["stream", "mv-parse"],
        {
            "videoId": "badref",
            "remoteUrl": "https://cdn.example/bad.mp4",
            "userAgent": "UA",
            "contentLength": 10000,
            "headBase64": base64.b64encode(ftyp + moov + sidx_reftype).decode("ascii"),
            "positionsMs": [],
            "offsets": [],
        },
    ))

    lines.append(case(
        "mv_clen_too_small",
        ["stream", "mv-parse"],
        {
            "videoId": "badlen",
            "remoteUrl": "https://cdn.example/badlen.mp4",
            "userAgent": "UA",
            "contentLength": start_off + 900,  # last frag offset == start_off + 900 -> rejected (>= contentLength)
            "headBase64": base64.b64encode(head_v0).decode("ascii"),
            "positionsMs": [],
            "offsets": [],
        },
    ))

    lines.append(case(
        "mv_missing_sidx",
        ["stream", "mv-parse"],
        {
            "videoId": "nosidx",
            "remoteUrl": "https://cdn.example/no.mp4",
            "userAgent": "UA",
            "contentLength": 5000,
            "headBase64": base64.b64encode(ftyp + moov).decode("ascii"),
            "positionsMs": [],
            "offsets": [],
        },
    ))

    # --- 3. stream player-select (5 cases) ---
    player_desktop = {
        "videoDetails": {"videoId": "vid1", "lengthSeconds": "210"},
        "playerConfig": {"audioConfig": {"loudnessDb": -6.25}},
        "streamingData": {
            "adaptiveFormats": [
                {"mimeType": 'audio/mp4; codecs="mp4a.40.2"', "bitrate": 128000, "url": "https://cdn/aac128"},
                {"mimeType": 'audio/webm; codecs="opus"', "bitrate": 64000, "url": "https://cdn/opus64"},
                {"mimeType": 'audio/webm; codecs="opus"', "bitrate": 160000, "url": "https://cdn/opus160"},
            ]
        },
    }
    lines.append(case(
        "psel_desktop_high",
        ["stream", "player-select"],
        {"response": player_desktop, "videoId": "vid1", "isIos": False, "lowQuality": False, "userAgent": "WinUA"},
    ))
    lines.append(case(
        "psel_desktop_low_mis",
        ["stream", "player-select"],
        {
            "response": {
                "videoDetails": {"videoId": "differentId"},
                "playerConfig": {"audioConfig": {"perceptualLoudnessDb": -14.0}},
                "streamingData": player_desktop["streamingData"],
            },
            "videoId": "vid1",
            "isIos": False,
            "lowQuality": True,
            "userAgent": "WinUA",
        },
    ))
    lines.append(case(
        "psel_ios_aac_pref",
        ["stream", "player-select"],
        {
            "response": {
                "streamingData": {
                    "adaptiveFormats": [
                        {"mimeType": 'audio/webm; codecs="opus"', "bitrate": 256000, "url": "https://cdn/opus256"},
                        {"mimeType": 'audio/mp4; codecs="mp4a.40.5"', "bitrate": 96000, "url": "https://cdn/heaac"},
                        {"mimeType": 'audio/mp4; codecs="mp4a.40.2"', "bitrate": 64000, "url": "https://cdn/lc64"},
                        {"mimeType": 'audio/mp4; codecs="mp4a.40.2"', "bitrate": 128000, "url": "https://cdn/lc128"},
                    ]
                }
            },
            "videoId": "vid2",
            "isIos": True,
            "lowQuality": False,
            "userAgent": "iOSUA",
        },
    ))
    lines.append(case(
        "psel_mv_hdr_filter",
        ["stream", "player-select"],
        {
            "response": {
                "streamingData": {
                    "adaptiveFormats": [
                        {"mimeType": 'video/mp4; codecs="avc1.640028"', "width": 1920, "height": 800, "qualityLabel": "1080p", "contentLength": "5000000", "indexRange": {"start": "700", "end": "1400"}, "url": "https://v/1080"},
                        {"mimeType": 'video/mp4; codecs="av01.0.05M.08"', "width": 1280, "height": 720, "contentLength": "3000000", "indexRange": {"start": "700", "end": "1200"}, "url": "https://v/720av1"},
                        {"mimeType": 'video/mp4; codecs="av01.0.05M.08"', "width": 3840, "height": 2160, "qualityLabel": "2160p HDR", "contentLength": "9000000", "indexRange": {"start": "700", "end": "1400"}, "url": "https://v/hdr1"},
                        {"mimeType": 'video/mp4; codecs="avc1.640028"', "width": 3840, "height": 2160, "colorInfo": {"transferCharacteristics": "TRANSFER_CHARACTERISTICS_SMPTEST2084"}, "contentLength": "9000000", "indexRange": {"start": "700", "end": "1400"}, "url": "https://v/hdr2"},
                        {"mimeType": 'video/mp4; codecs="avc1.640028"', "width": 1920, "height": 1080, "contentLength": "9000000", "indexRange": {"start": "700", "end": "9999999"}, "url": "https://v/bigidx"},
                        {"mimeType": 'video/webm; codecs="vp9"', "width": 1920, "height": 1080, "contentLength": "4000000", "indexRange": {"start": "700", "end": "1400"}, "url": "https://v/vp9"},
                    ]
                }
            },
            "videoId": "mv_vid",
            "isIos": False,
            "lowQuality": False,
            "userAgent": "VisionUA",
        },
    ))
    lines.append(case(
        "psel_captions_dedup",
        ["stream", "player-select"],
        {
            "response": {
                "captions": {
                    "playerCaptionsTracklistRenderer": {
                        "captionTracks": [
                            {"baseUrl": "https://c/asr", "languageCode": "en", "kind": "asr", "name": {"simpleText": "English (auto)"}},
                            {"baseUrl": "ftp://c/bad", "languageCode": "fr", "name": {"simpleText": "French"}},
                            {"baseUrl": "https://c/en1", "languageCode": "en", "name": {"runs": [{"text": "English"}]}},
                            {"baseUrl": "https://c/en2", "languageCode": "en", "name": {"simpleText": "English"}},
                            {"baseUrl": "https://c/ja", "languageCode": "ja"},
                        ]
                    }
                }
            },
            "videoId": "cap_vid",
            "isIos": False,
            "lowQuality": False,
            "userAgent": "UA",
        },
    ))

    # --- 4. ytm auth (4 cases) ---
    lines.append(case(
        "auth_plain_401",
        ["ytm", "auth"],
        {
            "cookie": "PREF=f1=50000000; SAPISID=secret123; __Secure-1PAPISID=p1; SID=keep",
            "origin": "https://music.youtube.com",
            "timestampSec": 1700000000,
            "plain": True,
            "setCookies": [
                "SAPISID=newSecret; Path=/; HttpOnly",
                "PREF=gone; max-age=0; Path=/",
                "EMPTY=; Path=/",
                "HSID=hs99; Secure",
            ],
            "response": {"error": {"code": 401, "status": "UNAUTHENTICATED"}},
        },
    ))
    lines.append(case(
        "auth_multi_hash_403",
        ["ytm", "auth"],
        {
            "cookie": "SAPISID=s1; __Secure-1PAPISID=p1val; __Secure-3PAPISID=p3val",
            "origin": "https://www.youtube.com",
            "timestampSec": 1712345678,
            "plain": False,
            "setCookies": [],
            "response": {"error": {"code": "403"}},
        },
    ))
    lines.append(case(
        "auth_perm_denied",
        ["ytm", "auth"],
        {
            "cookie": "__Secure-3PAPISID=only3",
            "origin": "https://music.youtube.com",
            "timestampSec": 1700000010,
            "plain": False,
            "setCookies": ["SAPISID=added; Path=/"],
            "response": {"error": {"code": 200, "status": "PERMISSION_DENIED"}},
        },
    ))
    lines.append(case(
        "auth_ok_not_refused",
        ["ytm", "auth"],
        {
            "cookie": "A=1; B=two=eq",
            "origin": "https://music.youtube.com",
            "timestampSec": 1700000020,
            "plain": False,
            "setCookies": ["B=updated; Path=/", "NOEQ"],
            "response": {"error": {"code": 404, "status": "NOT_FOUND"}},
        },
    ))

    out_path = pathlib.Path(__file__).parent / "wave4b.jsonl"
    out_path.write_text("\n".join(lines) + "\n", encoding="utf-8", newline="\n")
    print(f"Wrote {len(lines)} cases -> {out_path}")


if __name__ == "__main__":
    main()
