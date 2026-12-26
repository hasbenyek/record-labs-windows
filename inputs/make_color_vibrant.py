"""Builds rust/inputs/color-vibrant.jsonl: cases for `rl-core-cli color vibrant`."""
import json
import pathlib

N = 48 * 48


def solid(rgb: int) -> str:
    return json.dumps({"pixels": [rgb] * N})


def gray_with_accent(accent_rgb: int, count: int) -> str:
    pixels = [0x808080] * (N - count) + [accent_rgb] * count
    return json.dumps({"pixels": pixels})


def split_red_blue() -> str:
    # Half bright blue, half dark muted red -> tests neighbor bin smoothing + selection.
    pixels = [0x1040E0] * (N // 2) + [0x902020] * (N // 2)
    return json.dumps({"pixels": pixels})


CASES = {
    "monochrome": solid(0x808080),
    "near-white": solid(0xFCFCFC),
    "near-black": solid(0x101010),
    "vivid-red": solid(0xE02030),
    "vivid-green": solid(0x20D050),
    "vivid-blue": solid(0x1040E0),
    "small-accent-pass": gray_with_accent(0xFF8800, 80),
    "tiny-accent-fail": gray_with_accent(0xFF8800, 10),
    "split-blue-red": split_red_blue(),
}


def main() -> None:
    out = pathlib.Path(__file__).with_name("color-vibrant.jsonl")
    with out.open("w", encoding="utf-8", newline="\n") as f:
        for name, body in CASES.items():
            assert len(f"cv-{name}") <= 24, name
            f.write(json.dumps({"name": f"cv-{name}", "args": ["color", "vibrant"], "stdin": body}) + "\n")
    print(f"{len(CASES)} cases -> {out}")


if __name__ == "__main__":
    main()
