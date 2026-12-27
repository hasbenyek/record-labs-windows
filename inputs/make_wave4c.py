"""Generates parity test fixtures for Wave 4 Batch C (wave4c.jsonl)."""
import base64
import gzip
import json
import pathlib


def case(name: str, args: list[str], stdin_obj) -> str:
    assert len(name) <= 24, f"case name too long ({len(name)}): {name}"
    stdin = json.dumps(stdin_obj, ensure_ascii=False)
    return json.dumps({"name": name, "args": args, "stdin": stdin}, ensure_ascii=False)


def varint(n: int) -> bytes:
    out = bytearray()
    while True:
        b = n & 0x7F
        n >>= 7
        if n:
            b |= 0x80
        out.append(b)
        if not n:
            return bytes(out)


def wire_bytes(field: int, data: bytes) -> bytes:
    return varint((field << 3) | 2) + varint(len(data)) + data


def wire_varint(field: int, val: int) -> bytes:
    return varint(field << 3) + varint(max(0, val))


def main() -> None:
    lines: list[str] = []

    # --- 1. connect relay (5 cases) ---
    nonce12 = base64.b64encode(b"\x01\x02\x03\x04\x05\x06\x07\x08\x09\x0a\x0b\x0c").decode("ascii")
    lines.append(case(
        "relay_sync_pipe",
        ["connect", "relay"],
        {
            "accountKeys": ["gaia:999", "  sync:datasync123||extra ", "mail:a@b.c"],
            "secret": "datasync123",
            "plaintext": '{"v":3,"type":"hello","device":"pc1"}',
            "nonceBase64": nonce12,
            "foreignBlobBase64": "",
        },
    ))
    lines.append(case(
        "relay_short_ignored",
        ["connect", "relay"],
        {
            "accountKeys": ["sync:abc||rest", "other:longvalue"],
            "secret": "fallback_secret_value",
            "plaintext": "hello unicode \U0001F3B5 world",
            "nonceBase64": nonce12,
            "foreignBlobBase64": "AAAA",  # too short -> rejected cleanly by both
        },
    ))
    lines.append(case(
        "relay_bad_blob_reject",
        ["connect", "relay"],
        {
            "accountKeys": ["sync:myAccountSecret"],
            "secret": "myAccountSecret",
            "plaintext": "larger payload " * 30,
            "nonceBase64": base64.b64encode(b"\xff" * 12).decode("ascii"),
            "foreignBlobBase64": base64.b64encode(b"\x01" * 40).decode("ascii"),  # invalid GCM tag
        },
    ))

    # --- 2. connect listen (6 cases) ---
    sample_track = {
        "id": "v123",
        "title": "Blue Train",
        "artist": "John Coltrane",
        "album": "Blue Train",
        "streams": "",
        "artworkUrl": "https://img.example/bt.jpg",
        "durationMs": 640000,
        "explicit": False,
        "musicVideoType": None,
        "isOfficial": False,
        "localPath": None,
    }
    q_tracks = [
        {**sample_track, "id": "v100", "title": "Played"},
        sample_track,
        {**sample_track, "id": "v200", "title": "Up Next 1", "artworkUrl": None},
        {**sample_track, "id": "v201", "title": "Up Next 2"},
    ]
    inner_track_proto = (
        wire_bytes(1, b"v999")
        + wire_bytes(2, "Tokyo Drift".encode("utf-8"))
        + wire_bytes(3, b"Teriyaki Boyz")
        + wire_bytes(4, b"OST")
        + wire_varint(5, 255000)
        + wire_bytes(6, b"")
    )
    inner_sync_payload = wire_bytes(1, b"play") + wire_bytes(2, b"v999") + wire_varint(3, 12345) + wire_bytes(4, inner_track_proto)
    gz_env = wire_bytes(1, b"sync_playback") + wire_bytes(2, gzip.compress(inner_sync_payload)) + wire_bytes(3, b"\x01")
    plain_env = wire_bytes(1, b"pong") + wire_bytes(2, b"")

    lines.append(case(
        "lt_host_gz_play",
        ["connect", "listen"],
        {
            "key": "official-dev-key-01",
            "nowMillis": 1700000000500,
            "queueTitle": "Friday Mix · guest controls",
            "guestControls": True,
            "action": "PLAY_NOW",
            "track": sample_track,
            "queue": q_tracks,
            "positionMs": 42000,
            "compressedEnvelopeBase64": base64.b64encode(gz_env).decode("ascii"),
        },
    ))
    lines.append(case(
        "lt_guest_no_ctrls",
        ["connect", "listen"],
        {
            "key": "   ",
            "nowMillis": 1700000001000,
            "queueTitle": None,
            "guestControls": False,
            "action": "QUEUE_NEXT",
            "track": {**sample_track, "artworkUrl": None},
            "queue": q_tracks,
            "positionMs": -50,  # coerced to 0 in varIntLong
            "compressedEnvelopeBase64": base64.b64encode(plain_env).decode("ascii"),
        },
    ))
    lines.append(case(
        "lt_cmd_toggle_empty",
        ["connect", "listen"],
        {
            "key": "k",
            "nowMillis": 1700000999999,
            "queueTitle": "Jazz · guest controls",
            "guestControls": False,
            "action": "TOGGLE_PLAY_PAUSE",
            "track": {**sample_track, "id": ""},  # empty id -> decodedTrack = null
            "queue": q_tracks,
            "positionMs": 0,
            "compressedEnvelopeBase64": "",
        },
    ))

    # --- 3. connect lan (6 cases) ---
    devs = [
        {"id": "d3", "name": "Workstation", "platform": "windows", "lastSeenMs": 100, "isPlaybackDevice": False, "overInternet": False},
        {"id": "d2", "name": " alpha ", "platform": "Windows", "lastSeenMs": 300, "isPlaybackDevice": True, "overInternet": True},
        {"id": "d1", "name": "Alpha", "platform": "android", "lastSeenMs": 200, "isPlaybackDevice": False, "overInternet": False},
        {"id": "d0", "name": "alpha", "platform": "android", "lastSeenMs": 500, "isPlaybackDevice": False, "overInternet": False},
    ]
    state_json = {
        "v": 3,
        "type": "state",
        "device": "d2",
        "sentAt": 1700000005000,
        "trackId": "tr1",
        "title": "Song 1",
        "artist": "Artist 1",
        "album": "Album 1",
        "artwork": "https://img/1.jpg",
        "videoType": "MUSIC_VIDEO_TYPE_ATV",
        "official": True,
        "positionMs": 15000,
        "durationMs": 210000,
        "playing": True,
        "queueIndex": 1,
        "queue": [
            {"trackId": "tr0", "title": "Prev", "artist": "A0", "album": "", "artwork": "", "durationMs": 100000},
            {"trackId": "tr1", "title": "Song 1", "artist": "Artist 1", "official": True, "durationMs": 210000},
        ],
    }
    lines.append(case(
        "lan_order_tie_break",
        ["connect", "lan"],
        {
            "accountKey": "  User@Example.COM ",
            "devices": devs,
            "stateJson": state_json,
            "sender": "d2",
            "nowMs": 1700000005500,
            "ownerWinsInput": {
                "sender": "peerZ",
                "incomingTerm": 4,
                "claimantPlaying": False,
                "handoff": False,
                "currentRemote": None,
                "pendingTransferTarget": None,
                "ownerTerm": 4,
                "remoteLastSeenMs": 1000,
                "localPlaying": False,
                "localOwnerActive": True,
                "localId": "peerA",
                "nowMs": 2000,
            },
            "dedupRaw": '{"v":3,"type":"command","device":"d1","payload":"emoji \U0001F3B5 tail check 1234567890"}',
        },
    ))
    lines.append(case(
        "lan_local_play_wins",
        ["connect", "lan"],
        {
            "accountKey": "user@example.com",
            "devices": devs[:2],
            "stateJson": {"v": 3, "type": "hello"},
            "sender": "d1",
            "nowMs": 999999,
            "ownerWinsInput": {
                "sender": "peerZ",
                "incomingTerm": 99,
                "claimantPlaying": True,
                "handoff": True,
                "currentRemote": None,
                "pendingTransferTarget": None,
                "ownerTerm": 5,
                "remoteLastSeenMs": 1000,
                "localPlaying": True,  # local actively playing beats unsolicited/even handoff when currentRemote==null? Watch Kotlin lines 1656 vs 1668!
                "localOwnerActive": True,
                "localId": "peerA",
                "nowMs": 2000,
            },
            "dedupRaw": "short",
        },
    ))
    lines.append(case(
        "lan_silent_remote",
        ["connect", "lan"],
        {
            "accountKey": "another@account.org",
            "devices": [],
            "stateJson": state_json,
            "sender": "d9",
            "nowMs": 12345,
            "ownerWinsInput": {
                "sender": "peerC",
                "incomingTerm": 2,
                "claimantPlaying": None,
                "handoff": False,
                "currentRemote": "peerOld",
                "pendingTransferTarget": None,
                "ownerTerm": 1,
                "remoteLastSeenMs": 1000,
                "localPlaying": False,
                "localOwnerActive": False,
                "localId": "peerA",
                "nowMs": 6000,
            },
            "dedupRaw": "",
        },
    ))
    lines.append(case(
        "lan_pending_transfer",
        ["connect", "lan"],
        {
            "accountKey": "Key",
            "devices": devs,
            "stateJson": state_json,
            "sender": "d3",
            "nowMs": 777,
            "ownerWinsInput": {
                "sender": "target1",
                "incomingTerm": 5,
                "claimantPlaying": False,
                "handoff": False,
                "currentRemote": None,
                "pendingTransferTarget": "target1",
                "ownerTerm": 5,
                "remoteLastSeenMs": 0,
                "localPlaying": True,
                "localOwnerActive": True,
                "localId": "zLocal",
                "nowMs": 5000,
            },
            "dedupRaw": "a" * 100,
        },
    ))

    out_path = pathlib.Path(__file__).parent / "wave4c.jsonl"
    out_path.write_text("\n".join(lines) + "\n", encoding="utf-8", newline="\n")
    print(f"Wrote {len(lines)} cases -> {out_path}")


if __name__ == "__main__":
    main()
