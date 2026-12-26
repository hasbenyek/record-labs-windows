"""Builds rust/inputs/search-rank.jsonl: cases for `rl-core-cli search rank`."""
import json
import pathlib

TRACKS = [
    {"id": "t1", "title": "Cafeteria", "artist": "Alpha"},
    {"id": "t2", "title": "Café", "artist": "Beta"},
    {"id": "t3", "title": "Cafe", "artist": "Beta"},
    {"id": "t2", "title": "Café", "artist": "Beta"},
    {"id": "t4", "title": "10:36", "artist": "Beabadoobee"},
    {"id": "t5", "title": "Night Drive", "artist": "Gamma"},
    {"id": "t6", "title": "君の名は。", "artist": "RADWIMPS"},
]

CASES = {
    "accent-dedup": json.dumps({"query": "cafe", "tracks": TRACKS}, ensure_ascii=False),
    "artist-title": json.dumps({"query": "beabadoobee 10 36", "tracks": TRACKS}, ensure_ascii=False),
    "partial-words": json.dumps({"query": "drive gamma", "tracks": TRACKS}, ensure_ascii=False),
    "prefix-match": json.dumps({"query": "night", "tracks": TRACKS}, ensure_ascii=False),
    "cjk-punct": json.dumps({"query": "君の名は", "tracks": TRACKS}, ensure_ascii=False),
    "empty-query": json.dumps({"query": "  ", "tracks": TRACKS}, ensure_ascii=False),
}


def main() -> None:
    out = pathlib.Path(__file__).with_name("search-rank.jsonl")
    with out.open("w", encoding="utf-8", newline="\n") as f:
        for name, body in CASES.items():
            assert len(f"sr-{name}") <= 24, name
            f.write(
                json.dumps(
                    {"name": f"sr-{name}", "args": ["search", "rank"], "stdin": body},
                    ensure_ascii=False,
                )
                + "\n"
            )
    print(f"{len(CASES)} cases -> {out}")


if __name__ == "__main__":
    main()
