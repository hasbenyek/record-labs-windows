"""Builds rust/inputs/effects-volume.jsonl: cases for `rl-core-cli effects volume`."""
import json
import pathlib


def req(**kw) -> str:
    return json.dumps(kw)


CASES = {
    "norm-6db": req(userVolume=1.0, normalizeVolume=True, loudnessDb=6.0, crossfadeSeconds=0, fadingIn=False, positionMs=0, durationMs=180000),
    "norm-neg-ignored": req(userVolume=0.8, normalizeVolume=True, loudnessDb=-5.0, crossfadeSeconds=0, fadingIn=False, positionMs=0, durationMs=180000),
    "norm-clamp-18db": req(userVolume=1.0, normalizeVolume=True, loudnessDb=30.0, crossfadeSeconds=0, fadingIn=False, positionMs=0, durationMs=180000),
    "norm-null": req(userVolume=0.75, normalizeVolume=True, loudnessDb=None, crossfadeSeconds=0, fadingIn=False, positionMs=0, durationMs=180000),
    "fade-in-mid": req(userVolume=1.0, normalizeVolume=False, loudnessDb=None, crossfadeSeconds=6, fadingIn=True, positionMs=3000, durationMs=180000),
    "fade-in-done": req(userVolume=1.0, normalizeVolume=False, loudnessDb=None, crossfadeSeconds=6, fadingIn=True, positionMs=6000, durationMs=180000),
    "fade-out-end": req(userVolume=0.9, normalizeVolume=False, loudnessDb=None, crossfadeSeconds=6, fadingIn=False, positionMs=177000, durationMs=180000),
    "short-song-cap": req(userVolume=1.0, normalizeVolume=False, loudnessDb=None, crossfadeSeconds=10, fadingIn=True, positionMs=1500, durationMs=9000),
    "combined": req(userVolume=0.85, normalizeVolume=True, loudnessDb=4.5, crossfadeSeconds=8, fadingIn=True, positionMs=2000, durationMs=120000),
}


def main() -> None:
    out = pathlib.Path(__file__).with_name("effects-volume.jsonl")
    with out.open("w", encoding="utf-8", newline="\n") as f:
        for name, body in CASES.items():
            assert len(f"ef-{name}") <= 24, name
            f.write(json.dumps({"name": f"ef-{name}", "args": ["effects", "volume"], "stdin": body}) + "\n")
    print(f"{len(CASES)} cases -> {out}")


if __name__ == "__main__":
    main()
