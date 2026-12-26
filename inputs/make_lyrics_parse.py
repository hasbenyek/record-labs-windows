"""Builds rust/inputs/lyrics-parse.jsonl: cases for `rl-core-cli lyrics parse`.

Each case is {"name", "args", "stdin"}; `rust-anything app record --inputs` runs the
Kotlin original on them. Run: python rust/inputs/make_lyrics_parse.py
"""
import json
import pathlib

CASES = {
    # From shared/src/jvmTest/.../WindowsRichLyricsTest.kt
    "test-enhanced": "[00:10.00]{agent:v1}hello world\n<hello:10.0:10.5|world:10.5:11.2>",
    "test-bl-bg-run": (
        "[00:25.59]{agent:v2}Serve a lil' sass\n"
        "<Serve:25.59:25.80|a:25.80:25.95|lil':25.95:26.10|sass:26.10:26.30>\n"
        "[00:26.49]{bg}(Yes)\n<(Yes):26.49:26.82>\n"
        "[00:28.40](Okay! Okay!)\n<(Okay!:28.40:28.90|Okay!):28.90:29.40>\n"
        "[00:30.30]{agent:v1}Got the front row\n"
        "<Got:30.30:30.55|the:30.55:30.75|front:30.75:31.00|row:31.00:31.30>"
    ),
    # Plain LRC, metadata, fraction forms
    "plain-lrc": "[ar:Artist]\n[ti:Title]\n[al:Album]\n[by:me]\n[offset:+100]\n[length:03:20]\n[00:01.00]First line\n[00:05.50]Second line\n[01:02.345]Third: three-digit ms\n[100:00.00]Minutes over 99\n[00:07:25]Colon before fraction",
    "metadata-uppercase": "[AR:Artist]\n[Ti:Title]\n[OFFSET:0]\n[00:01.00]Only line",
    "empty": "",
    "blank": "   \n\t\n  ",
    "empty-content-lines": "[00:01.00]\n[00:02.00]   \n[00:03.00]Real",
    "unsorted-and-ties": "[00:05.00]five\n[00:01.00]one\n[00:03.00]three a\n[00:03.00]three b\n[00:02.00]two",
    "crlf-and-cr": "[00:01.00]crlf one\r\n[00:02.00]crlf two\r[00:03.00]cr three\r\n",
    "plain-text-fallback": "Just some lyrics\n[Chorus]\nwithout timestamps\n[ar:Someone]\nlast line",
    "only-bracket-lines": "[Verse 1]\n[Chorus]",
    # Inline word timings
    "inline-words": "[00:01.00]<00:01.00>Hello <00:01.50>big <00:02.00>world",
    "inline-words-no-space": "[00:01.00]<00:01.00>hel<00:01.20>lo <00:01.60>there",
    "inline-single-word": "[00:01.00]<00:01.00>Alone",
    "inline-backwards-time": "[00:01.00]<00:02.00>late <00:01.00>early <00:03.00>end",
    "inline-blank-word": "[00:01.00]<00:01.00>a <00:01.40> <00:01.80>b",
    # Serialized word rows
    "ser-colons": "[00:01.00]a:b c\n<a:b:1.0:1.5|c:1.5:2.0>",
    "ser-bad-numbers": "[00:01.00]x y z w\n<x:abc:1.0|y:1.0:zz|z:1e0:2E0|w:NaN:Infinity>",
    "ser-missing-colon": "[00:01.00]one two\n<one|two:1.0:2.0>",
    "ser-trailing-space": "[00:01.00]hello world\n<hello :1.0:1.5|world:1.5:2.0>",
    "ser-not-closed": "[00:01.00]hello world\n<hello:1.0:1.5|world:1.5:2.0",
    # Agents and background vocals
    "agents-pax": "[00:01.00]v1: first singer\n[00:02.00]V2: second singer\n[00:03.00]v12:three",
    "agent-upper-markers": "[00:01.00]{AGENT:V2}main\n[00:02.00]{BG}(backing)\n[00:03.00]after bg",
    "inline-bg-pack": "[00:10.00]{agent:v2}main words {bg}(backing words)\n<main:10.0:10.4|words:10.4:10.8|(backing:10.8:11.2|words):11.2:11.6>",
    "inline-bg-no-words": "[00:10.00]{agent:v2}main words {bg}(backing words)",
    "bg-marker-first": "[00:10.00]{bg}{agent:v3}(only backing)",
    "pax-bg-row": "[00:01.00]v2: lead line\n[bg: <00:01.50>(ooh <00:02.00>yeah)]\n[00:03.00]next lead",
    "pax-bg-row-plain": "[bg: (no timings here)]\n[00:03.00]lead",
    "pax-bg-zero-start": "[bg: <00:00.00>(zero)]\n[00:03.00]lead",
    "bg-run-until-agent": "[00:01.00]{agent:v1}lead\n[00:02.00]{bg}(first bg)\n[00:03.00](second bg)\n[00:04.00](third bg)\n[00:05.00]{agent:v2}new lead\n[00:06.00]plain after",
    "parentheses-not-bg": "[00:01.00]{agent:v1}(this is lead text)",
    # Unicode
    "japanese-inline": "[00:01.00]<00:01.00>君の<00:01.40>名は<00:01.90>。",
    "japanese-serialized": "[00:01.00]夢を見ていた 遠い日の\n<夢を:1.0:1.4|見ていた:1.4:2.0|遠い:2.0:2.4|日の:2.4:3.0>",
    "korean-lines": "[00:01.00]{agent:v1}사랑해 너를\n<사랑해:1.0:1.5|너를:1.5:2.0>",
    "emoji-words": "[00:01.00]🎵 la 👩‍👩‍👧 la\n<🎵:1.0:1.2|la:1.2:1.4|👩‍👩‍👧:1.4:1.8|la:1.8:2.0>",
    "unicode-spaces-trim": "　[00:01.00] ideographic and nbsp 　\n [00:02.00]em space line",
    "nbsp-between-words": "[00:01.00]one two\n<one:1.0:1.5|two:1.5:2.0>",
    "fullwidth-digits": "[００:01.00]fullwidth minutes\n[00:０2.00]fullwidth seconds",
    "turkish-dotted-i-meta": "[tİ:Title]\n[00:01.00]after meta",
    "rtl-arabic": "[00:01.00]{agent:v1}مرحبا بالعالم\n<مرحبا:1.0:1.5|بالعالم:1.5:2.0>",
    "tabs-inside": "[00:01.00]tab\tinside\n<tab:1.0:1.5|inside:1.5:2.0>",
    # Edge paths found while porting (Java `.`, number grammar, Long overflow, JSON escapes)
    "line-separator": "[00:01.00]a b\n[00:02.00]c\u0085d\n[00:03.00]ok",
    "ser-hex-suffix": "[00:01.00]a b c d\n<a:0x1p0:0x1.8p1|b:1.5f:2.5d|c: 3.0 :4.0|d:0x.8p1:0xAp-2>",
    "ser-infinity": "[00:01.00]big next\n<big:Infinity:x|next:-Infinity:1e400>",
    "ser-empty-text": "[00:01.00]x y\n<:1.0:2.0| :2.0:3.0|y:3.0:4.0>",
    "ser-not-found": "[00:01.00]abc\n<zz:1.0:1.5|abc:1.5:2.0|🎵:2.0:2.5>",
    "agent-blank": "[00:01.00]{agent: }blank agent\n[00:02.00]next",
    "control-chars": "[00:01.00]bell\u0007 back\u0008 form\u000c del\u007f one\u0001\n[00:02.00]quote \" and \\ slash",
    "inline-and-serialized": "[00:01.00]<00:01.00>inline <00:01.50>wins\n<other:1.0:2.0|row:2.0:3.0>",
    "bg-pack-mismatch": "[00:05.00]{agent:v1}a b c {bg}(d)\n<a:5.0:5.1|b:5.1:5.2>",
    "kelvin-and-long-s": "[Key:x]\n[offſet:1]\n[00:01.00]line",
}


def main() -> None:
    out = pathlib.Path(__file__).with_name("lyrics-parse.jsonl")
    with out.open("w", encoding="utf-8", newline="\n") as f:
        for name, text in CASES.items():
            f.write(json.dumps({"name": f"lp-{name}", "args": ["lyrics", "parse"], "stdin": text}, ensure_ascii=False) + "\n")
    print(f"{len(CASES)} cases -> {out}")


if __name__ == "__main__":
    main()
