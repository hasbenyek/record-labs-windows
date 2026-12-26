"""Generates parity test fixtures for Wave 4 Batch A (wave4a.jsonl)."""
import base64
import json
import math
import pathlib
import struct


def case(name: str, args: list[str], stdin_obj) -> str:
    assert len(name) <= 24, f"case name too long ({len(name)}): {name}"
    stdin = json.dumps(stdin_obj, ensure_ascii=False)
    return json.dumps({"name": name, "args": args, "stdin": stdin}, ensure_ascii=False)


def pcm_b64(samples: list[int]) -> str:
    raw = struct.pack(f"<{len(samples)}h", *samples)
    return base64.b64encode(raw).decode("ascii")


def synth_song(seconds: int, rate: int = 8000) -> list[int]:
    total = seconds * rate
    out: list[int] = []
    for i in range(total):
        t = i / rate
        f = 220.0 + ((i // 4000) % 7) * 110.0
        val = 0.5 * math.sin(2.0 * math.pi * f * t) + 0.25 * math.sin(2.0 * math.pi * (f * 1.5) * t)
        out.append(int(val * 24000.0))
    return out


def main() -> None:
    lines: list[str] = []

    # media align (4 cases)
    song16 = synth_song(16)
    lines.append(
        case(
            "align_shift_2s",
            ["media", "align"],
            {"songBase64": pcm_b64(song16), "videoBase64": pcm_b64([0] * (2 * 8000) + song16)},
        )
    )
    lines.append(
        case(
            "align_zero_off",
            ["media", "align"],
            {"songBase64": pcm_b64(song16), "videoBase64": pcm_b64(song16)},
        )
    )
    uncorr = [int(20000.0 * math.sin(2.0 * math.pi * (900.0 + (i % 97) * 3.0) * (i / 8000.0))) for i in range(16 * 8000)]
    lines.append(
        case(
            "align_noise_null",
            ["media", "align"],
            {"songBase64": pcm_b64(song16), "videoBase64": pcm_b64(uncorr)},
        )
    )
    lines.append(
        case(
            "align_too_short",
            ["media", "align"],
            {"songBase64": pcm_b64([0] * 4000), "videoBase64": pcm_b64([0] * 4000)},
        )
    )

    # social discord-payload (5 cases)
    lines.append(
        case(
            "disc_full",
            ["social", "discord-payload"],
            {
                "template": "{song.name} — {artist.name} ({album.name}) [{song.id}]",
                "id": "dQw4w9WgXcQ",
                "title": "Never Gonna Give You Up",
                "artist": "Rick Astley",
                "album": "Whenever You Need Somebody",
                "fitText": "  Hello\t  World  ",
                "fitMax": 128,
                "display": 1,
                "simple": False,
                "details": "Never Gonna Give You Up",
                "state": "Rick Astley",
                "largeImage": "https://img/cover.jpg",
                "largeText": "Whenever You Need Somebody",
                "buttonLabel": "Listen to my music",
                "buttonUrl": "https://music.youtube.com/watch?v=dQw4w9WgXcQ",
                "startMs": 1700000000000,
                "endMs": 1700000210000,
            },
        )
    )
    lines.append(
        case(
            "disc_simple_pad",
            ["social", "discord-payload"],
            {
                "template": "{artist.name} / {album.name}",
                "id": "",
                "title": "X",
                "artist": " ",
                "album": "",
                "fitText": "X",
                "fitMax": 128,
                "display": 2,
                "simple": True,
                "details": "X\u2800",
                "state": "Unknown Artist",
                "largeImage": None,
                "largeText": None,
                "buttonLabel": "Should Omitted",
                "buttonUrl": "https://example.com",
                "startMs": None,
                "endMs": None,
            },
        )
    )
    lines.append(
        case(
            "disc_truncate",
            ["social", "discord-payload"],
            {
                "template": "{song.name}",
                "id": "abc",
                "title": "Long",
                "artist": "Art",
                "album": "Alb",
                "fitText": ("Word " * 30).strip(),
                "fitMax": 32,
                "display": 0,
                "simple": False,
                "details": "Long",
                "state": "Art",
                "largeImage": "https://img/a.jpg",
                "largeText": None,
                "buttonLabel": None,
                "buttonUrl": None,
                "startMs": 1700000000000,
                "endMs": None,
            },
        )
    )
    lines.append(
        case(
            "disc_blank_fit",
            ["social", "discord-payload"],
            {
                "template": "{song.id}",
                "id": "id9",
                "title": "T",
                "artist": "A",
                "album": "B",
                "fitText": "   \n\t ",
                "fitMax": 128,
                "display": 1,
                "simple": False,
                "details": "TT",
                "state": "AA",
            },
        )
    )

    # cache helpers (3 cases)
    for name, url in [
        ("cache_eq_size", "https://lh3.googleusercontent.com/xyz=w60-h60-l90-rj"),
        ("cache_dash_size", "https://lh3.googleusercontent.com/xyz-w226-h226-rp"),
        ("cache_other", "https://example.com/cover.png?v=1"),
    ]:
        lines.append(case(name, ["cache", "helpers"], {"url": url}))

    out_path = pathlib.Path(__file__).parent / "wave4a.jsonl"
    out_path.write_text("\n".join(lines) + "\n", encoding="utf-8", newline="\n")
    print(f"Wrote {len(lines)} cases -> {out_path}")


if __name__ == "__main__":
    main()
