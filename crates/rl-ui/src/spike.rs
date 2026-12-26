//! Interactive 3-screen Wave 6 UI Spike (`Home`, `Player`, `Lyrics`) powered by
//! `rl-core` (OKLab ambient palette + search ranking), `rl-lyrics` (rich lyrics + romanize),
//! `rl-media` (`AudioPlayer` dual-deck engine + tempo/pitch DSP), `rl-platform`, and WGSL shaders.

use std::time::{Duration, Instant};

use iced::widget::{
    Column, Container, Scrollable, Slider, Space, Stack, button, column, container, image,
    progress_bar, row, shader, text, text_input, toggler,
};
use iced::{Alignment, Background, Border, Color, Element, Length, Subscription, Theme, window};
use rl_core::color::{
    average_ambient_rgb, extract_ambient_palette, extract_vibrant_argb, mix_ambient_palettes,
    neutral_ambient_palette,
};
use rl_core::search_ranking::song_match_score;
use rl_lyrics::RichLyricLine;
use rl_media::decoder::{AudioSource, synthesize_test_wav};
use rl_media::player::{AudioPlayer, PlaybackSnapshot, TrackRequest};
use rl_platform::env::{PlatformCapabilities, detect_current_platform};
use serde::Serialize;

use crate::icon::{APP_ICON_ICO, APP_ICON_PNG, decode_app_icon_rgba, icon_handle};
use crate::shaders::{AMBIENT_OKLAB_WGSL, AmbientBackground, LIQUID_GLASS_WGSL, LiquidGlassPill};
use crate::theme::{
    GLASS_BORDER, TEXT_MUTED, accent_button_style, glass_card_style, glass_pill_style,
    nav_button_style,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Screen {
    Home,
    Player,
    Lyrics,
}

#[derive(Debug, Clone)]
pub struct SpikeTrack {
    pub id: String,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub tone_hz: f32,
    pub loudness_db: f64,
    pub accent_rgb: [u8; 3],
    pub ambient_palette: [f32; 64],
    pub accent_argb: u32,
    pub raw_lyrics: String,
}

#[derive(Debug, Clone)]
pub enum Message {
    Navigate(Screen),
    SelectTrack(usize),
    TogglePlayPause,
    NextTrack,
    PrevTrack,
    SearchChanged(String),
    SetTempo(f32),
    SetPitch(i32),
    SetVolume(f32),
    SetCrossfade(i32),
    ToggleNormalize(bool),
    ToggleRomanize(bool),
    Tick(Instant),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UiSpikeSelfTestReport {
    pub ok: bool,
    pub icon_width: u32,
    pub icon_height: u32,
    pub icon_png_bytes: usize,
    pub icon_ico_bytes: usize,
    pub ambient_shader_bytes: usize,
    pub liquid_glass_shader_bytes: usize,
    pub tracks_count: usize,
    pub lyrics_lines_parsed: usize,
    pub romanized_sample: Option<String>,
    pub search_top_score: i32,
    pub os_platform: String,
    pub player_ready_after_load: bool,
}

pub struct SpikeApp {
    screen: Screen,
    tracks: Vec<SpikeTrack>,
    current_index: usize,
    search_query: String,
    romanize_enabled: bool,
    player: AudioPlayer,
    snapshot: PlaybackSnapshot,
    parsed_lyrics: Vec<RichLyricLine>,
    romanized_lines: Vec<Option<String>>,
    palette_from: [f32; 64],
    palette_to: [f32; 64],
    palette_blend: f32,
    started_at: Instant,
    time_secs: f32,
    platform: PlatformCapabilities,
    icon_handle: iced::widget::image::Handle,
}

impl SpikeApp {
    pub fn boot() -> Self {
        let tracks = demo_tracks();
        let player = AudioPlayer::start();
        let initial_track = &tracks[0];
        let mut app = Self {
            screen: Screen::Home,
            tracks: tracks.clone(),
            current_index: 0,
            search_query: String::new(),
            romanize_enabled: true,
            snapshot: player.snapshot(),
            player,
            parsed_lyrics: Vec::new(),
            romanized_lines: Vec::new(),
            palette_from: neutral_ambient_palette(),
            palette_to: initial_track.ambient_palette,
            palette_blend: 1.0,
            started_at: Instant::now(),
            time_secs: 0.0,
            platform: detect_current_platform(),
            icon_handle: icon_handle(),
        };
        app.refresh_lyrics_for_current();
        app
    }

    pub fn title(&self) -> String {
        let current = &self.tracks[self.current_index];
        format!("Record Labs — {} ({})", current.title, current.artist)
    }

    pub fn theme(&self) -> Theme {
        Theme::Dark
    }

    pub fn subscription(&self) -> Subscription<Message> {
        window::frames().map(Message::Tick)
    }

    pub fn update(&mut self, message: Message) {
        match message {
            Message::Navigate(screen) => self.screen = screen,
            Message::SelectTrack(idx) => {
                if idx < self.tracks.len() {
                    self.activate_track(idx, true);
                }
            }
            Message::TogglePlayPause => {
                if !self.snapshot.is_ready {
                    self.activate_track(self.current_index, false);
                } else if self.snapshot.is_playing {
                    self.player.pause();
                } else {
                    self.player.play();
                }
            }
            Message::NextTrack => {
                let next = (self.current_index + 1) % self.tracks.len();
                self.activate_track(next, true);
            }
            Message::PrevTrack => {
                let prev = if self.current_index == 0 {
                    self.tracks.len() - 1
                } else {
                    self.current_index - 1
                };
                self.activate_track(prev, true);
            }
            Message::SearchChanged(q) => self.search_query = q,
            Message::SetTempo(t) => self.player.set_tuning(t, self.snapshot.pitch_semitones),
            Message::SetPitch(p) => self.player.set_tuning(self.snapshot.tempo, p),
            Message::SetVolume(v) => self.player.set_volume(v),
            Message::SetCrossfade(secs) => self.player.set_crossfade_seconds(secs),
            Message::ToggleNormalize(norm) => self.player.set_normalize_volume(norm),
            Message::ToggleRomanize(enabled) => self.romanize_enabled = enabled,
            Message::Tick(now) => {
                self.time_secs = now.saturating_duration_since(self.started_at).as_secs_f32();
                self.snapshot = self.player.snapshot();
                if self.palette_blend < 1.0 {
                    self.palette_blend = (self.palette_blend + 0.045).min(1.0);
                }
            }
        }
    }

    fn activate_track(&mut self, idx: usize, allow_crossfade: bool) {
        let blended =
            mix_ambient_palettes(&self.palette_from, &self.palette_to, self.palette_blend);
        self.palette_from = blended;
        self.current_index = idx;
        let palette_to = self.tracks[idx].ambient_palette;
        let tone_hz = self.tracks[idx].tone_hz;
        let loudness_db = self.tracks[idx].loudness_db;
        self.palette_to = palette_to;
        self.palette_blend = 0.0;
        self.refresh_lyrics_for_current();

        let wav = synthesize_test_wav(tone_hz, 48_000, 12_000, 0.32);
        let req = TrackRequest {
            source: AudioSource::Memory(wav),
            loudness_db: Some(loudness_db),
            start_position_ms: 0,
            track_id: None,
        };
        if allow_crossfade && self.snapshot.is_playing && self.snapshot.crossfade_seconds > 0 {
            self.player.crossfade_to(req);
        } else {
            self.player.load(req);
        }
        self.snapshot = self.player.snapshot();
    }

    fn refresh_lyrics_for_current(&mut self) {
        let raw = &self.tracks[self.current_index].raw_lyrics;
        self.parsed_lyrics = rl_lyrics::parse(raw);
        self.romanized_lines = self
            .parsed_lyrics
            .iter()
            .map(|line| rl_lyrics::romanize(&line.text))
            .collect();
    }

    pub fn view(&self) -> Element<'_, Message> {
        let current_palette =
            mix_ambient_palettes(&self.palette_from, &self.palette_to, self.palette_blend);
        let avg_rgb = average_ambient_rgb(&current_palette);

        let bg = shader(AmbientBackground {
            time_secs: self.time_secs,
            spread: 0.34,
            dim: 0.42,
            corner_radius: 0.0,
            alpha: 1.0,
            palette: current_palette,
        })
        .width(Length::Fill)
        .height(Length::Fill);

        let top_bar = self.view_top_nav(avg_rgb);
        let body = match self.screen {
            Screen::Home => self.view_home(),
            Screen::Player => self.view_player(),
            Screen::Lyrics => self.view_lyrics(),
        };
        let mini_player = self.view_mini_player(avg_rgb);

        let foreground = container(
            column![
                top_bar,
                container(body).width(Length::Fill).height(Length::Fill),
                mini_player,
            ]
            .spacing(16)
            .padding(20)
            .width(Length::Fill)
            .height(Length::Fill),
        )
        .width(Length::Fill)
        .height(Length::Fill);

        Stack::new()
            .push(bg)
            .push(foreground)
            .width(Length::Fill)
            .height(Length::Fill)
            .into()
    }

    fn view_top_nav(&self, accent_rgb: [f32; 3]) -> Element<'_, Message> {
        let glass_backdrop = shader(LiquidGlassPill {
            corner_radius: 28.0,
            press: 0.0,
            accent_rgb,
            tint_alpha: 0.58,
        })
        .width(Length::Fill)
        .height(Length::Fixed(58.0));

        let nav_content = container(
            row![
                image(self.icon_handle.clone())
                    .width(Length::Fixed(32.0))
                    .height(Length::Fixed(32.0)),
                text("Record Labs").size(18).color(Color::WHITE),
                Space::new().width(Length::Fixed(12.0)),
                button(text("Home").size(14))
                    .padding([8, 16])
                    .style(nav_button_style(self.screen == Screen::Home))
                    .on_press(Message::Navigate(Screen::Home)),
                button(text("Player").size(14))
                    .padding([8, 16])
                    .style(nav_button_style(self.screen == Screen::Player))
                    .on_press(Message::Navigate(Screen::Player)),
                button(text("Lyrics").size(14))
                    .padding([8, 16])
                    .style(nav_button_style(self.screen == Screen::Lyrics))
                    .on_press(Message::Navigate(Screen::Lyrics)),
                Space::new().width(Length::Fill),
                text(format!(
                    "Pure Rust UI Spike • {} ({})",
                    self.platform.os, self.platform.arch
                ))
                .size(12)
                .color(TEXT_MUTED),
            ]
            .spacing(10)
            .align_y(Alignment::Center),
        )
        .padding([10, 18])
        .width(Length::Fill)
        .style(glass_pill_style);

        Stack::new()
            .push(glass_backdrop)
            .push(nav_content)
            .width(Length::Fill)
            .into()
    }

    fn view_home(&self) -> Element<'_, Message> {
        let search = text_input(
            "Search songs or artists (rl-core search ranking)…",
            &self.search_query,
        )
        .padding(12)
        .on_input(Message::SearchChanged);

        let mut ranked: Vec<(usize, i32)> = self
            .tracks
            .iter()
            .enumerate()
            .filter_map(|(idx, t)| {
                if self.search_query.trim().is_empty() {
                    Some((idx, 10 - i32::try_from(idx).unwrap_or(0)))
                } else {
                    let score = song_match_score(&self.search_query, &t.title, &t.artist);
                    if score > 0 { Some((idx, score)) } else { None }
                }
            })
            .collect();
        ranked.sort_by_key(|a| std::cmp::Reverse(a.1));

        let mut cards = Column::new().spacing(12);
        for (idx, score) in ranked {
            let t = &self.tracks[idx];
            let active = idx == self.current_index;
            let swatch = Color::from_rgb8(t.accent_rgb[0], t.accent_rgb[1], t.accent_rgb[2]);
            let card_row = row![
                container(
                    Space::new()
                        .width(Length::Fixed(48.0))
                        .height(Length::Fixed(48.0))
                )
                .style(move |_| container::Style {
                    background: Some(Background::Color(swatch)),
                    border: Border {
                        color: GLASS_BORDER,
                        width: 1.0,
                        radius: 12.0.into(),
                    },
                    ..container::Style::default()
                }),
                column![
                    text(t.title.clone()).size(16).color(Color::WHITE),
                    text(format!("{} • {}", t.artist, t.album))
                        .size(13)
                        .color(TEXT_MUTED),
                ]
                .spacing(4)
                .width(Length::Fill),
                text(format!(
                    "Accent #{:06X} • Rank {}",
                    t.accent_argb & 0x00FF_FFFF,
                    score
                ))
                .size(12)
                .color(TEXT_MUTED),
                button(text(if active { "Playing" } else { "Play" }).size(13))
                    .padding([8, 16])
                    .style(accent_button_style(swatch))
                    .on_press(Message::SelectTrack(idx)),
            ]
            .spacing(14)
            .align_y(Alignment::Center);

            cards = cards.push(
                container(card_row)
                    .padding(14)
                    .width(Length::Fill)
                    .style(glass_card_style),
            );
        }

        container(
            column![
                text("Quick Picks & OKLab Extraction")
                    .size(22)
                    .color(Color::WHITE),
                search,
                Scrollable::new(cards).height(Length::Fill),
            ]
            .spacing(14)
            .width(Length::Fill)
            .height(Length::Fill),
        )
        .padding(20)
        .width(Length::Fill)
        .height(Length::Fill)
        .style(glass_card_style)
        .into()
    }

    fn view_player(&self) -> Element<'_, Message> {
        let track = &self.tracks[self.current_index];
        let swatch = Color::from_rgb8(
            track.accent_rgb[0],
            track.accent_rgb[1],
            track.accent_rgb[2],
        );
        let progress = if self.snapshot.duration_ms > 0 {
            (self.snapshot.position_ms as f32 / self.snapshot.duration_ms as f32).clamp(0.0, 1.0)
        } else {
            0.0
        };

        let artwork_tile = container(
            column![
                image(self.icon_handle.clone())
                    .width(Length::Fixed(88.0))
                    .height(Length::Fixed(88.0)),
                text(format!("{:.0} Hz Synth Demo", track.tone_hz))
                    .size(12)
                    .color(Color::WHITE),
            ]
            .spacing(10)
            .align_x(Alignment::Center),
        )
        .width(Length::Fixed(180.0))
        .height(Length::Fixed(180.0))
        .align_x(Alignment::Center)
        .align_y(Alignment::Center)
        .style(move |_| container::Style {
            background: Some(Background::Color(Color { a: 0.72, ..swatch })),
            border: Border {
                color: Color::from_rgba(1.0, 1.0, 1.0, 0.30),
                width: 1.5,
                radius: 26.0.into(),
            },
            ..container::Style::default()
        });

        let transport = row![
            button(text("Prev").size(14))
                .padding([10, 18])
                .style(nav_button_style(false))
                .on_press(Message::PrevTrack),
            button(
                text(if self.snapshot.is_playing {
                    "Pause"
                } else {
                    "Play"
                })
                .size(15)
            )
            .padding([10, 26])
            .style(accent_button_style(swatch))
            .on_press(Message::TogglePlayPause),
            button(text("Next").size(14))
                .padding([10, 18])
                .style(nav_button_style(false))
                .on_press(Message::NextTrack),
        ]
        .spacing(12)
        .align_y(Alignment::Center);

        let dsp_controls = container(
            column![
                row![
                    text(format!("Tempo: {:.2}x", self.snapshot.tempo))
                        .size(14)
                        .width(Length::Fixed(130.0)),
                    Slider::new(0.5_f32..=2.0_f32, self.snapshot.tempo, Message::SetTempo)
                        .step(0.05_f32),
                ]
                .spacing(12)
                .align_y(Alignment::Center),
                row![
                    text(format!("Pitch: {:+} st", self.snapshot.pitch_semitones))
                        .size(14)
                        .width(Length::Fixed(130.0)),
                    Slider::new(
                        -12_i32..=12_i32,
                        self.snapshot.pitch_semitones,
                        Message::SetPitch
                    ),
                ]
                .spacing(12)
                .align_y(Alignment::Center),
                row![
                    text(format!("Crossfade: {} s", self.snapshot.crossfade_seconds))
                        .size(14)
                        .width(Length::Fixed(130.0)),
                    Slider::new(
                        0_i32..=12_i32,
                        self.snapshot.crossfade_seconds,
                        Message::SetCrossfade
                    ),
                ]
                .spacing(12)
                .align_y(Alignment::Center),
                row![
                    text(format!("Volume: {:.0}%", self.snapshot.volume * 100.0))
                        .size(14)
                        .width(Length::Fixed(130.0)),
                    Slider::new(0.0_f32..=1.0_f32, self.snapshot.volume, Message::SetVolume)
                        .step(0.02_f32),
                ]
                .spacing(12)
                .align_y(Alignment::Center),
                toggler(self.snapshot.normalize_volume)
                    .label("Loudness Normalization (-18 dB cap)")
                    .on_toggle(Message::ToggleNormalize),
            ]
            .spacing(12),
        )
        .padding(16)
        .width(Length::Fill)
        .style(glass_card_style);

        container(
            column![
                row![
                    artwork_tile,
                    column![
                        text(track.title.clone()).size(26).color(Color::WHITE),
                        text(format!("{} — {}", track.artist, track.album))
                            .size(15)
                            .color(TEXT_MUTED),
                        Space::new().height(Length::Fixed(8.0)),
                        progress_bar(0.0..=1.0, progress),
                        text(format!(
                            "{} ms / {} ms • Output {} Hz{}",
                            self.snapshot.position_ms,
                            self.snapshot.duration_ms,
                            self.snapshot.output_sample_rate,
                            if self.snapshot.crossfade_active {
                                " • Crossfading"
                            } else {
                                ""
                            }
                        ))
                        .size(12)
                        .color(TEXT_MUTED),
                        transport,
                    ]
                    .spacing(10)
                    .width(Length::Fill),
                ]
                .spacing(22)
                .align_y(Alignment::Center),
                dsp_controls,
            ]
            .spacing(18),
        )
        .padding(22)
        .width(Length::Fill)
        .height(Length::Fill)
        .style(glass_card_style)
        .into()
    }

    fn view_lyrics(&self) -> Element<'_, Message> {
        let header = row![
            text("Synchronized Lyrics & Romanization")
                .size(20)
                .color(Color::WHITE)
                .width(Length::Fill),
            toggler(self.romanize_enabled)
                .label("Romanize (lindera + ICU4X)")
                .on_toggle(Message::ToggleRomanize),
        ]
        .align_y(Alignment::Center);

        let pos = self.snapshot.position_ms;
        let active_idx = self
            .parsed_lyrics
            .iter()
            .rposition(|line| pos >= line.start_ms)
            .unwrap_or(0);

        let mut list = Column::new().spacing(14);
        for (i, line) in self.parsed_lyrics.iter().enumerate() {
            let is_active = i == active_idx;
            let mut item = Column::new().spacing(4).push(
                text(line.text.clone())
                    .size(if is_active { 22 } else { 17 })
                    .color(if is_active { Color::WHITE } else { TEXT_MUTED }),
            );
            if self.romanize_enabled
                && let Some(Some(rom)) = self.romanized_lines.get(i)
            {
                item = item.push(
                    text(rom.clone())
                        .size(13)
                        .color(Color::from_rgba(0.75, 0.88, 1.0, 0.85)),
                );
            }
            list = list.push(
                Container::new(item)
                    .padding([8, 12])
                    .width(Length::Fill)
                    .style(move |_| container::Style {
                        background: Some(Background::Color(if is_active {
                            Color::from_rgba(1.0, 1.0, 1.0, 0.10)
                        } else {
                            Color::TRANSPARENT
                        })),
                        border: Border {
                            color: Color::TRANSPARENT,
                            width: 0.0,
                            radius: 12.0.into(),
                        },
                        ..container::Style::default()
                    }),
            );
        }

        container(column![header, Scrollable::new(list).height(Length::Fill)].spacing(16))
            .padding(22)
            .width(Length::Fill)
            .height(Length::Fill)
            .style(glass_card_style)
            .into()
    }

    fn view_mini_player(&self, accent_rgb: [f32; 3]) -> Element<'_, Message> {
        let track = &self.tracks[self.current_index];
        let swatch = Color::from_rgb8(
            track.accent_rgb[0],
            track.accent_rgb[1],
            track.accent_rgb[2],
        );
        let glass_backdrop = shader(LiquidGlassPill {
            corner_radius: 28.0,
            press: if self.snapshot.is_playing { 0.35 } else { 0.0 },
            accent_rgb,
            tint_alpha: 0.58,
        })
        .width(Length::Fill)
        .height(Length::Fixed(62.0));

        let bar = container(
            row![
                image(self.icon_handle.clone())
                    .width(Length::Fixed(34.0))
                    .height(Length::Fixed(34.0)),
                column![
                    text(track.title.clone()).size(14).color(Color::WHITE),
                    text(format!(
                        "{} • {:.2}x / {:+}st",
                        track.artist, self.snapshot.tempo, self.snapshot.pitch_semitones
                    ))
                    .size(12)
                    .color(TEXT_MUTED),
                ]
                .spacing(2)
                .width(Length::Fill),
                button(text("Prev").size(13))
                    .padding([6, 12])
                    .style(nav_button_style(false))
                    .on_press(Message::PrevTrack),
                button(
                    text(if self.snapshot.is_playing {
                        "Pause"
                    } else {
                        "Play"
                    })
                    .size(13)
                )
                .padding([6, 16])
                .style(accent_button_style(swatch))
                .on_press(Message::TogglePlayPause),
                button(text("Next").size(13))
                    .padding([6, 12])
                    .style(nav_button_style(false))
                    .on_press(Message::NextTrack),
            ]
            .spacing(10)
            .align_y(Alignment::Center),
        )
        .padding([10, 18])
        .width(Length::Fill)
        .style(glass_pill_style);

        Stack::new()
            .push(glass_backdrop)
            .push(bar)
            .width(Length::Fill)
            .into()
    }
}

