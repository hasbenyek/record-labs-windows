"""Builds rust/inputs/song-signature.jsonl: cases for `rl-core-cli recognize signature`."""
import json
import math
import pathlib

SR = 16000


def chord(seconds: float) -> list[int]:
    n = int(SR * seconds)
    out = []
    for i in range(n):
        t = i / SR
        burst = 1.0 if ((i // 2048) % 3) == 1 else 0.05
        shift = (i // 6144) * 180.0
        s = (
            math.sin(2.0 * math.pi * (400.0 + shift) * t)
            + math.sin(2.0 * math.pi * (900.0 + shift) * t)
            + math.sin(2.0 * math.pi * (2100.0 + shift) * t)
            + math.sin(2.0 * math.pi * (4000.0 + shift) * t)
        )
        out.append(int(s * burst * 5000.0))
    return out


CASES = {
    "too-short": json.dumps({"samples": [0] * 127, "startSample": 0, "maxSeconds": 12.0}),
    "silence-1s": json.dumps({"samples": [0] * SR, "startSample": 0, "maxSeconds": 12.0}),
    "chord-3s": json.dumps({"samples": chord(3.0), "startSample": 0, "maxSeconds": 12.0}),
    "chord-offset-cap": json.dumps({"samples": chord(4.0), "startSample": 4096, "maxSeconds": 2.0}),
}


def main() -> None:
    out = pathlib.Path(__file__).with_name("song-signature.jsonl")
    with out.open("w", encoding="utf-8", newline="\n") as f:
        for name, body in CASES.items():
            assert len(f"ss-{name}") <= 24, name
            f.write(
                json.dumps({"name": f"ss-{name}", "args": ["recognize", "signature"], "stdin": body})
                + "\n"
            )
    print(f"{len(CASES)} cases -> {out}")


if __name__ == "__main__":
    main()
