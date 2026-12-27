"""Builds rust/inputs/lyrics-romanize.jsonl: cases for romanize, romanize-words, and hans-hant."""
import json
import pathlib

ROMANIZE_CASES = {
    "latin-only": "Hello world 123",
    "empty": "",
    "ja-test": "咳き込める重圧と",
    "ja-common": "君の名は。ありがとう！",
    "ja-sokuon": "怒って待っている",
    "ja-katakana": "コンサートとパーティー",
    "ko-basic": "사랑해 너를",
    "zh-basic": "后来 我爱你",
    "ru-basic": "привет мир",
    "el-basic": "Καλημέρα κόσμε",
    "mixed": "Hello 夢を見ていた world",
}

WORD_CASES = {
    "ja-test": "咳き込める重圧と",
    "ja-sokuon": "怒って待っている",
    "ko-basic": "사랑해 너를",
    "zh-basic": "后来 我爱你",
    "ru-basic": "привет мир",
    "latin-only": "Just English",
}

HANS_HANT_CASES = {
    "basic": "后来 发现 音乐 梦想",
    "already-trad": "後來 發現 音樂",
    "latin": "Hello 123",
}


def main() -> None:
    out = pathlib.Path(__file__).with_name("lyrics-romanize.jsonl")
    total = 0
    with out.open("w", encoding="utf-8", newline="\n") as f:
        for name, text in ROMANIZE_CASES.items():
            assert len(f"rm-{name}") <= 24, name
            f.write(json.dumps({"name": f"rm-{name}", "args": ["lyrics", "romanize"], "stdin": text}, ensure_ascii=False) + "\n")
            total += 1
        for name, text in WORD_CASES.items():
            assert len(f"rw-{name}") <= 24, name
            f.write(json.dumps({"name": f"rw-{name}", "args": ["lyrics", "romanize-words"], "stdin": text}, ensure_ascii=False) + "\n")
            total += 1
        for name, text in HANS_HANT_CASES.items():
            assert len(f"hh-{name}") <= 24, name
            f.write(json.dumps({"name": f"hh-{name}", "args": ["lyrics", "hans-hant"], "stdin": text}, ensure_ascii=False) + "\n")
            total += 1
    print(f"{total} cases -> {out}")


if __name__ == "__main__":
    main()