fn synthetic_artwork_grid(rgb: [u8; 3]) -> Vec<u32> {
    let mut pixels = Vec::with_capacity(48 * 48);
    let base =
        0xFF00_0000 | (u32::from(rgb[0]) << 16) | (u32::from(rgb[1]) << 8) | u32::from(rgb[2]);
    let secondary = 0xFF00_0000
        | (u32::from(rgb[0] / 2) << 16)
        | (u32::from(rgb[1] / 2) << 8)
        | u32::from(rgb[2] / 2);
    for i in 0..(48 * 48) {
        pixels.push(if i % 3 == 0 { secondary } else { base });
    }
    pixels
}

pub fn demo_tracks() -> Vec<SpikeTrack> {
    let specs = [
        (
            "midnight-city",
            "Nightfall Prism",
            "Record Labs Synth",
            "Pure Rust Session",
            440.0_f32,
            2.5_f64,
            [0x3B, 0x82, 0xF6],
            "[00:00.00]夜明けの光が街を染める\n[00:03.50]Midnight colors drift across the glass\n[00:07.00]音を聴いて心が踊る",
        ),
        (
            "velvet-coral",
            "Coral Horizon",
            "Ambient Quartet",
            "OKLab Drift",
            523.25_f32,
            4.0_f64,
            [0xF4, 0x3F, 0x5E],
            "[00:00.00]달빛 아래 흐르는 멜로디\n[00:04.00]Warm tides shimmer through the dark\n[00:08.00]끝없는 밤을 함께 걸어",
        ),
        (
            "emerald-pulse",
            "Emerald Pulse",
            "Shader Collective",
            "Liquid Glass EP",
            659.25_f32,
            1.5_f64,
            [0x10, 0xB9, 0x81],
            "[00:00.00]星光闪烁在宁静的夜晚\n[00:04.00]Clean glass edges refract the beat\n[00:08.00]Every transient crystal clear",
        ),
        (
            "amber-echo",
            "Amber Echoes",
            "Record Labs Acoustic",
            "Mastered 48kHz",
            392.0_f32,
            5.0_f64,
            [0xF5, 0x9E, 0x0B],
            "[00:00.00]Senja mengalir perlahan di ruang sunyi\n[00:04.00]Smooth crossfades overlapping cleanly\n[00:08.00]Sampai jumpa di nada berikutnya",
        ),
    ];

    specs
        .into_iter()
        .map(
            |(id, title, artist, album, tone_hz, loudness_db, accent_rgb, lyrics)| {
                let pixels = synthetic_artwork_grid(accent_rgb);
                SpikeTrack {
                    id: id.to_string(),
                    title: title.to_string(),
                    artist: artist.to_string(),
                    album: album.to_string(),
                    tone_hz,
                    loudness_db,
                    accent_rgb,
                    ambient_palette: extract_ambient_palette(&pixels),
                    accent_argb: extract_vibrant_argb(&pixels),
                    raw_lyrics: lyrics.to_string(),
                }
            },
        )
        .collect()
}

