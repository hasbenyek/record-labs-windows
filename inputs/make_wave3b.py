"""Generates parity test fixtures for Wave 3 Batch B (wave3b.jsonl)."""
import json
import pathlib


def case(name: str, args: list[str], stdin_obj) -> str:
    assert len(name) <= 24, f"case name too long ({len(name)}): {name}"
    stdin = json.dumps(stdin_obj, ensure_ascii=False)
    return json.dumps({"name": name, "args": args, "stdin": stdin}, ensure_ascii=False)


def main() -> None:
    lines: list[str] = []

    # lyrics provider-match (6 cases)
    for name, payload in [
        (
            "lp_m_exact_jwt",
            {
                "title": "Cruel Summer (Official Audio)",
                "artist": "Taylor Swift",
                "candTitle": "Cruel Summer",
                "candArtist": "Taylor Swift feat. Ice Spice",
                "album": "Lover",
                "candAlbum": "lover",
                "durationMs": 178000,
                "candDurationMs": 179000,
                "script": 'var a="eyJbad"; var t="eyJhbGciOiJFUzI1NiJ9.payload_123.sig-456=";',
            },
        ),
        (
            "lp_m_cover_reject",
            {
                "title": "Just Keep Watching",
                "artist": "BTS",
                "candTitle": "Revolving Door",
                "candArtist": "BTS Cover Band",
                "album": "Single",
                "candAlbum": "Covers",
                "durationMs": 200000,
                "candDurationMs": 230000,
                "script": "no token eyJabc.def",
            },
        ),
        (
            "lp_m_cjk_variants",
            {
                "title": "晴天 (Official Video)",
                "artist": "周杰倫",
                "candTitle": "晴天",
                "candArtist": "周杰倫 (Jay Chou) Official",
                "album": "",
                "candAlbum": "叶惠美",
                "durationMs": 269000,
                "candDurationMs": 269500,
                "script": "",
            },
        ),
        (
            "lp_m_bracket_alias",
            {
                "title": "怪物 (Monster)",
                "artist": "YOASOBI",
                "candTitle": "Monster",
                "candArtist": "YOASOBI VEVO",
                "album": "THE BOOK 2",
                "candAlbum": "Other",
                "durationMs": 206000,
                "candDurationMs": 212000,
                "script": "eyJheader.body_part.signaturePart123",
            },
        ),
        (
            "lp_m_multi_artist",
            {
                "title": "DIE WITH A SMILE",
                "artist": "Lady Gaga & Bruno Mars",
                "candTitle": "Die With A Smile (Live)",
                "candArtist": "Bruno Mars × Lady Gaga",
                "album": "",
                "candAlbum": "",
                "durationMs": 251000,
                "candDurationMs": 255000,
                "script": "",
            },
        ),
        (
            "lp_m_accent_nfkd",
            {
                "title": "Café Con Leche",
                "artist": "Beyoncé",
                "candTitle": "Cafe Con Leche (Explicit)",
                "candArtist": "The Beyonce",
                "album": "",
                "candAlbum": "",
                "durationMs": 0,
                "candDurationMs": 0,
                "script": "eyJonlyonepart",
            },
        ),
    ]:
        lines.append(case(name, ["lyrics", "provider-match"], payload))

    # lyrics provider-parse (4 cases)
    lines.append(
        case(
            "lp_p_pax_rich",
            ["lyrics", "provider-parse"],
            {
                "paxsenix": {
                    "content": [
                        {
                            "timestamp": 1200,
                            "oppositeTurn": False,
                            "text": [
                                {"text": "Hello", "timestamp": 1200, "endtime": 1700},
                                {"text": "world", "timestamp": 1800},
                            ],
                            "backgroundText": [{"text": "Ooh", "timestamp": 1900, "endtime": 2500}],
                        },
                        {
                            "timestamp": 3000,
                            "background": True,
                            "text": [{"text": "Yeah", "timestamp": 3000, "endtime": 3500}],
                        },
                        {
                            "timestamp": 4000,
                            "oppositeTurn": "true",
                            "text": [{"text": "Echo", "timestamp": 4000, "endtime": 4400}],
                        },
                    ]
                },
                "richsync": json.dumps([
                    {
                        "ts": 1.0,
                        "te": 2.5,
                        "l": [
                            {"c": "a|b", "o": 0.0},
                            {"c": " <c> ", "o": 0.01},
                        ],
                        "x": "a|b\t  <c>",
                    }
                ]),
                "priorityText": "[00:01.20]{agent:v1}Hello world\n<Hello:1.2:1.7|world:1.8:2.3>",
            },
        )
    )
    lines.append(
        case(
            "lp_p_line_only",
            ["lyrics", "provider-parse"],
            {
                "paxsenix": {"content": []},
                "richsync": "not json",
                "priorityText": "[00:01.00]Line one\n[00:04.50]Line two",
            },
        )
    )
    lines.append(
        case(
            "lp_p_plain",
            ["lyrics", "provider-parse"],
            {
                "paxsenix": None,
                "richsync": "[]",
                "priorityText": "Just plain lyrics\nWithout timestamps",
            },
        )
    )
    lines.append(
        case(
            "lp_p_mxm_blank",
            ["lyrics", "provider-parse"],
            {
                "paxsenix": {"content": [{"timestamp": 100, "text": []}]},
                "richsync": json.dumps([{"ts": 2.0, "te": 3.0, "l": [], "x": "   "}]),
                "priorityText": "",
            },
        )
    )

    # ytm home (3 cases)
    lines.append(
        case(
            "ytm_home_mixed",
            ["ytm", "home"],
            {
                "contents": {
                    "sectionListRenderer": {
                        "contents": [
                            {
                                "musicCarouselShelfRenderer": {
                                    "header": {
                                        "musicCarouselShelfBasicHeaderRenderer": {
                                            "title": {"runs": [{"text": "Quick picks"}]}
                                        }
                                    },
                                    "contents": [
                                        {
                                            "musicTwoRowItemRenderer": {
                                                "title": {"runs": [{"text": "Fix You"}]},
                                                "subtitle": {"runs": [{"text": "Song • Coldplay • 4M plays"}]},
                                                "thumbnail": {
                                                    "musicThumbnailRenderer": {
                                                        "thumbnail": {
                                                            "thumbnails": [
                                                                {"url": "https://img/60.jpg", "width": 60, "height": 60},
                                                                {"url": "https://img/544.jpg", "width": 544, "height": 544},
                                                            ]
                                                        }
                                                    }
                                                },
                                                "navigationEndpoint": {
                                                    "watchEndpoint": {"videoId": "v_fixyou", "musicVideoType": "MUSIC_VIDEO_TYPE_ATV"}
                                                },
                                            }
                                        },
                                        {
                                            "musicTwoRowItemRenderer": {
                                                "title": {"runs": [{"text": "Parachutes"}]},
                                                "subtitle": {"runs": [{"text": "Album • Coldplay"}]},
                                                "navigationEndpoint": {"browseEndpoint": {"browseId": "MPREb_para"}},
                                                "thumbnailOverlay": {"videoId": "should_ignore_embed"},
                                            }
                                        },
                                        {
                                            "musicTwoRowItemRenderer": {
                                                "title": {"runs": [{"text": "World Tour Live"}]},
                                                "subtitle": {"runs": [{"text": "Nov 12 • Jakarta"}]},
                                                "navigationEndpoint": {"urlEndpoint": {"url": "https://bandsintown.com/e/1"}},
                                            }
                                        },
                                        {
                                            "musicTwoRowItemRenderer": {
                                                "title": {"runs": [{"text": "Supermix"}]},
                                                "subtitle": {"runs": [{"text": "Mix"}]},
                                                "navigationEndpoint": {"watchPlaylistEndpoint": {"playlistId": "RDCLAK5uy_mix"}},
                                            }
                                        },
                                    ],
                                }
                            },
                            {
                                "musicImmersiveCarouselShelfRenderer": {
                                    "header": {"title": {"runs": [{"text": "Listen again"}]}},
                                    "contents": [
                                        {
                                            "musicResponsiveListItemRenderer": {
                                                "flexColumns": [
                                                    {"runs": [{"text": "Payphone"}]},
                                                    {"runs": [{"text": "Song • Maroon 5 • 3:51"}]},
                                                ],
                                                "navigationEndpoint": {"watchEndpoint": {"videoId": "v_pay"}},
                                                "badges": [{"icon": "MUSIC_EXPLICIT_BADGE"}],
                                            }
                                        }
                                    ],
                                }
                            },
                        ],
                        "continuations": [{"nextContinuationData": {"continuation": "home_cont_99"}}],
                    }
                },
                "chips": [
                    {"chipCloudChipRenderer": {"text": {"runs": [{"text": "Relax"}]}, "params": "p_relax"}},
                    {"chipCloudChipRenderer": {"text": {"runs": [{"text": "Duplicate"}]}, "params": "p_relax"}},
                    {"chipCloudChipRenderer": {"text": {"runs": [{"text": "Workout"}]}, "params": "p_work"}},
                ],
            },
        )
    )
    lines.append(case("ytm_home_empty", ["ytm", "home"], {}))

    # ytm search-item (4 cases)
    lines.append(
        case(
            "ytm_sr_song_stats",
            ["ytm", "search-item"],
            {
                "item": {
                    "flexColumns": [
                        {"runs": [{"text": "Clocks"}]},
                        {"runs": [{"text": "Song • Coldplay • A Rush of Blood • 5:07"}]},
                    ],
                    "playlistItemData": {"videoId": "v_clocks"},
                    "musicVideoType": "MUSIC_VIDEO_TYPE_ATV",
                    "badges": [{"label": "MUSIC_EXPLICIT_BADGE"}],
                    "thumbnails": [
                        {"url": "https://img/sm.jpg", "width": 120, "height": 120},
                        {"url": "https://img/lg1.jpg", "width": 544, "height": 544},
                        {"url": "https://img/lg2.jpg", "width": 544, "height": 544},
                    ],
                },
                "fallbackArtist": "Fallback",
                "panelItem": {
                    "videoId": "p_1",
                    "title": {"runs": [{"text": "Panel Song"}]},
                    "shortBylineText": {"runs": [{"text": "Novo Amor • 3:12"}]},
                    "lengthText": "3:12",
                },
                "statsSamples": ["Coldplay", "Maroon 5", "Novo Amor", "Playboi Carti", "3:42", "1:02:03", "14M plays", "1.2K views", "Nov 3, 2025", "5 days ago"],
            },
        )
    )
    lines.append(
        case(
            "ytm_sr_episode",
            ["ytm", "search-item"],
            {
                "item": {
                    "flexColumns": [
                        {"runs": [{"text": "Ep 1"}]},
                        {"runs": [{"text": "Episode • 42:10 • Podcast Host"}]},
                    ],
                    "videoId": "ep_1",
                },
                "fallbackArtist": "Fallback",
                "panelItem": {"videoId": "p_blank"},
                "statsSamples": ["12 minutes ago", "2024", "January 5, 2024"],
            },
        )
    )
    lines.append(
        case(
            "ytm_sr_fallback",
            ["ytm", "search-item"],
            {
                "item": {
                    "flexColumns": [
                        {"runs": [{"text": "Mystery"}]},
                        {"runs": [{"text": "Song • 200 views"}]},
                        {"runs": [{"text": "5M plays"}]},
                        {"runs": [{"text": ""}]},
                    ],
                    "videoId": "v_mys",
                },
                "fallbackArtist": "",
                "statsSamples": ["no views", "Watching now 1.2K watching"],
            },
        )
    )

    # ytm top-result (4 cases)
    lines.append(
        case(
            "ytm_top_song",
            ["ytm", "top-result"],
            {
                "title": {"runs": [{"text": "Blinding Lights", "navigationEndpoint": {"watchEndpoint": {"videoId": "v_bl", "musicVideoType": "MUSIC_VIDEO_TYPE_ATV"}}}]},
                "subtitle": {"runs": [{"text": "Song • The Weeknd • After Hours • 3:20"}]},
                "thumbnail": {"thumbnails": [{"url": "https://img/544.jpg", "width": 544, "height": 544}]},
                "contents": [{"nestedBadge": "MUSIC_EXPLICIT_BADGE"}],
            },
        )
    )
    lines.append(
        case(
            "ytm_top_artist",
            ["ytm", "top-result"],
            {
                "title": {"runs": [{"text": "Coldplay", "navigationEndpoint": {"browseEndpoint": {"browseId": "UC_coldplay", "pageType": "MUSIC_PAGE_TYPE_ARTIST"}}}]},
                "subtitle": {"runs": [{"text": "Artist • 70M monthly audience"}]},
            },
        )
    )
    lines.append(
        case(
            "ytm_top_video_exp",
            ["ytm", "top-result"],
            {
                "title": {"runs": [{"text": "Clip", "navigationEndpoint": {"watchEndpoint": {"videoId": "v_clip"}}}]},
                "subtitle": {"runs": [{"text": "Video • Singer • 4:05"}]},
                "badge": "MUSIC_EXPLICIT_BADGE",
            },
        )
    )
    lines.append(case("ytm_top_null", ["ytm", "top-result"], {}))

    # ytm catalog-page (3 cases)
    lines.append(
        case(
            "ytm_cat_album",
            ["ytm", "catalog-page"],
            {
                "kind": "Album",
                "response": {
                    "header": {
                        "musicResponsiveHeaderRenderer": {
                            "title": {"runs": [{"text": "Lover"}]},
                            "straplineTextOne": {"runs": [{"text": "Taylor Swift"}]},
                            "subtitle": {"runs": [{"text": "Album • 2019"}]},
                            "secondSubtitle": {"runs": [{"text": "18 songs • 1 hr 1 min"}]},
                            "description": {"musicDescriptionShelfRenderer": {"description": "Seventh studio album"}},
                            "thumbnail": {"thumbnails": [{"url": "https://img/album.jpg", "width": 600, "height": 600}]},
                        }
                    },
                    "contents": {
                        "musicShelfRenderer": {
                            "contents": [
                                {
                                    "musicResponsiveListItemRenderer": {
                                        "videoId": "t1",
                                        "flexColumns": [{"runs": [{"text": "Cruel Summer"}]}],
                                        "fixedColumns": [{"runs": [{"text": "2:58"}]}],
                                    }
                                }
                            ]
                        }
                    },
                },
            },
        )
    )
    lines.append(
        case(
            "ytm_cat_artist",
            ["ytm", "catalog-page"],
            {
                "kind": "Artist",
                "response": {
                    "header": {"musicImmersiveHeaderRenderer": {"title": {"runs": [{"text": "Coldplay"}]}}},
                    "contents": {
                        "sectionListRenderer": {
                            "contents": [
                                {
                                    "musicShelfRenderer": {
                                        "title": {"runs": [{"text": "Top songs"}]},
                                        "bottomEndpoint": {"browseId": "VL_top", "params": "ptop"},
                                        "contents": [
                                            {
                                                "musicResponsiveListItemRenderer": {
                                                    "videoId": "s1",
                                                    "flexColumns": [
                                                        {"runs": [{"text": "Yellow"}]},
                                                        {"runs": [{"text": "Coldplay • Parachutes"}]},
                                                    ],
                                                }
                                            }
                                        ],
                                    }
                                },
                                {
                                    "musicCarouselShelfRenderer": {
                                        "header": {
                                            "musicCarouselShelfBasicHeaderRenderer": {
                                                "title": {"runs": [{"text": "Albums"}]},
                                                "moreContentButton": {"navigationEndpoint": {"browseEndpoint": {"browseId": "MPAD_1"}}},
                                            }
                                        },
                                        "contents": [
                                            {
                                                "musicTwoRowItemRenderer": {
                                                    "title": {"runs": [{"text": "X&Y"}]},
                                                    "subtitle": {"runs": [{"text": "Album • 2005"}]},
                                                    "navigationEndpoint": {"browseEndpoint": {"browseId": "MPRE_xy"}},
                                                }
                                            }
                                        ],
                                    }
                                },
                            ]
                        }
                    },
                },
            },
        )
    )
    lines.append(
        case(
            "ytm_cat_playlist",
            ["ytm", "catalog-page"],
            {
                "kind": "Playlist",
                "response": {
                    "header": {"musicEditablePlaylistDetailHeaderRenderer": {"header": {"musicResponsiveHeaderRenderer": {"title": {"runs": [{"text": "My Mix"}]}}}}},
                    "contents": {
                        "musicPlaylistShelfRenderer": {
                            "contents": [
                                {
                                    "musicResponsiveListItemRenderer": {
                                        "videoId": "p1",
                                        "flexColumns": [
                                            {"runs": [{"text": "Track 1"}]},
                                            {"runs": [{"text": "Artist A • 3:10"}]},
                                        ],
                                    }
                                }
                            ]
                        }
                    },
                },
            },
        )
    )

    # ytm counterpart (3 cases)
    wrapper = {
        "primaryRenderer": {
            "playlistPanelVideoRenderer": {
                "videoId": "atv_1",
                "title": {"runs": [{"text": "Song Audio"}]},
                "shortBylineText": {"runs": [{"text": "Singer"}]},
                "musicVideoType": "MUSIC_VIDEO_TYPE_ATV",
            }
        },
        "counterpart": [
            {
                "counterpartRenderer": {
                    "playlistPanelVideoRenderer": {
                        "videoId": "omv_1",
                        "title": {"runs": [{"text": "Song Video"}]},
                        "shortBylineText": {"runs": [{"text": "Singer"}]},
                    }
                },
                "segmentMap": {
                    "segment": [
                        {
                            "primaryVideoStartTimeMilliseconds": "1500",
                            "counterpartVideoStartTimeMilliseconds": "8500",
                            "durationMilliseconds": "195000",
                        }
                    ]
                },
            }
        ],
    }
    lines.append(case("ytm_cp_fwd", ["ytm", "counterpart"], {"videoId": "atv_1", "wrapper": wrapper}))
    lines.append(case("ytm_cp_rev", ["ytm", "counterpart"], {"videoId": "omv_1", "wrapper": wrapper}))
    lines.append(case("ytm_cp_miss", ["ytm", "counterpart"], {"videoId": "unknown", "wrapper": wrapper}))

    out_path = pathlib.Path(__file__).parent / "wave3b.jsonl"
    out_path.write_text("\n".join(lines) + "\n", encoding="utf-8", newline="\n")
    print(f"Wrote {len(lines)} cases -> {out_path}")


if __name__ == "__main__":
    main()
