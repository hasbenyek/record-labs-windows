"""Builds rust/inputs/lyrics-ttml.jsonl: cases for `rl-core-cli lyrics ttml`."""
import json
import pathlib

CASES = {
    "basic-apple": (
        '<tt xmlns="http://www.w3.org/ns/ttml" xmlns:ttm="http://www.w3.org/ns/ttml#metadata">'
        "<body><div>"
        '<p begin="00:10.00" end="00:12.00" ttm:agent="v1">'
        '<span begin="00:10.00" end="00:10.50">hello</span> '
        '<span begin="00:10.50" end="00:11.20">world</span>'
        '<span ttm:role="x-bg"><span begin="00:11.20" end="00:11.80">(yeah)</span></span>'
        "</p></div></body></tt>"
    ),
    "bg-paragraph": (
        '<tt xmlns="http://www.w3.org/ns/ttml" xmlns:ttm="http://www.w3.org/ns/ttml#metadata">'
        '<body><div><p begin="5.5s" ttm:role="x-bg">'
        '<span begin="5500ms" end="6000ms">ooh</span> <span begin="6000ms" end="6500ms">la</span>'
        "</p></div></body></tt>"
    ),
    "exclude-trans-roman": (
        '<tt xmlns="http://www.w3.org/ns/ttml" xmlns:ttm="http://www.w3.org/ns/ttml#metadata">'
        '<body><div><p begin="1:02.5" ttm:agent="#v2">'
        '<span begin="62.5" end="63.0">君</span><span begin="63.0" end="64.0">の名は</span>'
        '<span ttm:role="x-translation">Your Name</span>'
        '<span ttm:role="x-roman">Kimi no Na wa</span>'
        "</p></div></body></tt>"
    ),
    "hms-and-nested-spans": (
        '<tt xmlns="http://www.w3.org/ns/ttml" xmlns:ttm="http://www.w3.org/ns/ttml#metadata">'
        '<body><div><p begin="01:02:03.450">'
        '<span begin="0" end="0"><span begin="3723.45" end="3724.0">deep</span></span>'
        "</p></div></body></tt>"
    ),
    "no-words-plain-p": (
        '<tt xmlns="http://www.w3.org/ns/ttml"><body><div>'
        '<p begin="00:04.00" end="00:08.00">  plain\n\tparagraph  </p>'
        '<p begin="00:00.00">zero start skipped</p>'
        "</div></body></tt>"
    ),
    "unicode-whitespace": (
        '<tt xmlns="http://www.w3.org/ns/ttml" xmlns:ttm="http://www.w3.org/ns/ttml#metadata">'
        "<body><div>"
        '<p begin="1.0s">\u3000<span begin="1.0s" end="1.5s">사랑해</span>\u00a0'
        '<span begin="1.5s" end="2.2s">🎵</span></p>'
        "</div></body></tt>"
    ),
    "nested-bg-no-span": (
        '<tt xmlns="http://www.w3.org/ns/ttml" xmlns:ttm="http://www.w3.org/ns/ttml#metadata">'
        '<body><div><p begin="10s">'
        'Lead line <span ttm:role="x-bg" begin="12s">(echo)</span>'
        "</p></div></body></tt>"
    ),
    "malformed-xml": "<tt><body><p begin='1s'>unclosed",
    "empty": "",
}


def main() -> None:
    out = pathlib.Path(__file__).with_name("lyrics-ttml.jsonl")
    with out.open("w", encoding="utf-8", newline="\n") as f:
        for name, xml in CASES.items():
            assert len(f"lt-{name}") <= 24, name
            f.write(
                json.dumps(
                    {"name": f"lt-{name}", "args": ["lyrics", "ttml"], "stdin": xml},
                    ensure_ascii=False,
                )
                + "\n"
            )
    print(f"{len(CASES)} cases -> {out}")


if __name__ == "__main__":
    main()