/// Headless Wave 6 verification covering icon decoding, WGSL shaders, OKLab palette mixing,
/// lyrics parsing/romanization, search ranking, and headless audio engine load.
pub fn run_ui_spike_self_test() -> UiSpikeSelfTestReport {
    let icon_info = decode_app_icon_rgba();
    let (icon_width, icon_height, icon_valid) = match icon_info {
        Ok((rgba, w, h)) => (w, h, rgba.len() == (w as usize) * (h as usize) * 4),
        Err(_) => (0, 0, false),
    };

    let tracks = demo_tracks();
    let first = &tracks[0];
    let second = &tracks[1];
    let mixed = mix_ambient_palettes(&first.ambient_palette, &second.ambient_palette, 0.5);
    let _avg = average_ambient_rgb(&mixed);

    let parsed = rl_lyrics::parse(&first.raw_lyrics);
    let romanized_sample = parsed
        .first()
        .and_then(|line| rl_lyrics::romanize(&line.text));
    let top_score = song_match_score("nightfall", &first.title, &first.artist);

    let headless_player = AudioPlayer::start_headless(48_000);
    let wav = synthesize_test_wav(first.tone_hz, 48_000, 300, 0.4);
    headless_player.load(TrackRequest {
        source: AudioSource::Memory(wav),
        loudness_db: Some(first.loudness_db),
        start_position_ms: 0,
        track_id: None,
    });
    let mut player_ready_after_load = false;
    for _ in 0..50 {
        std::thread::sleep(Duration::from_millis(10));
        if headless_player.snapshot().is_ready {
            player_ready_after_load = true;
            break;
        }
    }

    let caps = detect_current_platform();
    let ok = icon_valid
        && icon_width == 512
        && icon_height == 512
        && !AMBIENT_OKLAB_WGSL.is_empty()
        && !LIQUID_GLASS_WGSL.is_empty()
        && tracks.len() == 4
        && !parsed.is_empty()
        && romanized_sample.is_some()
        && top_score > 0
        && player_ready_after_load;

    UiSpikeSelfTestReport {
        ok,
        icon_width,
        icon_height,
        icon_png_bytes: APP_ICON_PNG.len(),
        icon_ico_bytes: APP_ICON_ICO.len(),
        ambient_shader_bytes: AMBIENT_OKLAB_WGSL.len(),
        liquid_glass_shader_bytes: LIQUID_GLASS_WGSL.len(),
        tracks_count: tracks.len(),
        lyrics_lines_parsed: parsed.len(),
        romanized_sample,
        search_top_score: top_score,
        os_platform: caps.os,
        player_ready_after_load,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ui_spike_self_test_passes_cleanly() {
        let report = run_ui_spike_self_test();
        assert!(report.ok);
        assert_eq!(report.icon_width, 512);
        assert_eq!(report.icon_height, 512);
        assert!(report.player_ready_after_load);
        assert!(report.lyrics_lines_parsed >= 3);
    }
}
