"""Builds rust/inputs/lyrics-plain.jsonl: cases for `rl-core-cli lyrics plain`."""
import json
import pathlib

CASES = {
    "standard": "[ar:Artist]\n[ti:Song]\n[00:01.00]First\n[01:02.50]Second\n[02:03.125]Third",
    "missing-colon": "[10.5]No colon uses whole\n[abc]Non numeric\n[:05.0]Empty min",
    "blank-and-crlf": "\r\n[00:01.00]  \r\n[00:02.00]\u3000Trimmed\u00a0\r[00:03.00]After CR\nno brackets",
    "empty": "",
}


def main() -> None:
    out = pathlib.Path(__file__).with_name("lyrics-plain.jsonl")
    with out.open("w", encoding="utf-8", newline="\n") as f:
        for name, body in CASES.items():
            assert len(f"pl-{name}") <= 24, name
            f.write(
                json.dumps(
                    {"name": f"pl-{name}", "args": ["lyrics", "plain"], "stdin": body},
                    ensure_ascii=False,
                )
                + "\n"
            )
    print(f"{len(CASES)} cases -> {out}")


if __name__ == "__main__":
    main()
