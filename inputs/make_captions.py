"""Builds rust/inputs/captions-parse.jsonl: cases for `rl-core-cli captions parse`."""
import json
import pathlib

CASES = {
    "json3-basic": json.dumps(
        {
            "events": [
                {"tStartMs": 2000, "dDurationMs": 1500, "segs": [{"utf8": "second"}]},
                {"tStartMs": 500, "dDurationMs": 1000, "segs": [{"utf8": "<b>first</b>\n&amp;"}]},
                {"tStartMs": 4000, "dDurationMs": 0, "segs": [{"utf8": "zero dur"}]},
                {"tStartMs": 5000, "dDurationMs": 1000, "segs": [{"utf8": "   "}]},
            ]
        }
    ),
    "srv3-basic": (
        '<timedtext format="3"><body>'
        '<p t="1000" d="2500">Hello<br/>world &lt;3</p>'
        '<p t="500" d="1000"><s ac="255">early</s> &#x1F3B5; &#999999999999;</p>'
        '<p t="3000" d="1000">&#xD800; &#x110000; &#65;</p>'
        "</body></timedtext>"
    ),
    "legacy-double-esc": (
        "<transcript>"
        '<text start="1.5" dur="2.0">&amp;lt;font&amp;gt;I &amp;lt;3 music&lt;br/&gt;  line 2  </text>'
        '<text start="0.5" dur="0.75">日本語 &amp;apos;ok&amp;apos; &amp;nbsp;!</text>'
        "</transcript>"
    ),
    "empty": "",
    "invalid-json": "{broken",
}


def main() -> None:
    out = pathlib.Path(__file__).with_name("captions-parse.jsonl")
    with out.open("w", encoding="utf-8", newline="\n") as f:
        for name, body in CASES.items():
            assert len(f"cp-{name}") <= 24, name
            f.write(
                json.dumps(
                    {"name": f"cp-{name}", "args": ["captions", "parse"], "stdin": body},
                    ensure_ascii=False,
                )
                + "\n"
            )
    print(f"{len(CASES)} cases -> {out}")


if __name__ == "__main__":
    main()
