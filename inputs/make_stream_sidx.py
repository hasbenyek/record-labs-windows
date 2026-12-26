"""Builds rust/inputs/stream-sidx.jsonl: cases for `rl-core-cli stream sidx`."""
import base64
import json
import pathlib
import struct


def make_sidx_v0(timescale: int, first_offset: int, entries: list[tuple[int, int]]) -> bytes:
    box_size = 32 + len(entries) * 12
    buf = bytearray()
    buf += struct.pack(">I4sIIIIHH", box_size, b"sidx", 0, 1, timescale, 0, first_offset, 0)
    # Wait: >I4sIIIIHH has 1+1+1+1+1+1+1+1 = 8 fields: box_size, sidx, v/flags, ref_id, timescale, earliest, first_offset, reserved?
    # Let's pack explicitly matching ISO 14496-12!
    buf = bytearray()
    buf += struct.pack(">I", box_size)
    buf += b"sidx"
    buf += struct.pack(">I", 0)  # version=0, flags=0
    buf += struct.pack(">I", 1)  # reference_ID
    buf += struct.pack(">I", timescale)
    buf += struct.pack(">I", 0)  # earliest_presentation_time
    buf += struct.pack(">I", first_offset)
    buf += struct.pack(">H", 0)  # reserved
    buf += struct.pack(">H", len(entries))
    for ref_size, dur in entries:
        buf += struct.pack(">III", ref_size, dur, 0)
    return bytes(buf)


def make_sidx_v1(timescale: int, first_offset: int, entries: list[tuple[int, int]]) -> bytes:
    box_size = 40 + len(entries) * 12
    buf = bytearray()
    buf += struct.pack(">I", box_size)
    buf += b"sidx"
    buf += struct.pack(">I", 0x01000000)  # version=1, flags=0
    buf += struct.pack(">I", 2)  # reference_ID
    buf += struct.pack(">I", timescale)
    buf += struct.pack(">Q", 0)  # earliest_presentation_time
    buf += struct.pack(">Q", first_offset)
    buf += struct.pack(">H", 0)
    buf += struct.pack(">H", len(entries))
    for ref_size, dur in entries:
        buf += struct.pack(">III", ref_size, dur, 0)
    return bytes(buf)


def req(url: str, init_end: int, index_start: int, raw: bytes) -> str:
    return json.dumps(
        {
            "url": url,
            "initEnd": init_end,
            "indexStart": index_start,
            "sidxBase64": base64.b64encode(raw).decode("ascii"),
        }
    )


CASES = {
    "v0-multi": req("https://cdn.example.com/a.m4a?x=1", 700, 701, make_sidx_v0(1000, 0, [(500, 2500), (600, 2505), (700, 500)])),
    "v1-offset": req("https://cdn.example.com/v1.m4a", 1023, 1024, make_sidx_v1(48000, 128, [(12000, 240000), (14000, 48001)])),
    "two-level-reject": req("https://cdn.example.com/a.m4a", 700, 701, make_sidx_v0(1000, 0, [(0x80000100, 1000)])),
    "zero-timescale": req("https://cdn.example.com/a.m4a", 700, 701, make_sidx_v0(0, 0, [(500, 1000)])),
    "zero-length": req("https://cdn.example.com/a.m4a", 700, 701, make_sidx_v0(1000, 0, [(0, 1000)])),
    "bad-init-end": req("https://cdn.example.com/a.m4a", 0, 1, make_sidx_v0(1000, 0, [(500, 1000)])),
    "bad-magic": req("https://cdn.example.com/a.m4a", 700, 701, b"\x00\x00\x00\x2cmoov" + b"\x00" * 36),
    "truncated": req("https://cdn.example.com/a.m4a", 700, 701, b"\x00\x00\x00\x20sidx" + b"\x00" * 10),
    "v1-short-32": req("https://cdn.example.com/a.m4a", 700, 701, b"\x00\x00\x00\x20sidx\x01" + b"\x00" * 23),
}


def main() -> None:
    out = pathlib.Path(__file__).with_name("stream-sidx.jsonl")
    with out.open("w", encoding="utf-8", newline="\n") as f:
        for name, body in CASES.items():
            assert len(f"si-{name}") <= 24, name
            f.write(json.dumps({"name": f"si-{name}", "args": ["stream", "sidx"], "stdin": body}) + "\n")
    print(f"{len(CASES)} cases -> {out}")


if __name__ == "__main__":
    main()
