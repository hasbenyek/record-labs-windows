"""Merges all unit input JSONL files into rust/inputs/all.jsonl."""
import pathlib

FILES = [
    "lyrics-parse.jsonl",
    "lyrics-ttml.jsonl",
    "lyrics-plain.jsonl",
    "lyrics-romanize.jsonl",
    "stream-sidx.jsonl",
    "captions-parse.jsonl",
    "song-signature.jsonl",
    "effects-volume.jsonl",
    "color-vibrant.jsonl",
    "search-rank.jsonl",
    "store.jsonl",
    "wave3a.jsonl",
    "wave3b.jsonl",
    "wave4a.jsonl",
    "wave4b.jsonl",
    "wave4c.jsonl",
]


def main() -> None:
    root = pathlib.Path(__file__).parent
    out = root / "all.jsonl"
    total = 0
    with out.open("w", encoding="utf-8", newline="\n") as dst:
        for name in FILES:
            src = root / name
            lines = [line for line in src.read_text(encoding="utf-8").split("\n") if line]
            total += len(lines)
            for line in lines:
                dst.write(line + "\n")
    print(f"Merged {total} cases -> {out}")


if __name__ == "__main__":
    main()
