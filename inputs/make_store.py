"""Builds rust/inputs/store.jsonl: Wave 2 `rl-store` parity cases."""
import json
import pathlib


def t(tid: str, title: str, artist: str = "Artist", album: str = "", duration_ms: int = 0) -> dict:
    return {
        "id": tid,
        "title": title,
        "artist": artist,
        "album": album,
        "durationMs": duration_ms,
    }


SNAPSHOT = {
    "listenedTracks": [
        {"track": t("a", "Song A"), "totalPlayTimeMs": 50000, "lastListenedMs": 2000},
        {"track": t("b", "Song B"), "totalPlayTimeMs": 90000, "lastListenedMs": 1000},
        {"track": t("c", "Song C"), "totalPlayTimeMs": 90000, "lastListenedMs": 3000},
        {"track": t("z", "Zero"), "totalPlayTimeMs": 0, "lastListenedMs": 9999},
    ],
    "listenEvents": [
        {"trackId": "a", "atMs": 5000, "playTimeMs": 40000},
        {"trackId": "b", "atMs": 1500, "playTimeMs": 60000},
        {"trackId": "c", "atMs": 4000, "playTimeMs": 30000},
        {"trackId": "c", "atMs": 6000, "playTimeMs": 10000},
    ],
}

MERGE_CURRENT = {
    "liked": [t("old1", "Old Liked")],
    "playlists": [
        {"name": "Local Only", "tracks": [t("l1", "L1")], "browseId": None},
        {
            "name": "Keep Legacy",
            "tracks": [t("k1", "K1")],
            "browseId": "VLmissing_keep",
            "keepLocal": True,
        },
        {
            "name": "Keep Empty",
            "tracks": [],
            "browseId": "VLempty_keep",
            "keepLocal": True,
        },
        {
            "name": "Recent Grace",
            "tracks": [t("g1", "G1")],
            "browseId": "VLgrace",
            "linkedAtMs": 950_000,
            "seenOnAccount": False,
        },
        {
            "name": "Deleted Remote",
            "tracks": [t("d1", "D1")],
            "browseId": "VLdeleted",
            "linkedAtMs": 100_000,
            "seenOnAccount": True,
        },
        {
            "name": "Shared PL",
            "tracks": [t("s_local", "S Local")],
            "browseId": "VLshared",
            "description": "Local desc",
            "privacy": "UNLISTED",
            "pinned": True,
        },
    ],
}

CASES = [
    ("st-mp-all", ["store", "most-played"], json.dumps({"snapshot": SNAPSHOT, "limit": 10, "sinceMs": None})),
    ("st-mp-window", ["store", "most-played"], json.dumps({"snapshot": SNAPSHOT, "limit": 2, "sinceMs": 2000})),
    (
        "st-merge-complete",
        ["store", "library-merge"],
        json.dumps(
            {
                "current": MERGE_CURRENT,
                "liked": [t("rem1", "Remote 1"), t("old1", "Old Liked")],
                "playlists": [
                    {"name": "Liked Music", "browseId": "VLLM", "tracks": [t("x", "X")]},
                    {
                        "name": "Shared PL Renamed",
                        "browseId": "VLshared",
                        "tracks": [t("s_rem", "S Rem"), t("s_local", "S Local")],
                        "description": "Remote desc",
                        "privacy": "PUBLIC",
                    },
                ],
                "complete": True,
                "nowMs": 1_000_000,
            }
        ),
    ),
    (
        "st-merge-partial",
        ["store", "library-merge"],
        json.dumps(
            {
                "current": MERGE_CURRENT,
                "liked": [],
                "playlists": [],
                "complete": False,
                "nowMs": 1_000_000,
            }
        ),
    ),
    ("st-svc-spotify", ["store", "migration-service"], "https://open.spotify.com/playlist/abc"),
    ("st-svc-apple", ["store", "migration-service"], "  https://music.apple.com/us/playlist/xyz "),
    ("st-svc-deezer", ["store", "migration-service"], "https://link.deezer.com/s/123"),
    ("st-svc-yt", ["store", "migration-service"], "https://music.youtube.com/playlist?list=PL1"),
    ("st-svc-other-url", ["store", "migration-service"], "https://tidal.com/playlist/1"),
    ("st-svc-pasted", ["store", "migration-service"], "Daft Punk - One More Time"),
    (
        "st-pasted-mixed",
        ["store", "migration-pasted"],
        "1. Daft Punk - Around the World\n2) Nujabes — Feather\n• Creep by Radiohead\nJust Title\n\n",
    ),
    ("st-pasted-empty", ["store", "migration-pasted"], "   \n\t\n"),
    (
        "st-export-text",
        ["store", "migration-export"],
        json.dumps(
            {
                "mode": "text",
                "name": "Roadtrip",
                "tracks": [
                    t("v1", "Song 1", "Artist 1"),
                    t("v2", "No Artist", ""),
                ],
                "link": "https://music.youtube.com/playlist?list=PL1",
                "extension": "txt",
            }
        ),
    ),
    (
        "st-export-csv",
        ["store", "migration-export"],
        json.dumps(
            {
                "mode": "csv",
                "name": 'Mix, "2026"',
                "tracks": [
                    t("v1", 'Hello, "World"', "YouTube Music", "Alb\n1", 125_500),
                    t("v2", "Plain", "Real Artist", "Alb2", 0),
                ],
                "link": None,
                "extension": "csv",
            }
        ),
    ),
    (
        "st-export-fname",
        ["store", "migration-export"],
        json.dumps(
            {
                "mode": "filename",
                "name": "  A/B:C*D?\"E\"<F>|G\\H\n" + ("x" * 100),
                "tracks": [],
                "link": None,
                "extension": "csv",
            }
        ),
    ),
    (
        "st-export-fname-blank",
        ["store", "migration-export"],
        json.dumps(
            {
                "mode": "filename",
                "name": "///:::",
                "tracks": [],
                "link": None,
                "extension": "txt",
            }
        ),
    ),
]


def main() -> None:
    out = pathlib.Path(__file__).with_name("store.jsonl")
    with out.open("w", encoding="utf-8", newline="\n") as f:
        for name, args, stdin in CASES:
            assert len(name) <= 24, name
            f.write(json.dumps({"name": name, "args": args, "stdin": stdin}, ensure_ascii=False) + "\n")
    print(f"{len(CASES)} cases -> {out}")


if __name__ == "__main__":
    main()
