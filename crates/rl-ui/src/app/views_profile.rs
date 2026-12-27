//! KMP 1:1 Profile, Google Login, Music Recognition History, Integrations
//! (Discord RPC, Last.fm, Listen Together + Settings), Settings Menu, and all 9 Settings Subpages.

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

use iced::border::Radius;
use iced::gradient;
use iced::mouse;
use iced::widget::canvas::{
    self, Action as CanvasAction, Canvas, Event as CanvasEvent, Frame, Geometry, Path, Stroke,
};
use iced::widget::{
    Column, Row, Space, button, column, container, image as iced_image, progress_bar, row,
    scrollable, slider, stack, text, text_input,
};
use iced::{
    Alignment, Background, Border, Color, ContentFit, Element, Length, Point, Radians, Rectangle,
    Size,
};
use rl_connect::listen_together::ListenTogetherConnection;
use rl_social::discord::{DiscordPlayback, build_content};
use rl_store::prefs::{ALL_LYRICS_PROVIDERS, ALL_STREAM_SOURCES};

use super::chrome::artwork_box;
use super::runtime::APP_VERSION;
use super::state::{
    ActiveModal, ConfirmKind, Message, RecordLabsApp, Route, SettingsSection, UpdateState,
    day_header_for_ms, lyrics_language_name, lyrics_translation_provider_desc,
    lyrics_translation_provider_name, now_ms, toggle_allowed,
};
use crate::icons::{FONT_BOLD, FONT_MEDIUM, FONT_REGULAR, FONT_SEMIBOLD, Icon, icon_svg};
use crate::theme::{
    self, BLUE_ACCENT, LIKE_RED, TEXT_PRIMARY, TEXT_SECONDARY, TEXT_TERTIARY, UPDATE_RED,
    WARNING_AMBER,
};

// ---------------------------------------------------------------------------
// Shared KMP Layout & Setting Primitives (`SettingsPages.kt`)
// ---------------------------------------------------------------------------

fn page_shell<'a>(
    app: &'a RecordLabsApp,
    content: impl Into<Element<'a, Message>>,
) -> Element<'a, Message> {
    let compact = app.is_compact_layout();
    let has_compact_hdr = compact && app.has_compact_settings_header();
    let (safe_top, safe_right, safe_bar_bottom, safe_left) = app.safe_bar_insets();
    let h_pad: f32 = if compact { 16.0 } else { 28.0 };
    let top_pad: f32 = (if has_compact_hdr {
        76.0
    } else if compact {
        16.0
    } else {
        82.0
    }) + safe_top;
    let bottom_pad: f32 = (if compact { 172.0 } else { 118.0 }) + safe_bar_bottom;
    let body = container(
        container(content.into())
            .width(Length::Fill)
            .max_width(980.0),
    )
    .width(Length::Fill)
    .align_x(Alignment::Center)
    .padding(theme::pad4(
        top_pad,
        h_pad + safe_right,
        bottom_pad,
        h_pad + safe_left,
    ));

    super::views_browse::vertical_drag_scrollable(
        scrollable(body)
            .id(super::views_browse::home_scroll_id())
            .width(Length::Fill)
            .height(Length::Fill)
            .direction(theme::page_scrollbar_direction())
            .style(theme::page_scrollbar_style)
            .on_scroll(|vp| Message::PageScrolled(vp.absolute_offset().y)),
        None,
    )
}

fn settings_page_header<'a>(
    app: &'a RecordLabsApp,
    icon: Icon,
    title: &'a str,
    subtitle: impl Into<String>,
    trailing: Option<Element<'a, Message>>,
) -> Element<'a, Message> {
    let compact = app.is_compact_layout();
    if compact && app.has_compact_settings_header() {
        return Space::new().width(0).height(0).into();
    }
    let accent = app.effective_accent();
    let mut header = Row::new()
        .spacing(if compact { 10 } else { 14 })
        .align_y(Alignment::Center);
    if compact {
        if !app.back_stack.is_empty() && app.route != Route::Profile {
            header = header.push(
                button(
                    container(icon_svg(Icon::ArrowBack, 20.0, TEXT_PRIMARY))
                        .width(Length::Fixed(38.0))
                        .height(Length::Fixed(38.0))
                        .align_x(Alignment::Center)
                        .align_y(Alignment::Center),
                )
                .padding(0)
                .style(|_, s| theme::circle_glass_btn(false, s))
                .on_press(Message::NavigateBack),
            );
        }
    } else {
        let tile = container(icon_svg(icon, 22.0, accent))
            .width(Length::Fixed(48.0))
            .height(Length::Fixed(48.0))
            .align_x(Alignment::Center)
            .align_y(Alignment::Center)
            .style(move |_| container::Style {
                background: Some(Background::Color(Color::from_rgba(1.0, 1.0, 1.0, 0.08))),
                border: Border {
                    color: Color::from_rgba(1.0, 1.0, 1.0, 0.12),
                    width: 1.0,
                    radius: Radius::from(14.0),
                },
                ..Default::default()
            });
        header = header.push(tile);
    }

    let sub_str = subtitle.into();
    let mut titles = Column::new().spacing(2).width(Length::Fill).push(
        text(title)
            .font(FONT_SEMIBOLD)
            .size(if compact { 22 } else { 26 })
            .color(TEXT_PRIMARY),
    );
    if !sub_str.is_empty() {
        titles = titles.push(
            text(sub_str)
                .font(FONT_REGULAR)
                .size(13)
                .color(TEXT_SECONDARY),
        );
    }

    header = header.push(titles);
    if let Some(t) = trailing {
        header = header.push(t);
    }
    header.width(Length::Fill).into()
}

struct GroupEntry<'a> {
    indented: bool,
    element: Element<'a, Message>,
}

fn entry<'a>(indented: bool, element: Element<'a, Message>) -> GroupEntry<'a> {
    GroupEntry { indented, element }
}

fn settings_group<'a>(title: &'a str, items: Vec<GroupEntry<'a>>) -> Element<'a, Message> {
    let mut card = Column::new().spacing(0).width(Length::Fill);
    let total = items.len();
    for (idx, item) in items.into_iter().enumerate() {
        card = card.push(item.element);
        if idx + 1 < total {
            let left_pad = if item.indented { 64.0 } else { 16.0 };
            card = card.push(
                container(
                    container(Space::new().width(Length::Fill).height(1))
                        .width(Length::Fill)
                        .height(Length::Fixed(1.0))
                        .style(|_| container::Style {
                            background: Some(Background::Color(Color::from_rgba(
                                1.0, 1.0, 1.0, 0.06,
                            ))),
                            ..Default::default()
                        }),
                )
                .padding(theme::pad4(0.0, 16.0, 0.0, left_pad)),
            );
        }
    }
    column![
        container(
            text(title)
                .font(FONT_SEMIBOLD)
                .size(12)
                .color(TEXT_SECONDARY),
        )
        .padding([0, 6]),
        container(card)
            .width(Length::Fill)
            .style(theme::settings_group_style_kmp),
    ]
    .spacing(8)
    .width(Length::Fill)
    .into()
}

fn value_pill<'a>(label: String, enabled: bool) -> Element<'a, Message> {
    let fg = if enabled {
        TEXT_PRIMARY
    } else {
        Color::from_rgba(1.0, 1.0, 1.0, 0.40)
    };
    container(text(label).font(FONT_MEDIUM).size(12).color(fg))
        .padding([4, 10])
        .style(|_| container::Style {
            background: Some(Background::Color(Color::from_rgba(1.0, 1.0, 1.0, 0.07))),
            border: Border {
                radius: Radius::from(999.0),
                ..Default::default()
            },
            ..Default::default()
        })
        .into()
}

fn update_badge<'a>(count: usize) -> Element<'a, Message> {
    let label = if count > 9 {
        "9+".to_string()
    } else {
        count.to_string()
    };
    container(text(label).font(FONT_BOLD).size(11).color(Color::WHITE))
        .padding([2, 7])
        .style(|_| container::Style {
            background: Some(Background::Color(UPDATE_RED)),
            border: Border {
                radius: Radius::from(999.0),
                ..Default::default()
            },
            ..Default::default()
        })
        .into()
}

#[allow(clippy::too_many_arguments)]
fn setting_row<'a>(
    icon: Option<Icon>,
    title: impl Into<String>,
    subtitle: impl Into<String>,
    value: Option<String>,
    badge: Option<usize>,
    chevron: bool,
    enabled: bool,
    on_press: Option<Message>,
) -> GroupEntry<'a> {
    let title_str = title.into();
    let sub_str = subtitle.into();
    let alpha = if enabled { 1.0 } else { 0.45 };
    let title_color = Color::from_rgba(1.0, 1.0, 1.0, alpha);
    let sub_color = Color::from_rgba(1.0, 1.0, 1.0, 0.65 * alpha);
    let has_icon = icon.is_some();

    let mut content = Row::new().spacing(12).align_y(Alignment::Center);
    if let Some(ic) = icon {
        content = content.push(
            container(icon_svg(
                ic,
                18.0,
                Color::from_rgba(1.0, 1.0, 1.0, 0.88 * alpha),
            ))
            .width(Length::Fixed(36.0))
            .height(Length::Fixed(36.0))
            .align_x(Alignment::Center)
            .align_y(Alignment::Center)
            .style(|_| container::Style {
                background: Some(Background::Color(Color::from_rgba(1.0, 1.0, 1.0, 0.06))),
                border: Border {
                    radius: Radius::from(10.0),
                    ..Default::default()
                },
                ..Default::default()
            }),
        );
    }

    let mut text_col = Column::new().spacing(2).width(Length::Fill).push(
        text(title_str)
            .font(FONT_MEDIUM)
            .size(14)
            .color(title_color),
    );
    if !sub_str.is_empty() {
        text_col = text_col.push(text(sub_str).font(FONT_REGULAR).size(12).color(sub_color));
    }
    content = content.push(text_col);

    if let Some(v) = value {
        content = content.push(value_pill(v, enabled));
    }
    if let Some(b) = badge.filter(|n| *n > 0) {
        content = content.push(update_badge(b));
    }
    if chevron {
        content = content.push(icon_svg(
            Icon::ChevronRight,
            16.0,
            Color::from_rgba(1.0, 1.0, 1.0, 0.35 * alpha),
        ));
    }

    let inner = container(content).padding([13, 16]).width(Length::Fill);
    let el: Element<'a, Message> = if enabled && let Some(msg) = on_press {
        button(inner)
            .width(Length::Fill)
            .padding(0)
            .style(|_, s| theme::row_btn_style(false, s))
            .on_press(msg)
            .into()
    } else {
        inner.into()
    };
    entry(has_icon, el)
}

fn static_switch<'a>(checked: bool, enabled: bool, accent: Color) -> Element<'a, Message> {
    let alpha = if enabled { 1.0 } else { 0.40 };
    let track_color = if checked {
        Color::from_rgba(accent.r, accent.g, accent.b, alpha)
    } else {
        Color::from_rgba(1.0, 1.0, 1.0, 0.18 * alpha)
    };
    let thumb_color = if checked {
        if theme::is_light_color(accent) {
            Color::from_rgba(0.149, 0.157, 0.180, alpha)
        } else {
            Color::from_rgba(1.0, 1.0, 1.0, alpha)
        }
    } else {
        Color::from_rgba(0.812, 0.816, 0.831, alpha)
    };
    let thumb = container(Space::new().width(18).height(18)).style(move |_| container::Style {
        background: Some(Background::Color(thumb_color)),
        border: Border {
            radius: Radius::from(999.0),
            ..Default::default()
        },
        ..Default::default()
    });
    let track_inner = if checked {
        row![Space::new().width(Length::Fill).height(1), thumb]
    } else {
        row![thumb, Space::new().width(Length::Fill).height(1)]
    }
    .align_y(Alignment::Center);

    container(track_inner)
        .width(Length::Fixed(44.0))
        .height(Length::Fixed(24.0))
        .padding(3)
        .align_y(Alignment::Center)
        .style(move |_| container::Style {
            background: Some(Background::Color(track_color)),
            border: Border {
                color: Color::from_rgba(1.0, 1.0, 1.0, 0.12 * alpha),
                width: 1.0,
                radius: Radius::from(999.0),
            },
            ..Default::default()
        })
        .into()
}

fn setting_toggle<'a>(
    icon: Option<Icon>,
    title: impl Into<String>,
    subtitle: impl Into<String>,
    checked: bool,
    enabled: bool,
    accent: Color,
    msg: Message,
) -> GroupEntry<'a> {
    let title_str = title.into();
    let sub_str = subtitle.into();
    let alpha = if enabled { 1.0 } else { 0.45 };
    let has_icon = icon.is_some();

    let mut content = Row::new().spacing(12).align_y(Alignment::Center);
    if let Some(ic) = icon {
        content = content.push(
            container(icon_svg(
                ic,
                18.0,
                Color::from_rgba(1.0, 1.0, 1.0, 0.88 * alpha),
            ))
            .width(Length::Fixed(36.0))
            .height(Length::Fixed(36.0))
            .align_x(Alignment::Center)
            .align_y(Alignment::Center)
            .style(|_| container::Style {
                background: Some(Background::Color(Color::from_rgba(1.0, 1.0, 1.0, 0.06))),
                border: Border {
                    radius: Radius::from(10.0),
                    ..Default::default()
                },
                ..Default::default()
            }),
        );
    }

    let mut text_col = Column::new().spacing(2).width(Length::Fill).push(
        text(title_str)
            .font(FONT_MEDIUM)
            .size(14)
            .color(Color::from_rgba(1.0, 1.0, 1.0, alpha)),
    );
    if !sub_str.is_empty() {
        text_col = text_col.push(
            text(sub_str)
                .font(FONT_REGULAR)
                .size(12)
                .color(Color::from_rgba(1.0, 1.0, 1.0, 0.65 * alpha)),
        );
    }

    content = content
        .push(text_col)
        .push(static_switch(checked, enabled, accent));
    let inner = container(content).padding([13, 16]).width(Length::Fill);

    let el: Element<'a, Message> = if enabled {
        button(inner)
            .width(Length::Fill)
            .padding(0)
            .style(|_, s| theme::row_btn_style(false, s))
            .on_press(msg)
            .into()
    } else {
        inner.into()
    };
    entry(has_icon, el)
}

#[allow(clippy::too_many_arguments)]
fn setting_slider<'a>(
    app: &'a RecordLabsApp,
    title: impl Into<String>,
    subtitle: impl Into<String>,
    value_label: String,
    value: f32,
    range: std::ops::RangeInclusive<f32>,
    step: f32,
    on_change: impl Fn(f32) -> Message + 'a,
    reset_msg: Option<Message>,
) -> GroupEntry<'a> {
    let title_str = title.into();
    let sub_str = subtitle.into();
    let accent = app.effective_accent();
    let classic = app.seek_bar_style == "classic";

    let mut top = row![
        column![
            text(title_str)
                .font(FONT_MEDIUM)
                .size(14)
                .color(TEXT_PRIMARY),
        ]
        .spacing(2)
        .width(Length::Fill),
        value_pill(value_label, true),
    ]
    .spacing(8)
    .align_y(Alignment::Center);

    if let Some(rm) = reset_msg {
        top = top.push(
            button(
                text("Reset")
                    .font(FONT_SEMIBOLD)
                    .size(12)
                    .color(BLUE_ACCENT),
            )
            .padding([4, 8])
            .style(|_, s| theme::icon_btn_style(s))
            .on_press(rm),
        );
    }

    let mut col = Column::new().spacing(8).width(Length::Fill).push(top);
    if !sub_str.is_empty() {
        col = col.push(
            text(sub_str)
                .font(FONT_REGULAR)
                .size(12)
                .color(TEXT_SECONDARY),
        );
    }
    col = col.push(
        slider(range, value, on_change)
            .step(step)
            .style(move |t, s| {
                if classic {
                    theme::classic_slider_style(accent)(t, s)
                } else {
                    theme::modern_slider_style(accent)(t, s)
                }
            }),
    );

    entry(
        false,
        container(col).padding([14, 16]).width(Length::Fill).into(),
    )
}

// ---------------------------------------------------------------------------
// 1. Profile Root (`ProfileHomePage` in `Main.kt`)
// ---------------------------------------------------------------------------

pub fn view_profile<'a>(app: &'a RecordLabsApp) -> Element<'a, Message> {
    let accent = app.effective_accent();
    let update_count = usize::from(app.available_update.is_some());

    let account_hero = if app.account_signed_in {
        let name = app
            .account_profile
            .as_ref()
            .map(|p| p.name.as_str())
            .filter(|s| !s.is_empty())
            .unwrap_or("YouTube Music Account");
        let subtitle = app
            .account_profile
            .as_ref()
            .and_then(|p| {
                p.channel_handle
                    .as_deref()
                    .filter(|s| !s.is_empty())
                    .or_else(|| p.email.as_deref().filter(|s| !s.is_empty()))
            })
            .unwrap_or("YouTube Music connected");
        let avatar: Element<'a, Message> = if let Some(url) = app
            .account_profile
            .as_ref()
            .and_then(|p| p.photo_url.as_deref())
        {
            if let Some(handle) = app.artwork_handle(Some(url)) {
                iced::widget::image(handle)
                    .width(Length::Fixed(42.0))
                    .height(Length::Fixed(42.0))
                    .content_fit(iced::ContentFit::Cover)
                    .border_radius(999.0)
                    .into()
            } else {
                artwork_box(app, Some(url), 42.0, 999.0, Icon::Person)
            }
        } else {
            container(icon_svg(Icon::Person, 24.0, accent))
                .width(Length::Fixed(42.0))
                .height(Length::Fixed(42.0))
                .align_x(Alignment::Center)
                .align_y(Alignment::Center)
                .style(|_| container::Style {
                    background: Some(Background::Color(Color::from_rgba(1.0, 1.0, 1.0, 0.08))),
                    border: Border {
                        radius: Radius::from(999.0),
                        ..Default::default()
                    },
                    ..Default::default()
                })
                .into()
        };

        let name_col = column![
            text(name).font(FONT_SEMIBOLD).size(16).color(TEXT_PRIMARY),
            text(subtitle)
                .font(FONT_REGULAR)
                .size(12.5)
                .color(TEXT_SECONDARY),
        ]
        .spacing(2)
        .width(Length::Fill);
        let actions_row = row![
            button(
                text("Switch account")
                    .font(FONT_SEMIBOLD)
                    .size(13)
                    .wrapping(text::Wrapping::None)
                    .color(TEXT_PRIMARY),
            )
            .padding([9, 14])
            .style(|_, s| theme::glass_pill_btn(false, None, s))
            .on_press(Message::Navigate(Route::GoogleLogin)),
            button(
                text("Logout")
                    .font(FONT_SEMIBOLD)
                    .size(13)
                    .wrapping(text::Wrapping::None)
                    .color(TEXT_PRIMARY),
            )
            .padding([9, 16])
            .style(|_, s| theme::glass_pill_btn(false, None, s))
            .on_press(Message::SignOutGoogle),
        ]
        .spacing(8)
        .align_y(Alignment::Center);
        let narrow_hero = app.is_compact_layout() || app.window_size.width < 640.0;
        let hero_body: Element<'a, Message> = if narrow_hero {
            column![
                row![avatar, name_col]
                    .spacing(14)
                    .align_y(Alignment::Center)
                    .width(Length::Fill),
                actions_row,
            ]
            .spacing(12)
            .into()
        } else {
            row![avatar, name_col, actions_row]
                .spacing(14)
                .align_y(Alignment::Center)
                .into()
        };

        container(hero_body)
            .padding([16, 18])
            .width(Length::Fill)
            .style(theme::settings_group_style_kmp)
    } else {
        container(
            row![
                container(icon_svg(Icon::Person, 22.0, accent))
                    .width(Length::Fixed(42.0))
                    .height(Length::Fixed(42.0))
                    .align_x(Alignment::Center)
                    .align_y(Alignment::Center)
                    .style(|_| container::Style {
                        background: Some(Background::Color(Color::from_rgba(1.0, 1.0, 1.0, 0.08))),
                        border: Border {
                            radius: Radius::from(999.0),
                            ..Default::default()
                        },
                        ..Default::default()
                    }),
                column![
                    text("Not signed in")
                        .font(FONT_SEMIBOLD)
                        .size(16)
                        .color(TEXT_PRIMARY),
                    text("Login to sync your Record Labs account")
                        .font(FONT_REGULAR)
                        .size(12)
                        .color(TEXT_SECONDARY),
                ]
                .spacing(2)
                .width(Length::Fill),
                button(
                    text("Login")
                        .font(FONT_SEMIBOLD)
                        .size(13)
                        .color(Color::from_rgb(0.067, 0.067, 0.078)),
                )
                .padding([9, 18])
                .style(|_, s| theme::dialog_pill_btn(true, s))
                .on_press(Message::Navigate(Route::GoogleLogin)),
            ]
            .spacing(14)
            .align_y(Alignment::Center),
        )
        .padding([16, 18])
        .width(Length::Fill)
        .style(theme::settings_group_style_kmp)
    };

    let account_group = settings_group(
        "Account",
        vec![
            setting_toggle(
                Some(Icon::Public),
                "More content",
                "Use your account for personalized Home recommendations",
                app.show_more_content,
                true,
                accent,
                Message::ToggleShowMoreContent(!app.show_more_content),
            ),
            setting_toggle(
                Some(Icon::Sync),
                "Auto-sync with account",
                "Keep your library synchronized",
                app.auto_sync_library,
                true,
                accent,
                Message::ToggleAutoSync(!app.auto_sync_library),
            ),
        ],
    );

    let music_group = settings_group(
        "Music",
        vec![setting_row(
            Some(Icon::GraphicEq),
            "Music Recognition History",
            "Songs you recognized, by date",
            if app.recognition_history.is_empty() {
                None
            } else {
                Some(app.recognition_history.len().to_string())
            },
            None,
            true,
            true,
            Some(Message::Navigate(Route::RecognitionHistory)),
        )],
    );

    let services_group = settings_group(
        "Services",
        vec![
            setting_row(
                Some(Icon::Link),
                "Integrations",
                "Discord, Last.fm and Listen Together",
                None,
                None,
                true,
                true,
                Some(Message::Navigate(Route::ProfileIntegrations)),
            ),
            setting_row(
                Some(Icon::Settings),
                "Settings",
                "Appearance, playback and app preferences",
                None,
                (update_count > 0).then_some(update_count),
                true,
                true,
                Some(Message::Navigate(Route::SettingsMenu)),
            ),
        ],
    );

    let mut profile_col = column![
        settings_page_header(
            app,
            Icon::Person,
            "Profile",
            "Account, music history, and preferences",
            None,
        ),
        account_hero,
        super::views_recap::view_profile_recap_card(app),
        account_group,
    ]
    .spacing(20);

    if app.account_signed_in {
        let peers_n = app.connect_devices.len();
        let sync_sub = if peers_n > 0 {
            format!(
                "{peers_n} device(s) connected — Recap, settings, pins & custom lyrics sync automatically"
            )
        } else {
            "Waiting for other Record Labs devices signed into the same account".to_string()
        };

        let mut approve_col = Column::new()
            .spacing(10)
            .push(
                text("Approve a new PC or phone to sign in")
                    .font(FONT_MEDIUM)
                    .size(13.5)
                    .color(TEXT_PRIMARY),
            )
            .push(
                text("On the new device, open Login > Show QR & Code, then scan that QR code or enter its 12-character code below.")
                    .font(FONT_REGULAR)
                    .size(12)
                    .line_height(1.35)
                    .color(TEXT_SECONDARY),
            );

        if cfg!(target_os = "android") {
            approve_col = approve_col.push(
                button(
                    container(
                        row![
                            icon_svg(Icon::QrCode, 17.0, Color::from_rgb(0.067, 0.067, 0.078)),
                            text("Scan QR Code")
                                .font(FONT_SEMIBOLD)
                                .size(13)
                                .color(Color::from_rgb(0.067, 0.067, 0.078)),
                        ]
                        .spacing(8)
                        .align_y(Alignment::Center),
                    )
                    .width(Length::Fill)
                    .height(Length::Fixed(40.0))
                    .align_x(Alignment::Center)
                    .align_y(Alignment::Center),
                )
                .padding([0, 14])
                .width(Length::Fill)
                .style(|_, s| theme::dialog_pill_btn(true, s))
                .on_press_maybe((!app.link_device_busy).then_some(Message::OpenQrScanner)),
            );
        }

        approve_col = approve_col.push(
            row![
                text_input(
                    "Enter pairing code (XXXX-XXXX-XXXX)…",
                    &app.link_device_code_input
                )
                .font(FONT_REGULAR)
                .size(12.5)
                .padding(10)
                .style(theme::glass_input_style)
                .on_input(Message::PairingCodeInputChanged)
                .on_submit(Message::ApproveDevicePairing)
                .width(Length::Fill),
                button(
                    text(if app.link_device_busy {
                        "Sending…"
                    } else {
                        "Approve"
                    })
                    .font(FONT_SEMIBOLD)
                    .size(12.5)
                    .color(Color::from_rgb(0.067, 0.067, 0.078)),
                )
                .padding([10, 16])
                .style(|_, s| theme::dialog_pill_btn(true, s))
                .on_press_maybe(
                    (!app.link_device_busy && !rl_jvm::is_blank(&app.link_device_code_input))
                        .then_some(Message::ApproveDevicePairing),
                ),
            ]
            .spacing(8)
            .align_y(Alignment::Center),
        );

        let mut link_items = vec![
            entry(
                false,
                container(approve_col)
                    .padding([13, 16])
                    .width(Length::Fill)
                    .into(),
            ),
            entry(
                false,
                container(
                    row![
                        icon_svg(Icon::Sync, 18.0, accent),
                        column![
                            text("Record Labs Connect Sync")
                                .font(FONT_MEDIUM)
                                .size(13.5)
                                .color(TEXT_PRIMARY),
                            text(sync_sub)
                                .font(FONT_REGULAR)
                                .size(12)
                                .color(TEXT_SECONDARY),
                        ]
                        .spacing(2)
                        .width(Length::Fill),
                    ]
                    .spacing(12)
                    .align_y(Alignment::Center),
                )
                .padding([12, 16])
                .into(),
            ),
        ];
        if let Some(ref link_msg) = app.link_device_status {
            link_items.push(entry(
                false,
                container(
                    text(link_msg)
                        .font(FONT_MEDIUM)
                        .size(12)
                        .color(TEXT_PRIMARY),
                )
                .padding([10, 16])
                .into(),
            ));
        }
        profile_col = profile_col.push(settings_group("Link another device", link_items));
    }

    if cfg!(any(target_os = "android", target_os = "ios")) {
        let car_title = if cfg!(target_os = "ios") {
            "Apple CarPlay"
        } else {
            "Android Auto"
        };
        let car_sub = if cfg!(target_os = "ios") {
            "Browse library, playlists & Now Playing in your car"
        } else {
            "Browse library, queue & voice search in your car"
        };
        let car_pill = if app.car_connected {
            "Connected"
        } else if app.car_mode_enabled {
            "Enabled"
        } else {
            "Off"
        };
        profile_col = profile_col.push(settings_group(
            "Car",
            vec![setting_row(
                Some(Icon::Car),
                car_title,
                car_sub,
                Some(car_pill.to_string()),
                None,
                true,
                true,
                Some(Message::Navigate(Route::CarIntegration)),
            )],
        ));
    }

    profile_col = profile_col.push(music_group).push(services_group);

    page_shell(app, profile_col)
}

// ---------------------------------------------------------------------------
// 2. Google Login Page (`DesktopGoogleLoginView`)
// ---------------------------------------------------------------------------

struct QrCodeProgram {
    matrix: Vec<Vec<bool>>,
}

impl canvas::Program<Message> for QrCodeProgram {
    type State = ();

    fn draw(
        &self,
        _state: &Self::State,
        renderer: &iced::Renderer,
        _theme: &iced::Theme,
        bounds: Rectangle,
        _cursor: mouse::Cursor,
    ) -> Vec<Geometry> {
        let mut frame = Frame::new(renderer, bounds.size());
        frame.fill(
            &Path::rounded_rectangle(Point::ORIGIN, bounds.size(), 12.0.into()),
            Color::WHITE,
        );
        let n = self.matrix.len();
        if n == 0 {
            return vec![frame.into_geometry()];
        }
        let side = bounds.width.min(bounds.height);
        let pad = (side * 0.08).max(8.0);
        let mod_sz = ((side - pad * 2.0) / (n as f32)).max(1.0);
        let dark = Color::from_rgb(0.06, 0.06, 0.08);
        for (r, row) in self.matrix.iter().enumerate() {
            for (c, &on) in row.iter().enumerate() {
                if on {
                    frame.fill_rectangle(
                        Point::new(pad + (c as f32) * mod_sz, pad + (r as f32) * mod_sz),
                        Size::new(mod_sz.ceil(), mod_sz.ceil()),
                        dark,
                    );
                }
            }
        }
        vec![frame.into_geometry()]
    }
}

struct QrSilhouetteProgram;

impl canvas::Program<Message> for QrSilhouetteProgram {
    type State = ();

    fn draw(
        &self,
        _state: &Self::State,
        renderer: &iced::Renderer,
        _theme: &iced::Theme,
        bounds: Rectangle,
        _cursor: mouse::Cursor,
    ) -> Vec<Geometry> {
        let mut frame = Frame::new(renderer, bounds.size());
        frame.fill(
            &Path::rounded_rectangle(Point::ORIGIN, bounds.size(), 16.0.into()),
            Color::from_rgba(1.0, 1.0, 1.0, 0.035),
        );
        frame.stroke(
            &Path::rounded_rectangle(
                Point::new(0.5, 0.5),
                Size::new(
                    (bounds.width - 1.0).max(1.0),
                    (bounds.height - 1.0).max(1.0),
                ),
                16.0.into(),
            ),
            canvas::Stroke::default()
                .with_color(Color::from_rgba(1.0, 1.0, 1.0, 0.09))
                .with_width(1.0),
        );

        let n = 21usize;
        let side = bounds.width.min(bounds.height);
        let pad = (side * 0.11).max(16.0);
        let cell = ((side - pad * 2.0) / (n as f32)).max(2.0);
        let mod_w = (cell * 0.78).max(1.5);
        let mod_off = (cell - mod_w) * 0.5;
        let radius = (mod_w * 0.24).max(1.0);

        let in_finder = |r: usize, c: usize, tr: usize, tc: usize| -> Option<bool> {
            if r < tr || r >= tr + 7 || c < tc || c >= tc + 7 {
                return None;
            }
            let dr = r - tr;
            let dc = c - tc;
            let on = dr == 0
                || dr == 6
                || dc == 0
                || dc == 6
                || ((2..=4).contains(&dr) && (2..=4).contains(&dc));
            Some(on)
        };

        for r in 0..n {
            for c in 0..n {
                let is_finder_zone =
                    (r < 8 && c < 8) || (r < 8 && c >= n - 8) || (r >= n - 8 && c < 8);
                let finder_pixel = in_finder(r, c, 0, 0)
                    .or_else(|| in_finder(r, c, 0, n - 7))
                    .or_else(|| in_finder(r, c, n - 7, 0));
                let draw_mod = if let Some(on) = finder_pixel {
                    on
                } else if is_finder_zone {
                    false
                } else {
                    // Deterministic pseudo-QR silhouette pattern
                    let hash = (r as u32)
                        .wrapping_mul(73)
                        .wrapping_add((c as u32).wrapping_mul(137))
                        ^ ((r * c) as u32).wrapping_mul(31);
                    hash % 11 < 5
                };
                if !draw_mod {
                    continue;
                }
                let cx = (c as f32 + 0.5) / (n as f32) - 0.5;
                let cy = (r as f32 + 0.5) / (n as f32) - 0.5;
                let center_dist = (cx * cx + cy * cy).sqrt();
                let center_clear = ((center_dist - 0.14) / 0.24).clamp(0.18, 1.0);
                let alpha = if finder_pixel.is_some() {
                    0.20
                } else {
                    0.14 * center_clear
                };
                let px = pad + (c as f32) * cell + mod_off;
                let py = pad + (r as f32) * cell + mod_off;
                frame.fill(
                    &Path::rounded_rectangle(
                        Point::new(px, py),
                        Size::new(mod_w, mod_w),
                        radius.into(),
                    ),
                    Color::from_rgba(1.0, 1.0, 1.0, alpha),
                );
            }
        }

        vec![frame.into_geometry()]
    }
}

pub fn view_google_login<'a>(app: &'a RecordLabsApp) -> Element<'a, Message> {
    let split = !app.is_compact_layout() && app.window_size.width >= 760.0;
    let default_browser_name = app
        .runtime
        .browsers
        .iter()
        .find(|b| b.is_default)
        .or_else(|| app.runtime.browsers.first())
        .map(|b| b.name.as_str());

    let brand_row = row![
        container(icon_svg(Icon::LibraryMusic, 14.0, BLUE_ACCENT))
            .width(Length::Fixed(24.0))
            .height(Length::Fixed(24.0))
            .align_x(Alignment::Center)
            .align_y(Alignment::Center)
            .style(|_| container::Style {
                background: Some(Background::Color(Color::from_rgba(0.29, 0.56, 0.99, 0.14))),
                border: Border {
                    color: Color::from_rgba(0.29, 0.56, 0.99, 0.28),
                    width: 1.0,
                    radius: Radius::from(7.0),
                },
                ..Default::default()
            }),
        text("RECORD LABS")
            .font(FONT_SEMIBOLD)
            .size(11)
            .color(TEXT_TERTIARY),
    ]
    .spacing(8)
    .align_y(Alignment::Center);

    let cta_label = if app.login_busy {
        if cfg!(any(
            target_os = "android",
            target_os = "ios",
            target_os = "macos"
        )) {
            "Waiting for Google sign-in…".to_string()
        } else {
            "Waiting for browser…".to_string()
        }
    } else {
        "Login with Google".to_string()
    };
    let cta_icon = if app.login_busy {
        Icon::Sync
    } else {
        Icon::Public
    };
    let mut primary_btn = button(
        container(
            row![
                icon_svg(cta_icon, 18.0, Color::from_rgb(0.05, 0.055, 0.07)),
                text(cta_label)
                    .font(FONT_SEMIBOLD)
                    .size(14.5)
                    .color(Color::from_rgb(0.05, 0.055, 0.07)),
                if app.login_busy {
                    Element::from(Space::new().width(0).height(0))
                } else {
                    Element::from(icon_svg(
                        Icon::OpenInNew,
                        15.0,
                        Color::from_rgba(0.05, 0.055, 0.07, 0.65),
                    ))
                },
            ]
            .spacing(10)
            .align_y(Alignment::Center),
        )
        .width(Length::Fill)
        .height(Length::Fixed(46.0))
        .align_x(Alignment::Center)
        .align_y(Alignment::Center),
    )
    .padding([0, 18])
    .width(Length::Fill)
    .style(move |_, status| {
        let hovered = matches!(status, button::Status::Hovered | button::Status::Pressed);
        let bg = if app.login_busy {
            Color::from_rgb(0.84, 0.86, 0.90)
        } else if hovered {
            Color::from_rgb(0.92, 0.94, 0.97)
        } else {
            Color::WHITE
        };
        button::Style {
            background: Some(Background::Color(bg)),
            text_color: Color::from_rgb(0.05, 0.055, 0.07),
            border: Border {
                radius: Radius::from(12.0),
                ..Default::default()
            },
            ..Default::default()
        }
    });
    if !app.login_busy {
        primary_btn = primary_btn.on_press(Message::StartDefaultBrowserLogin);
    }

    let browser_caption = if cfg!(target_os = "macos") {
        "Opens Safari (WebKit) sign-in inside Record Labs · Works without Chrome or Brave"
            .to_string()
    } else if cfg!(any(target_os = "android", target_os = "ios")) {
        "Opens Google sign-in inside the app · Sign in with your Google account to sync YouTube Music"
            .to_string()
    } else if let Some(bname) = default_browser_name {
        format!("Opens in {bname} · Choose a saved Google account or add another")
    } else {
        "No supported Chromium browser detected automatically. Use QR or paste cookie below."
            .to_string()
    };

    let mut left_col = Column::new()
        .spacing(14)
        .width(Length::Fill)
        .push(brand_row)
        .push(
            column![
                text("Sign in to Record Labs")
                    .font(FONT_BOLD)
                    .size(23)
                    .color(TEXT_PRIMARY),
                text("Sync your YouTube Music library, mixes, and preferences seamlessly.")
                    .font(FONT_REGULAR)
                    .size(13.5)
                    .line_height(1.4)
                    .color(TEXT_SECONDARY),
            ]
            .spacing(6),
        )
        .push(Space::new().width(1).height(4))
        .push(primary_btn)
        .push(
            text(browser_caption)
                .font(FONT_REGULAR)
                .size(12)
                .color(TEXT_TERTIARY),
        );

    if let Some(ref status) = app.login_status {
        left_col = left_col.push(
            container(
                row![
                    icon_svg(Icon::Sync, 14.0, BLUE_ACCENT),
                    text(status)
                        .font(FONT_MEDIUM)
                        .size(12)
                        .color(TEXT_PRIMARY)
                        .width(Length::Fill),
                ]
                .spacing(8)
                .align_y(Alignment::Center),
            )
            .padding([9, 12])
            .width(Length::Fill)
            .style(|_| container::Style {
                background: Some(Background::Color(Color::from_rgba(1.0, 1.0, 1.0, 0.045))),
                border: Border {
                    color: Color::from_rgba(1.0, 1.0, 1.0, 0.08),
                    width: 1.0,
                    radius: Radius::from(10.0),
                },
                ..Default::default()
            }),
        );
    }

    if app.login_busy {
        let cancel_label = if cfg!(any(
            target_os = "android",
            target_os = "ios",
            target_os = "macos"
        )) {
            "Cancel Google sign-in"
        } else {
            "Cancel browser sign-in"
        };
        left_col = left_col.push(
            button(
                container(
                    text(cancel_label)
                        .font(FONT_MEDIUM)
                        .size(12.5)
                        .color(TEXT_PRIMARY),
                )
                .width(Length::Fill)
                .height(Length::Fixed(38.0))
                .align_x(Alignment::Center)
                .align_y(Alignment::Center),
            )
            .padding([0, 14])
            .width(Length::Fill)
            .style(|_, s| theme::glass_pill_btn(false, None, s))
            .on_press(Message::CancelBrowserLogin),
        );
    }

    let mut utility_row = Row::new().spacing(14).align_y(Alignment::Center);
    if !app.login_busy && (cfg!(target_os = "macos") || !app.runtime.browsers.is_empty()) {
        utility_row = utility_row.push(
            button(
                text(if cfg!(target_os = "macos") {
                    "Reset sign-in data"
                } else {
                    "Reset browser profile"
                })
                .font(FONT_MEDIUM)
                .size(12)
                .color(TEXT_TERTIARY),
            )
            .padding([4, 2])
            .style(|_, s| theme::icon_btn_style(s))
            .on_press(Message::ClearSavedLoginProfiles),
        );
    }
    utility_row = utility_row.push(
        button(
            text(if app.login_manual_cookie_open {
                "Hide cookie paste"
            } else {
                "Paste cookie instead"
            })
            .font(FONT_MEDIUM)
            .size(12)
            .color(TEXT_SECONDARY),
        )
        .padding([4, 2])
        .style(|_, s| theme::icon_btn_style(s))
        .on_press(Message::ToggleManualCookieInput),
    );
    left_col = left_col
        .push(Space::new().width(1).height(2))
        .push(utility_row);

    if app.login_manual_cookie_open {
        left_col = left_col.push(
            container(
                row![
                    text_input(
                        "Paste Cookie header from music.youtube.com…",
                        &app.pasted_cookie_input
                    )
                    .font(FONT_REGULAR)
                    .size(12)
                    .padding(10)
                    .style(theme::glass_input_style)
                    .on_input(Message::PasteCookieChanged)
                    .on_submit(Message::ApplyPastedCookie)
                    .width(Length::Fill),
                    button(
                        text("Apply")
                            .font(FONT_SEMIBOLD)
                            .size(12)
                            .color(Color::from_rgb(0.05, 0.055, 0.07)),
                    )
                    .padding([9, 14])
                    .style(|_, s| theme::dialog_pill_btn(true, s))
                    .on_press(Message::ApplyPastedCookie),
                ]
                .spacing(8)
                .align_y(Alignment::Center),
            )
            .width(Length::Fill),
        );
    }

    let mut right_col = Column::new()
        .spacing(12)
        .width(Length::Fill)
        .align_x(Alignment::Center);

    if app.pairing_active {
        if let Some(ref matrix) = app.pairing_qr_matrix {
            right_col = right_col.push(
                container(
                    Canvas::new(QrCodeProgram {
                        matrix: matrix.clone(),
                    })
                    .width(Length::Fixed(168.0))
                    .height(Length::Fixed(168.0)),
                )
                .padding(10)
                .style(|_| container::Style {
                    background: Some(Background::Color(Color::WHITE)),
                    border: Border {
                        radius: Radius::from(16.0),
                        ..Default::default()
                    },
                    ..Default::default()
                }),
            );
        }
        if let Some(ref code) = app.pairing_code {
            right_col = right_col.push(
                container(
                    row![
                        text(code).font(FONT_BOLD).size(14.5).color(TEXT_PRIMARY),
                        button(
                            text("Copy")
                                .font(FONT_SEMIBOLD)
                                .size(11.5)
                                .color(Color::from_rgb(0.05, 0.055, 0.07)),
                        )
                        .padding([5, 10])
                        .style(|_, s| theme::dialog_pill_btn(true, s))
                        .on_press(Message::CopyPairingCode),
                    ]
                    .spacing(10)
                    .align_y(Alignment::Center),
                )
                .padding([7, 12])
                .style(|_| container::Style {
                    background: Some(Background::Color(Color::from_rgba(1.0, 1.0, 1.0, 0.05))),
                    border: Border {
                        color: Color::from_rgba(1.0, 1.0, 1.0, 0.10),
                        width: 1.0,
                        radius: Radius::from(10.0),
                    },
                    ..Default::default()
                }),
            );
        }
        if let Some(ref pstatus) = app.pairing_status {
            right_col = right_col.push(
                container(
                    text(pstatus)
                        .font(FONT_MEDIUM)
                        .size(12)
                        .color(TEXT_SECONDARY),
                )
                .align_x(Alignment::Center),
            );
        }
        right_col = right_col.push(
            text("Scan this QR or enter the code in Profile > Link another device on a device that's already signed in.")
                .font(FONT_REGULAR)
                .size(12)
                .line_height(1.35)
                .color(TEXT_TERTIARY)
                .align_x(Alignment::Center),
        );
        right_col = right_col.push(
            button(
                text("Hide QR & Code")
                    .font(FONT_MEDIUM)
                    .size(12)
                    .color(TEXT_SECONDARY),
            )
            .padding([6, 14])
            .style(|_, s| theme::glass_pill_btn(false, None, s))
            .on_press(Message::CancelPairingLogin),
        );
    } else {
        let show_qr_pill = button(
            container(
                row![
                    icon_svg(Icon::QrCode, 15.0, TEXT_PRIMARY),
                    text("Show QR & Code")
                        .font(FONT_SEMIBOLD)
                        .size(12.5)
                        .color(TEXT_PRIMARY),
                ]
                .spacing(7)
                .align_y(Alignment::Center),
            )
            .padding([9, 14])
            .align_x(Alignment::Center)
            .align_y(Alignment::Center),
        )
        .padding(0)
        .style(|_, status| {
            let hovered = matches!(status, button::Status::Hovered | button::Status::Pressed);
            button::Style {
                background: Some(Background::Color(if hovered {
                    Color::from_rgba(0.16, 0.17, 0.21, 0.96)
                } else {
                    Color::from_rgba(0.10, 0.11, 0.14, 0.92)
                })),
                text_color: TEXT_PRIMARY,
                border: Border {
                    color: Color::from_rgba(1.0, 1.0, 1.0, if hovered { 0.34 } else { 0.20 }),
                    width: 1.0,
                    radius: Radius::from(999.0),
                },
                shadow: iced::Shadow {
                    color: Color::from_rgba(0.0, 0.0, 0.0, 0.55),
                    offset: iced::Vector::new(0.0, 6.0),
                    blur_radius: 16.0,
                },
                ..Default::default()
            }
        })
        .on_press(Message::StartPairingLogin);

        let qr_silhouette_box = iced::widget::stack![
            Canvas::new(QrSilhouetteProgram)
                .width(Length::Fixed(188.0))
                .height(Length::Fixed(188.0)),
            container(show_qr_pill)
                .width(Length::Fixed(188.0))
                .height(Length::Fixed(188.0))
                .align_x(Alignment::Center)
                .align_y(Alignment::Center),
        ]
        .width(Length::Fixed(188.0))
        .height(Length::Fixed(188.0));

        right_col = right_col
            .push(qr_silhouette_box)
            .push(
                text("Sign in from another device")
                    .font(FONT_SEMIBOLD)
                    .size(15.5)
                    .color(TEXT_PRIMARY),
            )
            .push(
                text("1. Tap Show QR & Code on this device.\n2. On your already signed-in phone or PC, open Profile > Link another device to scan this QR or enter the code.")
                    .font(FONT_REGULAR)
                    .size(12.5)
                    .line_height(1.4)
                    .color(TEXT_SECONDARY)
                    .align_x(Alignment::Center),
            );
    }

    let auth_surface = move |_: &iced::Theme| container::Style {
        background: Some(Background::Color(Color::from_rgb(0.078, 0.080, 0.095))),
        border: Border {
            color: Color::from_rgba(1.0, 1.0, 1.0, 0.09),
            width: 1.0,
            radius: Radius::from(22.0),
        },
        shadow: iced::Shadow {
            color: Color::from_rgba(0.0, 0.0, 0.0, 0.50),
            offset: iced::Vector::new(0.0, 16.0),
            blur_radius: 36.0,
        },
        ..Default::default()
    };

    let card_inner: Element<'a, Message> = if split {
        row![
            container(left_col)
                .width(Length::FillPortion(55))
                .padding([32, 32])
                .align_y(Alignment::Center),
            container(Space::new().width(1).height(260)).style(|_| container::Style {
                background: Some(Background::Color(Color::from_rgba(1.0, 1.0, 1.0, 0.08))),
                ..Default::default()
            }),
            container(right_col)
                .width(Length::FillPortion(45))
                .padding([32, 28])
                .align_x(Alignment::Center)
                .align_y(Alignment::Center),
        ]
        .align_y(Alignment::Center)
        .width(Length::Fill)
        .into()
    } else {
        column![
            container(left_col).width(Length::Fill).padding([24, 22]),
            container(
                row![
                    container(Space::new().width(Length::Fill).height(1)).style(|_| {
                        container::Style {
                            background: Some(Background::Color(Color::from_rgba(
                                1.0, 1.0, 1.0, 0.08,
                            ))),
                            ..Default::default()
                        }
                    }),
                    text("OR").font(FONT_SEMIBOLD).size(11).color(TEXT_TERTIARY),
                    container(Space::new().width(Length::Fill).height(1)).style(|_| {
                        container::Style {
                            background: Some(Background::Color(Color::from_rgba(
                                1.0, 1.0, 1.0, 0.08,
                            ))),
                            ..Default::default()
                        }
                    }),
                ]
                .spacing(12)
                .align_y(Alignment::Center),
            )
            .padding([0, 22])
            .width(Length::Fill),
            container(right_col)
                .width(Length::Fill)
                .padding([24, 22])
                .align_x(Alignment::Center),
        ]
        .width(Length::Fill)
        .into()
    };

    let mut page_col = Column::new().spacing(14).width(Length::Fill);
    if !app.back_stack.is_empty() && app.is_compact_layout() {
        page_col = page_col.push(
            row![
                button(
                    container(icon_svg(Icon::ArrowBack, 19.0, TEXT_PRIMARY))
                        .width(Length::Fixed(38.0))
                        .height(Length::Fixed(38.0))
                        .align_x(Alignment::Center)
                        .align_y(Alignment::Center),
                )
                .padding(0)
                .style(|_, s| theme::circle_glass_btn(false, s))
                .on_press(Message::NavigateBack),
                Space::new().width(Length::Fill),
            ]
            .width(Length::Fill),
        );
    } else if !app.is_compact_layout() {
        page_col = page_col.push(Space::new().width(1).height(18));
    }

    let card_max_w = if split { 820.0 } else { 440.0 };
    page_col = page_col.push(
        container(
            container(card_inner)
                .width(Length::Fill)
                .max_width(card_max_w)
                .style(auth_surface),
        )
        .width(Length::Fill)
        .align_x(Alignment::Center),
    );

    page_shell(app, page_col)
}

// ---------------------------------------------------------------------------
// 3. Music Recognition History (`RecognitionHistoryPage`)
// ---------------------------------------------------------------------------

pub fn view_recognition_history<'a>(app: &'a RecordLabsApp) -> Element<'a, Message> {
    let count = app.recognition_history.len();
    let clear_btn: Option<Element<'a, Message>> = if count > 0 {
        Some(
            button(
                text("Clear history")
                    .font(FONT_SEMIBOLD)
                    .size(12)
                    .color(LIKE_RED),
            )
            .padding([8, 14])
            .style(|_, s| theme::glass_pill_btn(false, None, s))
            .on_press(Message::OpenModal(ActiveModal::Confirm(
                ConfirmKind::ClearRecognitionHistory,
            )))
            .into(),
        )
    } else {
        None
    };

    let mut content = Column::new()
        .spacing(18)
        .width(Length::Fill)
        .push(settings_page_header(
            app,
            Icon::GraphicEq,
            "Music Recognition History",
            format!(
                "{count} recognized {}",
                if count == 1 { "song" } else { "songs" }
            ),
            clear_btn,
        ));

    if app.recognition_history.is_empty() {
        content = content.push(
            container(
                column![
                    icon_svg(Icon::GraphicEq, 32.0, TEXT_TERTIARY),
                    text("No recognized songs yet")
                        .font(FONT_SEMIBOLD)
                        .size(16)
                        .color(TEXT_PRIMARY),
                    text("Use the microphone button next to the search bar to identify music playing around you.")
                        .font(FONT_REGULAR)
                        .size(13)
                        .color(TEXT_SECONDARY),
                ]
                .spacing(8)
                .align_x(Alignment::Center),
            )
            .padding(32)
            .width(Length::Fill)
            .align_x(Alignment::Center)
            .style(theme::settings_group_style_kmp),
        );
    } else {
        let now = now_ms();
        let mut groups: Vec<(String, Vec<&rl_store::library::RecognitionEntry>)> = Vec::new();
        for item in &app.recognition_history {
            let day = day_header_for_ms(item.recognized_at_ms, now);
            if let Some(last) = groups.last_mut()
                && last.0 == day
            {
                last.1.push(item);
            } else {
                groups.push((day, vec![item]));
            }
        }

        for (day_label, items) in &groups {
            let mut rows = Vec::with_capacity(items.len());
            for item in items {
                let art = artwork_box(app, item.artwork_url.as_deref(), 44.0, 8.0, Icon::MusicNote);
                let mut actions = Row::new().spacing(4).align_y(Alignment::Center);
                if let Some(ref trk) = item.track {
                    actions = actions.push(
                        button(icon_svg(Icon::Play, 16.0, TEXT_PRIMARY))
                            .padding(8)
                            .style(|_, s| theme::icon_btn_style(s))
                            .on_press(Message::PlayTrack(trk.clone())),
                    );
                }
                actions = actions
                    .push(
                        button(icon_svg(Icon::Search, 16.0, TEXT_SECONDARY))
                            .padding(8)
                            .style(|_, s| theme::icon_btn_style(s))
                            .on_press(Message::SearchRecognitionTrack(format!(
                                "{} {}",
                                item.title, item.artist
                            ))),
                    )
                    .push(
                        button(icon_svg(Icon::Delete, 16.0, TEXT_TERTIARY))
                            .padding(8)
                            .style(|_, s| theme::icon_btn_style(s))
                            .on_press(Message::RemoveRecognitionEntry(item.id.clone())),
                    );

                let row_el = container(
                    row![
                        art,
                        column![
                            text(&item.title)
                                .font(FONT_MEDIUM)
                                .size(14)
                                .color(TEXT_PRIMARY),
                            text(&item.artist)
                                .font(FONT_REGULAR)
                                .size(12)
                                .color(TEXT_SECONDARY),
                        ]
                        .spacing(2)
                        .width(Length::Fill),
                        actions,
                    ]
                    .spacing(12)
                    .align_y(Alignment::Center),
                )
                .padding([10, 16])
                .width(Length::Fill)
                .into();
                rows.push(entry(true, row_el));
            }
            content = content.push(
                column![
                    container(
                        text(day_label.clone())
                            .font(FONT_SEMIBOLD)
                            .size(12)
                            .color(TEXT_SECONDARY),
                    )
                    .padding([0, 6]),
                    container(rows.into_iter().enumerate().fold(
                        Column::new().spacing(0).width(Length::Fill),
                        |mut acc, (i, r)| {
                            if i > 0 {
                                acc = acc.push(
                                    container(
                                        container(Space::new().width(Length::Fill).height(1))
                                            .width(Length::Fill)
                                            .height(Length::Fixed(1.0))
                                            .style(|_| container::Style {
                                                background: Some(Background::Color(
                                                    Color::from_rgba(1.0, 1.0, 1.0, 0.06),
                                                )),
                                                ..Default::default()
                                            }),
                                    )
                                    .padding(theme::pad4(0.0, 16.0, 0.0, 72.0)),
                                );
                            }
                            acc.push(r.element)
                        }
                    ))
                    .width(Length::Fill)
                    .style(theme::settings_group_style_kmp),
                ]
                .spacing(8)
                .width(Length::Fill),
            );
        }
    }

    page_shell(app, content)
}

// ---------------------------------------------------------------------------
// 4. Integrations Hub (`IntegrationsPage`)
// ---------------------------------------------------------------------------

pub fn view_integrations<'a>(app: &'a RecordLabsApp) -> Element<'a, Message> {
    let discord_pill = match app.discord_status.as_str() {
        "connected" => "Connected".to_string(),
        "connecting" => "Connecting".to_string(),
        "signed_out" => "Not logged in".to_string(),
        "not_running" => "Not running".to_string(),
        "error" => "Error".to_string(),
        _ if app.discord_settings.enabled => "On".to_string(),
        _ => "Off".to_string(),
    };
    let lastfm_pill = if app.lastfm_session_key.is_empty() {
        "Off".to_string()
    } else if !app.lastfm_username.is_empty() {
        app.lastfm_username.clone()
    } else {
        "Signed in".to_string()
    };
    let listen_pill = app
        .listen_active_room
        .clone()
        .unwrap_or_else(|| "Off".into());

    page_shell(
        app,
        column![
            settings_page_header(
                app,
                Icon::Link,
                "Integrations",
                "Connect Discord, Last.fm and Listen Together",
                None,
            ),
            settings_group(
                "Services",
                vec![
                    setting_row(
                        Some(Icon::Connect),
                        "Discord Integration",
                        "Show what you're listening to on your Discord profile",
                        Some(discord_pill),
                        None,
                        true,
                        true,
                        Some(Message::Navigate(Route::DiscordIntegration)),
                    ),
                    setting_row(
                        Some(Icon::Radio),
                        "Last.fm Integration",
                        "Scrobble plays and sync now playing with Last.fm",
                        Some(lastfm_pill),
                        None,
                        true,
                        true,
                        Some(Message::Navigate(Route::LastFmIntegration)),
                    ),
                ],
            ),
            settings_group(
                "Social",
                vec![setting_row(
                    Some(Icon::Group),
                    "Listen Together",
                    "Listen along in real time with friends",
                    Some(listen_pill),
                    None,
                    true,
                    true,
                    Some(Message::Navigate(Route::ListenTogether)),
                )],
            ),
        ]
        .spacing(20),
    )
}

pub fn view_car_integration<'a>(app: &'a RecordLabsApp) -> Element<'a, Message> {
    let accent = app.effective_accent();
    let is_ios = cfg!(target_os = "ios");
    let platform_title = if is_ios {
        "Apple CarPlay"
    } else {
        "Android Auto"
    };
    let (dot_color, status_label, status_sub) = if !app.car_mode_enabled {
        (
            TEXT_TERTIARY,
            "Disabled",
            "Turn on car integration below to expose Record Labs in your vehicle.",
        )
    } else if app.car_connected {
        (
            Color::from_rgb(0.24, 0.82, 0.45),
            "Connected",
            "Your vehicle display is connected and synced with Record Labs.",
        )
    } else if is_ios {
        (
            accent,
            "Ready for CarPlay",
            "Connect your iPhone to a CarPlay head unit. Note: sideloaded IPAs need a provisioning profile with the com.apple.developer.carplay-audio entitlement.",
        )
    } else {
        (
            accent,
            "Ready for Android Auto",
            "Connect via USB or wireless Android Auto. For sideloaded APKs, enable Unknown sources in Android Auto Developer Settings.",
        )
    };

    let status_card = container(
        row![
            container(icon_svg(Icon::Car, 22.0, dot_color))
                .width(Length::Fixed(46.0))
                .height(Length::Fixed(46.0))
                .align_x(Alignment::Center)
                .align_y(Alignment::Center)
                .style(move |_| container::Style {
                    background: Some(Background::Color(Color::from_rgba(
                        dot_color.r,
                        dot_color.g,
                        dot_color.b,
                        0.15,
                    ))),
                    border: Border {
                        color: Color::from_rgba(dot_color.r, dot_color.g, dot_color.b, 0.35),
                        width: 1.0,
                        radius: Radius::from(12.0),
                    },
                    ..Default::default()
                }),
            column![
                text(status_label)
                    .font(FONT_SEMIBOLD)
                    .size(15)
                    .color(TEXT_PRIMARY),
                text(status_sub)
                    .font(FONT_REGULAR)
                    .size(12)
                    .line_height(1.35)
                    .color(TEXT_SECONDARY),
            ]
            .spacing(3)
            .width(Length::Fill),
        ]
        .spacing(12)
        .align_y(Alignment::Center),
    )
    .padding([14, 16])
    .width(Length::Fill)
    .style(theme::settings_group_style_kmp);

    let general_group = settings_group(
        "General",
        vec![
            setting_toggle(
                Some(Icon::Car),
                if is_ios {
                    "Enable Apple CarPlay"
                } else {
                    "Enable Android Auto"
                },
                "Show Record Labs in your car display and browse your music",
                app.car_mode_enabled,
                true,
                accent,
                Message::ToggleCarModeEnabled(!app.car_mode_enabled),
            ),
            setting_toggle(
                Some(Icon::Play),
                "Auto-resume on connect",
                "Continue your last track automatically when your car connects",
                app.car_auto_play,
                app.car_mode_enabled,
                accent,
                Message::ToggleCarAutoPlay(!app.car_auto_play),
            ),
        ],
    );

    let browse_group = settings_group(
        "Car Browse Content",
        vec![
            setting_toggle(
                Some(Icon::QueueMusic),
                "Show Up Next queue",
                "View and jump to upcoming songs from the car screen",
                app.car_show_queue,
                app.car_mode_enabled,
                accent,
                Message::ToggleCarShowQueue(!app.car_show_queue),
            ),
            setting_toggle(
                Some(Icon::Download),
                "Show Downloads",
                "Quickly play offline songs while driving",
                app.car_show_downloads,
                app.car_mode_enabled,
                accent,
                Message::ToggleCarShowDownloads(!app.car_show_downloads),
            ),
            setting_toggle(
                Some(Icon::LibraryMusic),
                "Show Playlists & Recent",
                "Browse your playlists and recently played tracks",
                app.car_show_playlists,
                app.car_mode_enabled,
                accent,
                Message::ToggleCarShowPlaylists(!app.car_show_playlists),
            ),
            setting_toggle(
                Some(Icon::Album),
                "Show album artwork",
                "Display cover art in car browse lists",
                app.car_show_artwork,
                app.car_mode_enabled,
                accent,
                Message::ToggleCarShowArtwork(!app.car_show_artwork),
            ),
        ],
    );

    let sync_group = settings_group(
        "Library Sync",
        vec![setting_row(
            Some(Icon::Sync),
            "Sync car library now",
            "Refresh playlists, downloads, liked songs & queue on your car display",
            None,
            None,
            true,
            true,
            Some(Message::SyncCarLibraryNow),
        )],
    );

    page_shell(
        app,
        column![
            settings_page_header(
                app,
                Icon::Car,
                platform_title,
                "In-car library browsing & playback settings",
                None,
            ),
            status_card,
            general_group,
            browse_group,
            sync_group,
        ]
        .spacing(20),
    )
}

// ---------------------------------------------------------------------------
// 5. Discord Integration (`DiscordIntegrationPage`)
// ---------------------------------------------------------------------------

pub fn view_discord_integration<'a>(app: &'a RecordLabsApp) -> Element<'a, Message> {
    let accent = app.effective_accent();
    let enabled = app.discord_settings.enabled;
    let adv = app.discord_settings.advanced;

    let (dot_color, status_label, status_sub) = if !enabled {
        (
            TEXT_TERTIARY,
            "Off".to_string(),
            if cfg!(any(target_os = "android", target_os = "ios")) {
                "Turn on Rich Presence below to connect to Discord".to_string()
            } else {
                "Rich Presence is disabled".to_string()
            },
        )
    } else {
        match app.discord_status.as_str() {
            "connected" => {
                let sub = app
                    .discord_user
                    .as_ref()
                    .and_then(|u| u.user_name.as_deref())
                    .map(|name| format!("Signed in to Discord as {name}"))
                    .unwrap_or_else(|| {
                        if cfg!(any(target_os = "android", target_os = "ios")) {
                            "Connected to Discord".into()
                        } else {
                            "Connected to Discord desktop client".into()
                        }
                    });
                (theme::SUCCESS_GREEN, "Connected".into(), sub)
            }
            "signed_out" => (
                TEXT_SECONDARY,
                "Not logged in".into(),
                "Log in with Discord below to show your music on your profile".into(),
            ),
            "connecting" => (
                WARNING_AMBER,
                "Connecting…".into(),
                if cfg!(any(target_os = "android", target_os = "ios")) {
                    "Connecting to Discord with your account".into()
                } else {
                    "Looking for Discord IPC".into()
                },
            ),
            "not_running" => (
                TEXT_SECONDARY,
                "Discord is not running".into(),
                if cfg!(any(target_os = "android", target_os = "ios")) {
                    "Connect your Discord account to share listening activity".into()
                } else {
                    "Open the Discord desktop app to connect".into()
                },
            ),
            "error" => (
                LIKE_RED,
                "Connection problem".into(),
                app.discord_error
                    .clone()
                    .unwrap_or_else(|| "Failed to connect to Discord".into()),
            ),
            _ => (
                WARNING_AMBER,
                "Connecting…".into(),
                if cfg!(any(target_os = "android", target_os = "ios")) {
                    "Connecting to Discord with your account".into()
                } else {
                    "Looking for Discord IPC".into()
                },
            ),
        }
    };

    let avatar_el: Element<'a, Message> = if let Some(ref u) = app.discord_user
        && let Some(ref url) = u.avatar_url
    {
        artwork_box(app, Some(url.as_str()), 40.0, 999.0, Icon::Connect)
    } else {
        container(
            container(Space::new().width(10).height(10)).style(move |_| container::Style {
                background: Some(Background::Color(dot_color)),
                border: Border {
                    radius: Radius::from(999.0),
                    ..Default::default()
                },
                ..Default::default()
            }),
        )
        .width(Length::Fixed(40.0))
        .height(Length::Fixed(40.0))
        .align_x(Alignment::Center)
        .align_y(Alignment::Center)
        .style(|_| container::Style {
            background: Some(Background::Color(Color::from_rgba(1.0, 1.0, 1.0, 0.06))),
            border: Border {
                radius: Radius::from(999.0),
                ..Default::default()
            },
            ..Default::default()
        })
        .into()
    };

    let status_card = container(
        row![
            avatar_el,
            column![
                text(status_label)
                    .font(FONT_SEMIBOLD)
                    .size(15)
                    .color(TEXT_PRIMARY),
                text(status_sub)
                    .font(FONT_REGULAR)
                    .size(12)
                    .color(TEXT_SECONDARY),
            ]
            .spacing(2)
            .width(Length::Fill),
        ]
        .spacing(12)
        .align_y(Alignment::Center),
    )
    .padding([14, 16])
    .width(Length::Fill)
    .style(theme::settings_group_style_kmp);

    let mut rich_presence_entries = vec![setting_toggle(
        None,
        "Discord Rich Presence",
        if cfg!(any(target_os = "android", target_os = "ios")) {
            "Shows the song on your Discord profile through your Discord account"
        } else {
            "Share the song you're playing on your Discord status"
        },
        enabled,
        true,
        accent,
        Message::ToggleDiscord(!enabled),
    )];

    #[cfg(any(target_os = "android", target_os = "ios"))]
    if !app.discord_logged_in {
        rich_presence_entries.push(setting_row(
            None,
            "Log in with Discord",
            "Opens Discord's login page · Record Labs only asks to show your activity",
            Some("Log in".into()),
            None,
            true,
            true,
            Some(Message::DiscordOAuthLogin),
        ));
    } else {
        rich_presence_entries.push(setting_row(
            None,
            "Log out of Discord",
            "Removes your Discord account from Record Labs",
            Some("Log out".into()),
            None,
            true,
            true,
            Some(Message::DiscordOAuthLogout),
        ));
    }

    rich_presence_entries.push(setting_toggle(
        None,
        "Advanced mode",
        "Customize details, state lines and button links",
        adv,
        enabled,
        accent,
        Message::ToggleDiscordAdvanced(!adv),
    ));

    let main_group = settings_group("Rich Presence", rich_presence_entries);

    let mut page_col = Column::new()
        .spacing(20)
        .width(Length::Fill)
        .push(settings_page_header(
            app,
            Icon::Connect,
            "Discord Integration",
            "Customize Discord Rich Presence and preview your status",
            None,
        ))
        .push(status_card)
        .push(main_group);

    if enabled && adv {
        let mut status_pills = Row::new().spacing(8).align_y(Alignment::Center);
        for (val, label) in [("artist", "Artist"), ("state", "Song"), ("app", "App")] {
            let selected = app.discord_settings.status_display == val;
            status_pills = status_pills.push(
                button(text(label).font(FONT_MEDIUM).size(12).color(if selected {
                    Color::from_rgb(0.067, 0.067, 0.078)
                } else {
                    TEXT_PRIMARY
                }))
                .padding([6, 12])
                .style(move |_, s| theme::dialog_pill_btn(selected, s))
                .on_press(Message::DiscordStatusDisplayChanged(val.into())),
            );
        }

        page_col = page_col.push(settings_group(
            "Presence",
            vec![
                setting_row(
                    None,
                    "Details line",
                    &app.discord_settings.details_template,
                    Some("Edit".into()),
                    None,
                    true,
                    true,
                    Some(Message::OpenDiscordTemplateEditor(true)),
                ),
                setting_row(
                    None,
                    "State line",
                    &app.discord_settings.state_template,
                    Some("Edit".into()),
                    None,
                    true,
                    true,
                    Some(Message::OpenDiscordTemplateEditor(false)),
                ),
                entry(
                    false,
                    container(
                        row![
                            column![
                                text("Status display")
                                    .font(FONT_MEDIUM)
                                    .size(14)
                                    .color(TEXT_PRIMARY),
                                text("What shows in Discord's member list")
                                    .font(FONT_REGULAR)
                                    .size(12)
                                    .color(TEXT_SECONDARY),
                            ]
                            .spacing(2)
                            .width(Length::Fill),
                            status_pills,
                        ]
                        .spacing(12)
                        .align_y(Alignment::Center),
                    )
                    .padding([13, 16])
                    .into(),
                ),
            ],
        ));
    }

    if enabled {
        let mut button_entries = vec![setting_toggle(
            None,
            "Show button",
            "Display an action button on your Discord profile card",
            app.discord_settings.button_enabled,
            true,
            accent,
            Message::DiscordButtonEnabledChanged(!app.discord_settings.button_enabled),
        )];
        if app.discord_settings.button_enabled && adv {
            button_entries.push(entry(
                false,
                container(
                    column![
                        text("Button label")
                            .font(FONT_MEDIUM)
                            .size(12)
                            .color(TEXT_SECONDARY),
                        text_input("Listen to my music", &app.discord_settings.button_label)
                            .font(FONT_REGULAR)
                            .size(13)
                            .padding(10)
                            .style(theme::glass_input_style)
                            .on_input(Message::DiscordButtonLabelChanged),
                        text("Button URL")
                            .font(FONT_MEDIUM)
                            .size(12)
                            .color(TEXT_SECONDARY),
                        text_input(
                            "https://music.youtube.com/watch?v={song.id}",
                            &app.discord_settings.button_url,
                        )
                        .font(FONT_REGULAR)
                        .size(13)
                        .padding(10)
                        .style(theme::glass_input_style)
                        .on_input(Message::DiscordButtonUrlChanged),
                    ]
                    .spacing(6),
                )
                .padding([12, 16])
                .into(),
            ));
        }
        page_col = page_col.push(settings_group("Button", button_entries));
    }

    let preview_card = if let Some(ref trk) = app.current_track {
        let playback = DiscordPlayback {
            track: Some(trk.clone()),
            is_playing: app.playback.is_playing,
            position_ms: app.effective_position_ms(),
            duration_ms: app.effective_duration_ms(),
            speed: app.playback.tempo,
        };
        if let Some(content) = build_content(&playback, &app.discord_settings, now_ms()) {
            let art = artwork_box(app, trk.artwork_url.as_deref(), 72.0, 10.0, Icon::MusicNote);
            let status_note = if app.playback.is_playing {
                "Playing · progress bar shown"
            } else {
                "Paused · cleared after 1 minute"
            };
            let mut card = Column::new()
                .spacing(12)
                .width(Length::Fill)
                .push(
                    text("LISTENING TO RECORD LABS")
                        .font(FONT_BOLD)
                        .size(11)
                        .color(TEXT_TERTIARY),
                )
                .push(
                    row![
                        art,
                        column![
                            text(content.details)
                                .font(FONT_SEMIBOLD)
                                .size(15)
                                .color(TEXT_PRIMARY),
                            text(content.state)
                                .font(FONT_REGULAR)
                                .size(13)
                                .color(TEXT_SECONDARY),
                            text(content.large_text.unwrap_or_default())
                                .font(FONT_REGULAR)
                                .size(12)
                                .color(TEXT_TERTIARY),
                            text(status_note)
                                .font(FONT_MEDIUM)
                                .size(11)
                                .color(TEXT_SECONDARY),
                        ]
                        .spacing(3)
                        .width(Length::Fill),
                    ]
                    .spacing(14)
                    .align_y(Alignment::Center),
                );
            if let Some(btn_label) = content.button_label {
                card = card.push(
                    container(
                        container(
                            text(btn_label)
                                .font(FONT_SEMIBOLD)
                                .size(12)
                                .color(TEXT_PRIMARY),
                        )
                        .width(Length::Fill)
                        .align_x(Alignment::Center),
                    )
                    .padding([8, 12])
                    .width(Length::Fill)
                    .style(theme::card_style),
                );
            }
            container(card)
                .padding(16)
                .width(Length::Fill)
                .style(theme::settings_group_style_kmp)
        } else {
            container(
                text("Enable Rich Presence to preview your status.")
                    .font(FONT_REGULAR)
                    .size(13)
                    .color(TEXT_SECONDARY),
            )
            .padding(18)
            .width(Length::Fill)
            .style(theme::settings_group_style_kmp)
        }
    } else {
        container(
            text("Play a song to see the preview.")
                .font(FONT_REGULAR)
                .size(13)
                .color(TEXT_SECONDARY),
        )
        .padding(18)
        .width(Length::Fill)
        .style(theme::settings_group_style_kmp)
    };

    page_col = page_col.push(
        column![
            container(
                text("Preview")
                    .font(FONT_SEMIBOLD)
                    .size(12)
                    .color(TEXT_SECONDARY),
            )
            .padding([0, 6]),
            preview_card,
        ]
        .spacing(8)
        .width(Length::Fill),
    );

    page_shell(app, page_col)
}

// ---------------------------------------------------------------------------
// 6. Last.fm Integration (`LastFmIntegrationPage`)
// ---------------------------------------------------------------------------

pub fn view_lastfm_integration<'a>(app: &'a RecordLabsApp) -> Element<'a, Message> {
    let accent = app.effective_accent();
    let signed_in = !app.lastfm_session_key.is_empty();

    let open_login_modal = Message::OpenModal(ActiveModal::LastFmLogin {
        api_key: app.lastfm_api_key.clone(),
        api_secret: app.lastfm_api_secret.clone(),
        username: app.lastfm_username.clone(),
        password: String::new(),
        submitting: false,
        error: None,
    });

    let api_group = settings_group(
        "API account",
        vec![
            setting_row(
                Some(Icon::OpenInNew),
                "Get an API account",
                "Create a free API key and secret at last.fm",
                None,
                None,
                true,
                true,
                Some(Message::OpenExternalUrl(
                    "https://www.last.fm/api/account/create".into(),
                )),
            ),
            setting_row(
                None,
                "API Key",
                "Last.fm Web Services key",
                Some(if app.lastfm_api_key.is_empty() {
                    "Not set".into()
                } else {
                    app.lastfm_api_key.clone()
                }),
                None,
                true,
                true,
                Some(open_login_modal.clone()),
            ),
            setting_row(
                None,
                "Shared Secret",
                "Used to sign Last.fm requests",
                Some(if app.lastfm_api_secret.is_empty() {
                    "Not set".into()
                } else {
                    "••••••••".into()
                }),
                None,
                true,
                true,
                Some(open_login_modal.clone()),
            ),
        ],
    );

    let mut account_rows = Vec::new();
    if signed_in {
        account_rows.push(setting_row(
            Some(Icon::Person),
            format!(
                "Signed in as {}",
                if app.lastfm_username.is_empty() {
                    "Last.fm user"
                } else {
                    app.lastfm_username.as_str()
                }
            ),
            "Last.fm session active",
            Some("Sign out".into()),
            None,
            false,
            true,
            Some(Message::SignOutLastFm),
        ));
    } else {
        account_rows.push(setting_row(
            Some(Icon::Person),
            "Sign in to Last.fm",
            "Connect your Last.fm account to start scrobbling",
            Some("Connect".into()),
            None,
            true,
            true,
            Some(open_login_modal),
        ));
    }
    if let Some(ref res) = app.lastfm_last_result {
        account_rows.push(setting_row(
            Some(Icon::Info),
            "Latest activity",
            res.clone(),
            None,
            None,
            false,
            true,
            None,
        ));
    }
    let account_group = settings_group("Account", account_rows);

    let options_group = settings_group(
        "Options",
        vec![
            setting_toggle(
                None,
                "Scrobbling",
                "Submit tracks to your Last.fm history",
                app.lastfm_scrobbling,
                signed_in,
                accent,
                Message::ToggleLastFmScrobbling(!app.lastfm_scrobbling),
            ),
            setting_toggle(
                None,
                "Now playing",
                "Update what you are currently listening to",
                app.lastfm_now_playing,
                signed_in,
                accent,
                Message::ToggleLastFmNowPlaying(!app.lastfm_now_playing),
            ),
            setting_toggle(
                None,
                "Send likes",
                "Love or unlove songs on Last.fm when liked in Record Labs",
                app.lastfm_send_likes,
                signed_in,
                accent,
                Message::ToggleLastFmSendLikes(!app.lastfm_send_likes),
            ),
        ],
    );

    let wait_mins = app.lastfm_max_wait_sec / 60;
    let wait_rem = app.lastfm_max_wait_sec % 60;
    let timing_group = settings_group(
        "When to scrobble",
        vec![
            setting_slider(
                app,
                "Shortest song scrobbled",
                "Ignore tracks shorter than this",
                format!("{} s", app.lastfm_min_song_sec),
                app.lastfm_min_song_sec as f32,
                10.0..=60.0,
                1.0,
                |v| Message::SetLastFmMinSongSec(v.round() as i32),
                Some(Message::ResetLastFmMinSongSec),
            ),
            setting_slider(
                app,
                "After this part of a song",
                "Scrobble once this percentage of the track is played",
                format!("{}%", app.lastfm_scrobble_percent),
                app.lastfm_scrobble_percent as f32,
                30.0..=95.0,
                1.0,
                |v| Message::SetLastFmScrobblePercent(v.round() as i32),
                Some(Message::ResetLastFmScrobblePercent),
            ),
            setting_slider(
                app,
                "Or after",
                "Scrobble long tracks no later than this",
                format!("{wait_mins}:{wait_rem:02}"),
                app.lastfm_max_wait_sec as f32,
                30.0..=360.0,
                10.0,
                |v| Message::SetLastFmMaxWaitSec(v.round() as i32),
                Some(Message::ResetLastFmMaxWaitSec),
            ),
        ],
    );

    page_shell(
        app,
        column![
            settings_page_header(
                app,
                Icon::Radio,
                "Last.fm Integration",
                "Scrobbling rules, Now Playing, and API credentials",
                None,
            ),
            api_group,
            account_group,
            options_group,
            timing_group,
        ]
        .spacing(20),
    )
}

// ---------------------------------------------------------------------------
// 7. Listen Together & Listen Together Settings (`Main.kt`)
// ---------------------------------------------------------------------------

pub fn view_listen_together<'a>(app: &'a RecordLabsApp) -> Element<'a, Message> {
    let snap = &app.listen_state;
    let (pill_dot, pill_text) = match snap.connection {
        ListenTogetherConnection::InRoom => (theme::SUCCESS_GREEN, "In a room"),
        ListenTogetherConnection::Connected => {
            if snap.room_code.is_some() {
                (theme::SUCCESS_GREEN, "In a room")
            } else {
                (theme::SUCCESS_GREEN, "Connected")
            }
        }
        ListenTogetherConnection::Connecting => (WARNING_AMBER, "Connecting…"),
        ListenTogetherConnection::Error => (LIKE_RED, "Couldn't connect"),
        ListenTogetherConnection::Disconnected => (TEXT_TERTIARY, "Not connected"),
    };

    let header_trailing = row![
        container(
            row![
                container(Space::new().width(8).height(8)).style(move |_| container::Style {
                    background: Some(Background::Color(pill_dot)),
                    border: Border {
                        radius: Radius::from(999.0),
                        ..Default::default()
                    },
                    ..Default::default()
                }),
                text(pill_text)
                    .font(FONT_MEDIUM)
                    .size(12)
                    .color(TEXT_PRIMARY),
            ]
            .spacing(7)
            .align_y(Alignment::Center),
        )
        .padding([6, 12])
        .style(|_| container::Style {
            background: Some(Background::Color(Color::from_rgba(1.0, 1.0, 1.0, 0.08))),
            border: Border {
                color: Color::from_rgba(1.0, 1.0, 1.0, 0.14),
                width: 1.0,
                radius: Radius::from(999.0),
            },
            ..Default::default()
        }),
        button(
            container(icon_svg(Icon::Settings, 18.0, TEXT_PRIMARY))
                .width(Length::Fixed(36.0))
                .height(Length::Fixed(36.0))
                .align_x(Alignment::Center)
                .align_y(Alignment::Center),
        )
        .padding(0)
        .style(|_, s| theme::circle_glass_btn(false, s))
        .on_press(Message::Navigate(Route::ListenTogetherSettings)),
    ]
    .spacing(8)
    .align_y(Alignment::Center)
    .into();

    let mut page = Column::new().spacing(20).width(Length::Fill);
    if app.is_compact_layout() {
        let mut top_row = Row::new()
            .spacing(10)
            .align_y(Alignment::Center)
            .width(Length::Fill);
        if !app.back_stack.is_empty() {
            top_row = top_row.push(
                button(
                    container(icon_svg(Icon::ArrowBack, 20.0, TEXT_PRIMARY))
                        .width(Length::Fixed(38.0))
                        .height(Length::Fixed(38.0))
                        .align_x(Alignment::Center)
                        .align_y(Alignment::Center),
                )
                .padding(0)
                .style(|_, s| theme::circle_glass_btn(false, s))
                .on_press(Message::NavigateBack),
            );
        }
        top_row = top_row
            .push(
                text("Listen Together")
                    .font(FONT_BOLD)
                    .size(26)
                    .color(TEXT_PRIMARY)
                    .width(Length::Fill),
            )
            .push(
                button(
                    container(icon_svg(Icon::Settings, 18.0, TEXT_PRIMARY))
                        .width(Length::Fixed(38.0))
                        .height(Length::Fixed(38.0))
                        .align_x(Alignment::Center)
                        .align_y(Alignment::Center),
                )
                .padding(0)
                .style(|_, s| theme::circle_glass_btn(false, s))
                .on_press(Message::Navigate(Route::ListenTogetherSettings)),
            );

        let status_row = row![
            container(
                row![
                    container(Space::new().width(7).height(7)).style(move |_| container::Style {
                        background: Some(Background::Color(pill_dot)),
                        border: Border {
                            radius: Radius::from(999.0),
                            ..Default::default()
                        },
                        ..Default::default()
                    }),
                    text(pill_text)
                        .font(FONT_MEDIUM)
                        .size(12)
                        .color(TEXT_PRIMARY),
                ]
                .spacing(6)
                .align_y(Alignment::Center),
            )
            .padding([5, 11])
            .style(|_| container::Style {
                background: Some(Background::Color(Color::from_rgba(1.0, 1.0, 1.0, 0.08))),
                border: Border {
                    color: Color::from_rgba(1.0, 1.0, 1.0, 0.14),
                    width: 1.0,
                    radius: Radius::from(999.0),
                },
                ..Default::default()
            }),
            text("Synced playback rooms")
                .font(FONT_REGULAR)
                .size(12.5)
                .color(TEXT_SECONDARY),
        ]
        .spacing(10)
        .align_y(Alignment::Center);

        page = page.push(column![top_row, status_row].spacing(10).width(Length::Fill));
    } else {
        page = page.push(settings_page_header(
            app,
            Icon::Group,
            "Listen Together",
            "Host or join synced playback rooms across desktop and mobile",
            Some(header_trailing),
        ));
    }

    if let Some(ref notice) = snap.notice
        && !notice.text.is_empty()
    {
        page = page.push(
            container(
                row![
                    icon_svg(Icon::Info, 16.0, WARNING_AMBER),
                    text(&notice.text)
                        .font(FONT_MEDIUM)
                        .size(13)
                        .color(TEXT_PRIMARY)
                        .width(Length::Fill),
                ]
                .spacing(10)
                .align_y(Alignment::Center),
            )
            .padding([12, 16])
            .width(Length::Fill)
            .style(theme::settings_group_style_kmp),
        );
    }

    if let Some(ref code) = snap.room_code {
        let link = format!("https://metrolist.cc/listen?code={code}");
        let host_name = snap
            .users
            .iter()
            .find(|u| u.is_host)
            .map(|u| u.username.as_str())
            .unwrap_or("Host");
        let buf_note = if snap.buffering_users.is_empty() {
            format!("Hosted by {host_name}")
        } else {
            format!(
                "Hosted by {host_name} · Waiting on {} buffering",
                snap.buffering_users.len()
            )
        };

        let room_card = container(column![
            row![
                column![
                    text("ROOM CODE")
                        .font(FONT_BOLD)
                        .size(11)
                        .color(TEXT_TERTIARY),
                    text(code).font(FONT_BOLD).size(38).color(TEXT_PRIMARY),
                    text(buf_note)
                        .font(FONT_REGULAR)
                        .size(12)
                        .color(TEXT_SECONDARY),
                ]
                .spacing(4)
                .width(Length::Fill),
                column![
                    row![
                        button(
                            text("Copy code")
                                .font(FONT_SEMIBOLD)
                                .size(12)
                                .color(TEXT_PRIMARY),
                        )
                        .padding([8, 14])
                        .style(|_, s| theme::glass_pill_btn(false, None, s))
                        .on_press(Message::CopyText(code.clone(), "Room code copied")),
                        button(
                            text("Copy link")
                                .font(FONT_SEMIBOLD)
                                .size(12)
                                .color(TEXT_PRIMARY),
                        )
                        .padding([8, 14])
                        .style(|_, s| theme::glass_pill_btn(false, None, s))
                        .on_press(Message::CopyText(link, "Room link copied")),
                    ]
                    .spacing(8),
                    button(
                        container(
                            text("Leave room")
                                .font(FONT_SEMIBOLD)
                                .size(12)
                                .color(LIKE_RED),
                        )
                        .width(Length::Fill)
                        .align_x(Alignment::Center),
                    )
                    .padding([8, 14])
                    .style(|_, s| theme::glass_pill_btn(false, None, s))
                    .on_press(Message::LeaveListenRoom),
                ]
                .spacing(8)
                .align_x(Alignment::End),
            ]
            .spacing(16)
            .align_y(Alignment::Center),
        ])
        .padding(20)
        .width(Length::Fill)
        .style(theme::settings_group_style_kmp);

        page = page.push(room_card);

        if snap.is_host && !snap.pending_join_requests.is_empty() {
            let mut req_rows = Vec::new();
            for req in &snap.pending_join_requests {
                req_rows.push(entry(
                    false,
                    container(
                        row![
                            text(&req.username)
                                .font(FONT_MEDIUM)
                                .size(14)
                                .color(TEXT_PRIMARY)
                                .width(Length::Fill),
                            button(text("Block").font(FONT_MEDIUM).size(12).color(LIKE_RED),)
                                .padding([6, 10])
                                .style(|_, s| theme::glass_pill_btn(false, None, s))
                                .on_press(Message::ListenBlockUser(req.username.clone())),
                            button(
                                text("Decline")
                                    .font(FONT_MEDIUM)
                                    .size(12)
                                    .color(TEXT_SECONDARY),
                            )
                            .padding([6, 10])
                            .style(|_, s| theme::glass_pill_btn(false, None, s))
                            .on_press(Message::ListenRejectJoin(req.user_id.clone())),
                            button(
                                text("Allow")
                                    .font(FONT_SEMIBOLD)
                                    .size(12)
                                    .color(Color::from_rgb(0.067, 0.067, 0.078)),
                            )
                            .padding([6, 12])
                            .style(|_, s| theme::dialog_pill_btn(true, s))
                            .on_press(Message::ListenApproveJoin(req.user_id.clone())),
                        ]
                        .spacing(8)
                        .align_y(Alignment::Center),
                    )
                    .padding([12, 16])
                    .into(),
                ));
            }
            page = page.push(settings_group("Join requests", req_rows));
        }

        if snap.is_host && !snap.pending_suggestions.is_empty() {
            let mut sug_rows = Vec::new();
            for sug in &snap.pending_suggestions {
                sug_rows.push(entry(
                    true,
                    container(
                        row![
                            artwork_box(
                                app,
                                sug.track.artwork_url.as_deref(),
                                40.0,
                                8.0,
                                Icon::MusicNote,
                            ),
                            column![
                                text(&sug.track.title)
                                    .font(FONT_MEDIUM)
                                    .size(14)
                                    .color(TEXT_PRIMARY),
                                text(format!(
                                    "{} · Suggested by {}",
                                    sug.track.artist, sug.username
                                ))
                                .font(FONT_REGULAR)
                                .size(12)
                                .color(TEXT_SECONDARY),
                            ]
                            .spacing(2)
                            .width(Length::Fill),
                            button(
                                text("Decline")
                                    .font(FONT_MEDIUM)
                                    .size(12)
                                    .color(TEXT_SECONDARY),
                            )
                            .padding([6, 12])
                            .style(|_, s| theme::glass_pill_btn(false, None, s))
                            .on_press(Message::ListenRejectSuggestion(sug.suggestion_id.clone())),
                            button(
                                text("Add")
                                    .font(FONT_SEMIBOLD)
                                    .size(12)
                                    .color(Color::from_rgb(0.067, 0.067, 0.078)),
                            )
                            .padding([6, 12])
                            .style(|_, s| theme::dialog_pill_btn(true, s))
                            .on_press(Message::ListenApproveSuggestion(sug.suggestion_id.clone())),
                        ]
                        .spacing(10)
                        .align_y(Alignment::Center),
                    )
                    .padding([11, 16])
                    .into(),
                ));
            }
            page = page.push(settings_group("Song suggestions", sug_rows));
        }

        let mut user_rows = Vec::new();
        for user in &snap.users {
            let is_self = user.user_id == snap.local_user_id;
            let state_label = if user.is_host {
                "Host"
            } else if snap.buffering_users.iter().any(|id| id == &user.user_id) {
                "Buffering"
            } else if user.is_connected {
                "Listening"
            } else {
                "Offline"
            };
            let mut urow = row![
                container(icon_svg(Icon::Person, 16.0, TEXT_PRIMARY))
                    .width(Length::Fixed(34.0))
                    .height(Length::Fixed(34.0))
                    .align_x(Alignment::Center)
                    .align_y(Alignment::Center)
                    .style(|_| container::Style {
                        background: Some(Background::Color(Color::from_rgba(1.0, 1.0, 1.0, 0.07))),
                        border: Border {
                            radius: Radius::from(999.0),
                            ..Default::default()
                        },
                        ..Default::default()
                    }),
                column![
                    text(if is_self {
                        format!("{} (You)", user.username)
                    } else {
                        user.username.clone()
                    })
                    .font(FONT_MEDIUM)
                    .size(14)
                    .color(TEXT_PRIMARY),
                    text(state_label)
                        .font(FONT_REGULAR)
                        .size(12)
                        .color(TEXT_SECONDARY),
                ]
                .spacing(2)
                .width(Length::Fill),
            ]
            .spacing(10)
            .align_y(Alignment::Center);

            if snap.is_host && !is_self {
                urow = urow
                    .push(
                        button(
                            text("Make host")
                                .font(FONT_MEDIUM)
                                .size(11)
                                .color(TEXT_PRIMARY),
                        )
                        .padding([5, 10])
                        .style(|_, s| theme::glass_pill_btn(false, None, s))
                        .on_press(Message::ListenTransferHost(user.user_id.clone())),
                    )
                    .push(
                        button(
                            text("Remove")
                                .font(FONT_MEDIUM)
                                .size(11)
                                .color(TEXT_SECONDARY),
                        )
                        .padding([5, 10])
                        .style(|_, s| theme::glass_pill_btn(false, None, s))
                        .on_press(Message::ListenKickUser(user.user_id.clone())),
                    )
                    .push(
                        button(text("Block").font(FONT_MEDIUM).size(11).color(LIKE_RED))
                            .padding([5, 10])
                            .style(|_, s| theme::glass_pill_btn(false, None, s))
                            .on_press(Message::ListenBlockUser(user.username.clone())),
                    );
            }
            user_rows.push(entry(true, container(urow).padding([10, 16]).into()));
        }
        if !user_rows.is_empty() {
            page = page.push(settings_group("Listeners", user_rows));
        }

        if !snap.is_host {
            let mut pb_rows = vec![setting_row(
                Some(Icon::Refresh),
                "Re-sync playback",
                if snap.guest_controls_allowed {
                    "Guest playback controls are enabled by host"
                } else {
                    "Only the host can control playback right now"
                },
                Some("Sync".into()),
                None,
                false,
                true,
                Some(Message::ListenRequestSync),
            )];
            if let Some(ref cur) = app.current_track {
                pb_rows.push(setting_row(
                    Some(Icon::PlaylistAdd),
                    "Suggest current track to host",
                    format!("{} — {}", cur.title, cur.artist),
                    Some("Suggest".into()),
                    None,
                    false,
                    true,
                    Some(Message::ListenSuggestTrack(cur.clone())),
                ));
            }
            page = page.push(settings_group("Playback", pb_rows));
        }
    } else {
        let start_card = container(
            row![
                container(icon_svg(Icon::Group, 20.0, app.effective_accent()))
                    .width(Length::Fixed(40.0))
                    .height(Length::Fixed(40.0))
                    .align_x(Alignment::Center)
                    .align_y(Alignment::Center)
                    .style(|_| container::Style {
                        background: Some(Background::Color(Color::from_rgba(1.0, 1.0, 1.0, 0.08))),
                        border: Border {
                            radius: Radius::from(12.0),
                            ..Default::default()
                        },
                        ..Default::default()
                    }),
                column![
                    text("Start a room")
                        .font(FONT_SEMIBOLD)
                        .size(16)
                        .color(TEXT_PRIMARY),
                    text("Create a room code and let friends listen along with you.")
                        .font(FONT_REGULAR)
                        .size(12)
                        .color(TEXT_SECONDARY),
                ]
                .spacing(2)
                .width(Length::Fill),
                button(
                    text("Create room")
                        .font(FONT_SEMIBOLD)
                        .size(13)
                        .color(Color::from_rgb(0.067, 0.067, 0.078)),
                )
                .padding([10, 18])
                .style(|_, s| theme::dialog_pill_btn(true, s))
                .on_press(Message::CreateListenRoom),
            ]
            .spacing(14)
            .align_y(Alignment::Center),
        )
        .padding([16, 18])
        .width(Length::Fill)
        .style(theme::settings_group_style_kmp);

        let join_card = container(
            column![
                row![
                    container(icon_svg(Icon::Link, 20.0, BLUE_ACCENT))
                        .width(Length::Fixed(40.0))
                        .height(Length::Fixed(40.0))
                        .align_x(Alignment::Center)
                        .align_y(Alignment::Center)
                        .style(|_| container::Style {
                            background: Some(Background::Color(Color::from_rgba(
                                1.0, 1.0, 1.0, 0.08,
                            ))),
                            border: Border {
                                radius: Radius::from(12.0),
                                ..Default::default()
                            },
                            ..Default::default()
                        }),
                    column![
                        text("Join a room")
                            .font(FONT_SEMIBOLD)
                            .size(16)
                            .color(TEXT_PRIMARY),
                        text("Enter an 8-character room code shared by a host.")
                            .font(FONT_REGULAR)
                            .size(12)
                            .color(TEXT_SECONDARY),
                    ]
                    .spacing(2)
                    .width(Length::Fill),
                ]
                .spacing(14)
                .align_y(Alignment::Center),
                row![
                    text_input("Room code (e.g. ABCD1234)", &app.listen_room_input)
                        .font(FONT_SEMIBOLD)
                        .size(14)
                        .padding(10)
                        .style(theme::glass_input_style)
                        .on_input(Message::ListenRoomCodeChanged)
                        .on_submit(Message::JoinListenRoom)
                        .width(Length::Fill),
                    button(
                        text("Join room")
                            .font(FONT_SEMIBOLD)
                            .size(13)
                            .color(TEXT_PRIMARY),
                    )
                    .padding([10, 18])
                    .style(|_, s| theme::glass_pill_btn(false, None, s))
                    .on_press(Message::JoinListenRoom),
                ]
                .spacing(10)
                .align_y(Alignment::Center),
            ]
            .spacing(14),
        )
        .padding([16, 18])
        .width(Length::Fill)
        .style(theme::settings_group_style_kmp);

        page = page.push(start_card).push(join_card).push(
            text("Works seamlessly across Windows, Linux, macOS, Android and iOS Listen Together rooms.")
                .font(FONT_REGULAR)
                .size(12)
                .color(TEXT_TERTIARY),
        );
    }

    page_shell(app, page)
}

pub fn view_listen_together_settings<'a>(app: &'a RecordLabsApp) -> Element<'a, Message> {
    let accent = app.effective_accent();
    let in_room = app.listen_active_room.is_some();

    let username_row = if in_room {
        setting_row(
            Some(Icon::Person),
            "Username",
            "Leave your current room to change your display name",
            Some(app.listen_username.clone()),
            None,
            false,
            false,
            None,
        )
    } else {
        entry(
            false,
            container(
                column![
                    text("Username")
                        .font(FONT_MEDIUM)
                        .size(14)
                        .color(TEXT_PRIMARY),
                    text("Shown to hosts and other listeners")
                        .font(FONT_REGULAR)
                        .size(12)
                        .color(TEXT_SECONDARY),
                    text_input("Listener", &app.listen_username)
                        .font(FONT_REGULAR)
                        .size(13)
                        .padding(10)
                        .style(theme::glass_input_style)
                        .on_input(Message::ListenUsernameChanged),
                ]
                .spacing(6),
            )
            .padding([13, 16])
            .into(),
        )
    };

    page_shell(
        app,
        column![
            settings_page_header(
                app,
                Icon::Settings,
                "Listen Together settings",
                "Identity, moderation, and host permissions",
                None,
            ),
            settings_group("Profile", vec![username_row]),
            settings_group(
                "Host options",
                vec![
                    setting_row(
                        Some(Icon::Close),
                        "Blocked users",
                        "Manage listeners blocked from joining your rooms",
                        Some(app.listen_blocked_users.len().to_string()),
                        None,
                        true,
                        true,
                        Some(Message::OpenModal(ActiveModal::ListenBlockedUsers)),
                    ),
                    setting_toggle(
                        None,
                        "Auto-approve join requests",
                        "Automatically let new listeners enter your room",
                        app.listen_auto_approve_join,
                        true,
                        accent,
                        Message::ToggleListenAutoApproveJoin(!app.listen_auto_approve_join),
                    ),
                    setting_toggle(
                        None,
                        "Auto-approve song suggestions",
                        "Automatically queue songs suggested by guests",
                        app.listen_auto_approve_suggestions,
                        true,
                        accent,
                        Message::ToggleListenAutoApproveSuggestions(
                            !app.listen_auto_approve_suggestions,
                        ),
                    ),
                    setting_toggle(
                        None,
                        "Guest playback controls",
                        "Allow guests in your room to pause, skip and seek",
                        app.listen_guest_controls,
                        true,
                        accent,
                        Message::ToggleListenGuestControls(!app.listen_guest_controls),
                    ),
                ],
            ),
        ]
        .spacing(20),
    )
}

// ---------------------------------------------------------------------------
// 8. Settings Menu (`SettingsMenu` in `SettingsPages.kt`)
// ---------------------------------------------------------------------------

fn section_icon(sec: SettingsSection) -> Icon {
    match sec {
        SettingsSection::Appearance => Icon::Sparkles,
        SettingsSection::Playback => Icon::GraphicEq,
        SettingsSection::StreamSources => Icon::Public,
        SettingsSection::Content => Icon::Album,
        SettingsSection::Lyrics => Icon::Translate,
        SettingsSection::Privacy => Icon::Lock,
        SettingsSection::Storage => Icon::Folder,
        SettingsSection::Backup => Icon::DownloadDone,
        SettingsSection::Integrations => Icon::Link,
        SettingsSection::About => Icon::Info,
    }
}

pub fn view_settings_menu<'a>(app: &'a RecordLabsApp) -> Element<'a, Message> {
    let trans_pill = if app.lyrics_translate_enabled {
        lyrics_language_name(&app.lyrics_target_lang)
    } else {
        "Off".into()
    };
    let update_count = usize::from(app.available_update.is_some());

    let row_for = |sec: SettingsSection, pill: Option<String>, badge: Option<usize>| {
        let dest = if sec == SettingsSection::Integrations {
            Route::ProfileIntegrations
        } else {
            Route::Settings(sec)
        };
        setting_row(
            Some(section_icon(sec)),
            sec.title(),
            sec.subtitle(),
            pill,
            badge,
            true,
            true,
            Some(Message::Navigate(dest)),
        )
    };

    page_shell(
        app,
        column![
            settings_page_header(
                app,
                Icon::Settings,
                "Settings",
                "Make Record Labs look, play and connect the way you like",
                None,
            ),
            settings_group(
                "General",
                vec![
                    row_for(SettingsSection::Appearance, None, None),
                    row_for(SettingsSection::Playback, None, None),
                    row_for(SettingsSection::StreamSources, None, None),
                    row_for(SettingsSection::Content, None, None),
                    row_for(SettingsSection::Lyrics, Some(trans_pill), None),
                ],
            ),
            settings_group(
                "Connections",
                vec![row_for(SettingsSection::Integrations, None, None)],
            ),
            settings_group(
                "Privacy & data",
                vec![
                    row_for(SettingsSection::Privacy, None, None),
                    row_for(SettingsSection::Storage, None, None),
                    row_for(SettingsSection::Backup, None, None),
                ],
            ),
            settings_group(
                "About",
                vec![row_for(
                    SettingsSection::About,
                    Some(APP_VERSION.into()),
                    (update_count > 0).then_some(update_count),
                )],
            ),
        ]
        .spacing(20),
    )
}

// ---------------------------------------------------------------------------
// 9. Settings Subpages (`SettingsPages.kt`)
// ---------------------------------------------------------------------------

pub fn view_settings<'a>(app: &'a RecordLabsApp, section: SettingsSection) -> Element<'a, Message> {
    let body: Element<'a, Message> = match section {
        SettingsSection::Appearance => view_appearance(app),
        SettingsSection::Playback => view_playback_settings(app),
        SettingsSection::StreamSources => view_stream_sources(app),
        SettingsSection::Content => view_content_settings(app),
        SettingsSection::Lyrics => view_lyrics_settings(app),
        SettingsSection::Privacy => view_privacy_settings(app),
        SettingsSection::Storage => view_storage_settings(app),
        SettingsSection::Backup => view_backup_settings(app),
        SettingsSection::Integrations => return view_integrations(app),
        SettingsSection::About => view_about_settings(app),
    };

    page_shell(
        app,
        column![
            settings_page_header(
                app,
                section_icon(section),
                section.title(),
                section.subtitle(),
                None,
            ),
            body,
        ]
        .spacing(20),
    )
}

fn preview_card<'a>(
    title: &'a str,
    subtitle: &'a str,
    selected: bool,
    accent: Color,
    mockup: Element<'a, Message>,
    on_press: Message,
) -> Element<'a, Message> {
    let check_badge: Element<'a, Message> = if selected {
        container(icon_svg(
            Icon::Check,
            11.0,
            Color::from_rgb(0.06, 0.06, 0.08),
        ))
        .width(Length::Fixed(18.0))
        .height(Length::Fixed(18.0))
        .align_x(Alignment::Center)
        .align_y(Alignment::Center)
        .style(move |_| container::Style {
            background: Some(Background::Color(accent)),
            border: Border {
                radius: Radius::from(999.0),
                ..Default::default()
            },
            ..Default::default()
        })
        .into()
    } else {
        Space::new().width(18).height(18).into()
    };

    button(
        column![
            container(mockup)
                .width(Length::Fill)
                .height(Length::Fixed(64.0))
                .padding(8)
                .align_x(Alignment::Center)
                .align_y(Alignment::Center)
                .style(|_| container::Style {
                    background: Some(Background::Color(theme::current_surface_alt())),
                    border: Border {
                        color: Color::from_rgba(1.0, 1.0, 1.0, 0.06),
                        width: 1.0,
                        radius: Radius::from(10.0),
                    },
                    ..Default::default()
                }),
            row![
                column![
                    text(title).font(FONT_SEMIBOLD).size(13).color(TEXT_PRIMARY),
                    text(subtitle)
                        .font(FONT_REGULAR)
                        .size(11)
                        .color(TEXT_SECONDARY),
                ]
                .spacing(2)
                .width(Length::Fill),
                check_badge,
            ]
            .spacing(8)
            .align_y(Alignment::Center),
        ]
        .spacing(10),
    )
    .width(Length::Fill)
    .padding(12)
    .style(move |_, s| theme::selectable_option_card_style(selected, accent, s))
    .on_press(on_press)
    .into()
}

fn kmp_appearance_preview_card<'a>(
    title: &'a str,
    subtitle: &'a str,
    selected: bool,
    preview: Element<'a, Message>,
    on_press: Message,
) -> Element<'a, Message> {
    let check_badge: Element<'a, Message> = if selected {
        icon_svg(Icon::Check, 16.0, Color::WHITE)
    } else {
        Space::new().width(16).height(16).into()
    };

    button(
        column![
            preview,
            column![
                row![
                    text(title)
                        .font(FONT_SEMIBOLD)
                        .size(14.5)
                        .color(Color::WHITE)
                        .width(Length::Fill),
                    check_badge,
                ]
                .spacing(6)
                .align_y(Alignment::Center),
                text(subtitle)
                    .font(FONT_REGULAR)
                    .size(12.0)
                    .color(TEXT_SECONDARY),
            ]
            .spacing(2),
        ]
        .spacing(10),
    )
    .width(Length::Fill)
    .padding(10)
    .style(move |_, status| {
        let hovered = matches!(status, button::Status::Hovered | button::Status::Pressed);
        button::Style {
            background: Some(Background::Color(if hovered {
                Color::from_rgba(1.0, 1.0, 1.0, 0.05)
            } else {
                Color::TRANSPARENT
            })),
            border: Border {
                color: if selected {
                    Color::WHITE
                } else if hovered {
                    Color::from_rgba(1.0, 1.0, 1.0, 0.30)
                } else {
                    Color::from_rgba(1.0, 1.0, 1.0, 0.14)
                },
                width: if selected { 2.0 } else { 1.0 },
                radius: Radius::from(16.0),
            },
            text_color: Color::WHITE,
            ..Default::default()
        }
    })
    .on_press(on_press)
    .into()
}

fn kmp_app_preview<'a>(
    app: &'a RecordLabsApp,
    preview_accent: Color,
    flat_t: f32,
    mini_pill_t: f32,
    mini_minimalist_t: f32,
) -> Element<'a, Message> {
    let pt = mini_pill_t.clamp(0.0, 1.0);
    let mt = mini_minimalist_t.clamp(0.0, 1.0);
    let lerp = |a: f32, b: f32, k: f32| a + (b - a) * k;

    let mini_h = lerp(24.0, 20.0, mt);
    let mini_corner = lerp(6.0, mini_h * 0.5, pt);
    let art_sz = lerp(14.0, 11.5, mt);
    let art_corner = lerp(3.0, art_sz * 0.5, pt);

    // Left rail (26px)
    let sidebar = container(
        column![
            container(Space::new().width(11).height(11)).style(move |_| container::Style {
                background: Some(Background::Color(preview_accent)),
                border: Border {
                    radius: Radius::from(3.0),
                    ..Default::default()
                },
                ..Default::default()
            }),
            container(Space::new().width(11).height(11)).style(|_| container::Style {
                background: Some(Background::Color(Color::from_rgba(1.0, 1.0, 1.0, 0.35))),
                border: Border {
                    radius: Radius::from(3.0),
                    ..Default::default()
                },
                ..Default::default()
            }),
            container(Space::new().width(11).height(11)).style(|_| container::Style {
                background: Some(Background::Color(Color::from_rgba(1.0, 1.0, 1.0, 0.35))),
                border: Border {
                    radius: Radius::from(3.0),
                    ..Default::default()
                },
                ..Default::default()
            }),
            container(Space::new().width(11).height(11)).style(|_| container::Style {
                background: Some(Background::Color(Color::from_rgba(1.0, 1.0, 1.0, 0.35))),
                border: Border {
                    radius: Radius::from(3.0),
                    ..Default::default()
                },
                ..Default::default()
            }),
        ]
        .spacing(10)
        .align_x(Alignment::Center),
    )
    .width(Length::Fixed(26.0))
    .height(Length::Fill)
    .padding(theme::pad4(12.0, 0.0, 0.0, 0.0))
    .align_x(Alignment::Center);

    // Center song list
    let mut songs_col = Column::new().spacing(8).width(Length::Fill);
    songs_col = songs_col.push(
        container(Space::new().width(42).height(5.5)).style(move |_| container::Style {
            background: Some(Background::Color(preview_accent)),
            border: Border {
                radius: Radius::from(3.0),
                ..Default::default()
            },
            ..Default::default()
        }),
    );
    for idx in 0..4 {
        let bar_alpha = if idx == 0 { 0.80 } else { 0.35 };
        songs_col = songs_col.push(
            row![
                container(Space::new().width(13).height(13)).style(|_| container::Style {
                    background: Some(Background::Color(Color::from_rgb(0.11, 0.11, 0.14))),
                    border: Border {
                        radius: Radius::from(3.0),
                        ..Default::default()
                    },
                    ..Default::default()
                }),
                container(Space::new().width(Length::Fill).height(4.5)).style(move |_| {
                    container::Style {
                        background: Some(Background::Color(Color::from_rgba(
                            1.0, 1.0, 1.0, bar_alpha,
                        ))),
                        border: Border {
                            radius: Radius::from(2.5),
                            ..Default::default()
                        },
                        ..Default::default()
                    }
                }),
            ]
            .spacing(5)
            .align_y(Alignment::Center),
        );
    }
    let songs_pane = container(songs_col)
        .width(Length::Fill)
        .padding(theme::pad4(10.0, 6.0, 0.0, 0.0));

    // Right Queue panel: real blurred currently-playing artwork (unless Flat style).
    let accent_strength = (1.0 - flat_t.clamp(0.0, 1.0)).clamp(0.0, 1.0);
    let queue_bg: Element<'_, Message> = if accent_strength <= 0.005 {
        Space::new().width(Length::Fill).height(Length::Fill).into()
    } else if let Some(blur_h) = app.current_queue_blur_handle() {
        iced_image(blur_h)
            .width(Length::Fill)
            .height(Length::Fill)
            .content_fit(ContentFit::Cover)
            .border_radius(8.0)
            .opacity(0.55_f32 * accent_strength)
            .into()
    } else {
        container(Space::new().width(Length::Fill).height(Length::Fill))
            .width(Length::Fill)
            .height(Length::Fill)
            .style(move |_| container::Style {
                background: Some(Background::Gradient(
                    gradient::Linear::new(Radians(std::f32::consts::PI))
                        .add_stop(
                            0.0,
                            Color::from_rgba(
                                preview_accent.r,
                                preview_accent.g,
                                preview_accent.b,
                                0.55 * accent_strength,
                            ),
                        )
                        .add_stop(1.0, Color::TRANSPARENT)
                        .into(),
                )),
                ..Default::default()
            })
            .into()
    };

    let mut queue_lines = Column::new().spacing(6.5).padding(6);
    queue_lines = queue_lines.push(container(Space::new().width(24).height(4.5)).style(|_| {
        container::Style {
            background: Some(Background::Color(Color::WHITE)),
            border: Border {
                radius: Radius::from(2.5),
                ..Default::default()
            },
            ..Default::default()
        }
    }));
    for _ in 0..4 {
        queue_lines = queue_lines.push(
            container(Space::new().width(Length::Fill).height(3.5)).style(|_| container::Style {
                background: Some(Background::Color(Color::from_rgba(1.0, 1.0, 1.0, 0.40))),
                border: Border {
                    radius: Radius::from(2.0),
                    ..Default::default()
                },
                ..Default::default()
            }),
        );
    }

    let queue_pane = container(
        container(
            stack![queue_bg, queue_lines]
                .width(Length::Fill)
                .height(Length::Fill),
        )
        .width(Length::Fill)
        .height(Length::Fill)
        .clip(true)
        .style(|_| container::Style {
            background: Some(Background::Color(Color::from_rgb(0.067, 0.067, 0.067))),
            border: Border {
                radius: Radius::from(8.0),
                ..Default::default()
            },
            ..Default::default()
        }),
    )
    .width(Length::Fixed(58.0))
    .height(Length::Fill)
    .padding(4);

    // Mini player in browse pane: clear/neutral translucent glass (`bening`), live artwork thumb,
    // and real-time animated size (`Minimalist` <-> `Full`) & shape (`Rounded Bar` <-> `Squared Bar`).
    let mini_thumb: Element<'_, Message> = if let Some(handle) = app.artwork_handle(
        app.current_track
            .as_ref()
            .and_then(|t| t.artwork_url.as_deref()),
    ) {
        iced_image(handle)
            .width(Length::Fixed(art_sz))
            .height(Length::Fixed(art_sz))
            .content_fit(ContentFit::Cover)
            .border_radius(art_corner)
            .into()
    } else {
        container(Space::new().width(art_sz).height(art_sz))
            .style(move |_| container::Style {
                background: Some(Background::Color(Color::from_rgb(0.15, 0.15, 0.18))),
                border: Border {
                    radius: Radius::from(art_corner),
                    ..Default::default()
                },
                ..Default::default()
            })
            .into()
    };

    let progress_pad = lerp(2.0, 7.0, pt);
    let mini_card = container(
        stack![
            row![
                mini_thumb,
                container(Space::new().width(Length::Fill).height(3.5)).style(|_| {
                    container::Style {
                        background: Some(Background::Color(Color::from_rgba(1.0, 1.0, 1.0, 0.72))),
                        border: Border {
                            radius: Radius::from(2.0),
                            ..Default::default()
                        },
                        ..Default::default()
                    }
                }),
                container(Space::new().width(6.5).height(6.5)).style(move |_| container::Style {
                    background: Some(Background::Color(preview_accent)),
                    border: Border {
                        radius: Radius::from(999.0),
                        ..Default::default()
                    },
                    ..Default::default()
                }),
            ]
            .spacing(5)
            .padding(theme::pad4(0.0, 6.0, 0.0, 5.0))
            .width(Length::Fill)
            .height(Length::Fill)
            .align_y(Alignment::Center),
            container(
                row![
                    container(Space::new().width(Length::Fill).height(2.0))
                        .style(move |_| {
                            container::Style {
                                background: Some(Background::Color(preview_accent)),
                                ..Default::default()
                            }
                        })
                        .width(Length::FillPortion(45)),
                    Space::new().width(Length::FillPortion(55)).height(2),
                ]
                .width(Length::Fill),
            )
            .width(Length::Fill)
            .height(Length::Fill)
            .padding(theme::pad4(0.0, progress_pad, 0.0, progress_pad))
            .align_y(Alignment::End),
        ]
        .width(Length::Fill)
        .height(Length::Fill),
    )
    .height(Length::Fixed(mini_h))
    .clip(true)
    .style(move |_| container::Style {
        background: Some(Background::Color(Color::from_rgba(
            0.11, 0.115, 0.135, 0.72,
        ))),
        border: Border {
            color: Color::from_rgba(1.0, 1.0, 1.0, 0.22),
            width: 1.0,
            radius: Radius::from(mini_corner),
        },
        ..Default::default()
    });

    let mini_row: Element<'_, Message> = if mt <= 0.005 {
        mini_card.width(Length::Fill).into()
    } else {
        let bar_p = (1000.0 - 420.0 * mt).round().clamp(520.0, 996.0) as u16;
        let side_p = ((1000_u16.saturating_sub(bar_p)) / 2).max(1);
        row![
            Space::new().width(Length::FillPortion(side_p)).height(1),
            mini_card.width(Length::FillPortion(bar_p)),
            Space::new().width(Length::FillPortion(side_p)).height(1),
        ]
        .width(Length::Fill)
        .align_y(Alignment::Center)
        .into()
    };

    let mini_overlay = container(mini_row)
        .width(Length::Fill)
        .height(Length::Fill)
        .padding(theme::pad4(0.0, 62.0, 8.0, 30.0))
        .align_y(Alignment::End);

    let preview_bg = app.custom_bg_color.unwrap_or(Color::BLACK);
    container(
        stack![
            row![sidebar, songs_pane, queue_pane]
                .width(Length::Fill)
                .height(Length::Fill),
            mini_overlay,
        ]
        .width(Length::Fill)
        .height(Length::Fill),
    )
    .width(Length::Fill)
    .height(Length::Fixed(132.0))
    .clip(true)
    .style(move |_| container::Style {
        background: Some(Background::Color(preview_bg)),
        border: Border {
            color: Color::from_rgba(1.0, 1.0, 1.0, 0.06),
            width: 1.0,
            radius: Radius::from(12.0),
        },
        ..Default::default()
    })
    .into()
}

fn cached_hue_rainbow_handle() -> iced_image::Handle {
    static HUE_BAR: OnceLock<iced_image::Handle> = OnceLock::new();
    HUE_BAR
        .get_or_init(|| {
            const W: u32 = 180;
            let mut rgba = vec![0_u8; (W as usize) * 4];
            for x in 0..W {
                let h = (x as f32 / (W - 1) as f32) * 360.0;
                let c = theme::hsv_to_color(h, 1.0, 1.0);
                let idx = (x as usize) * 4;
                rgba[idx] = (c.r * 255.0).round() as u8;
                rgba[idx + 1] = (c.g * 255.0).round() as u8;
                rgba[idx + 2] = (c.b * 255.0).round() as u8;
                rgba[idx + 3] = 255;
            }
            iced_image::Handle::from_rgba(W, 1, rgba)
        })
        .clone()
}

fn cached_sv_pad_handle(hue_deg: f32, min_v: f32, max_v: f32) -> iced_image::Handle {
    static SV_CACHE: OnceLock<Mutex<HashMap<(u16, u8, u8), iced_image::Handle>>> = OnceLock::new();
    let h_key = (hue_deg.rem_euclid(360.0).round() as u16) % 360;
    let min_key = (min_v.clamp(0.0, 1.0) * 100.0).round() as u8;
    let max_key = (max_v.clamp(0.0, 1.0) * 100.0).round() as u8;
    let cache = SV_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Ok(mut map) = cache.lock() {
        if let Some(h) = map.get(&(h_key, min_key, max_key)) {
            return h.clone();
        }
        const W: u32 = 96;
        const H: u32 = 48;
        let mut rgba = vec![0_u8; (W as usize) * (H as usize) * 4];
        for y in 0..H {
            let v_frac = 1.0 - (y as f32 / (H - 1) as f32);
            let v = min_v + (max_v - min_v) * v_frac;
            for x in 0..W {
                let s = x as f32 / (W - 1) as f32;
                let c = theme::hsv_to_color(f32::from(h_key), s, v);
                let idx = ((y as usize) * (W as usize) + (x as usize)) * 4;
                rgba[idx] = (c.r * 255.0).round() as u8;
                rgba[idx + 1] = (c.g * 255.0).round() as u8;
                rgba[idx + 2] = (c.b * 255.0).round() as u8;
                rgba[idx + 3] = 255;
            }
        }
        let handle = iced_image::Handle::from_rgba(W, H, rgba);
        if map.len() >= 16 {
            map.clear();
        }
        map.insert((h_key, min_key, max_key), handle.clone());
        return handle;
    }
    iced_image::Handle::from_rgba(1, 1, vec![0, 0, 0, 255])
}

#[derive(Debug, Clone, Copy)]
enum ColorPickerTarget {
    AppBg,
    Accent,
}

#[derive(Debug, Clone, Copy)]
struct SpectrumPadOverlay {
    target: ColorPickerTarget,
    h: f32,
    s: f32,
    v: f32,
    min_v: f32,
    max_v: f32,
}

#[derive(Default)]
struct PickerDragState {
    dragging: bool,
}

impl SpectrumPadOverlay {
    fn emit(&self, bounds: Rectangle, pos: Point) -> Message {
        let s = ((pos.x - bounds.x) / bounds.width.max(1.0)).clamp(0.0, 1.0);
        let y_frac = 1.0 - ((pos.y - bounds.y) / bounds.height.max(1.0)).clamp(0.0, 1.0);
        let v = (self.min_v + (self.max_v - self.min_v) * y_frac).clamp(self.min_v, self.max_v);
        match self.target {
            ColorPickerTarget::AppBg => Message::SetCustomBgHsv(self.h, s, v),
            ColorPickerTarget::Accent => Message::SetCustomAccentHsv(self.h, s, v),
        }
    }
}

impl canvas::Program<Message> for SpectrumPadOverlay {
    type State = PickerDragState;

    fn update(
        &self,
        state: &mut Self::State,
        event: &CanvasEvent,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> Option<CanvasAction<Message>> {
        match event {
            CanvasEvent::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) => {
                if let Some(pos) = cursor.position_over(bounds) {
                    state.dragging = true;
                    super::views_browse::set_color_picker_drag_active(true);
                    return Some(CanvasAction::publish(self.emit(bounds, pos)).and_capture());
                }
                None
            }
            CanvasEvent::Mouse(mouse::Event::CursorMoved { .. }) if state.dragging => {
                if let Some(pos) = cursor.position() {
                    return Some(CanvasAction::publish(self.emit(bounds, pos)).and_capture());
                }
                None
            }
            CanvasEvent::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left))
                if state.dragging =>
            {
                state.dragging = false;
                super::views_browse::set_color_picker_drag_active(false);
                Some(CanvasAction::capture())
            }
            CanvasEvent::Touch(iced::touch::Event::FingerPressed { position, .. }) => {
                let hit = cursor
                    .position_over(bounds)
                    .or_else(|| bounds.contains(*position).then_some(*position));
                if let Some(pos) = hit {
                    state.dragging = true;
                    super::views_browse::set_color_picker_drag_active(true);
                    return Some(CanvasAction::publish(self.emit(bounds, pos)).and_capture());
                }
                None
            }
            CanvasEvent::Touch(iced::touch::Event::FingerMoved { position, .. })
                if state.dragging =>
            {
                let pos = cursor.position().unwrap_or(*position);
                Some(CanvasAction::publish(self.emit(bounds, pos)).and_capture())
            }
            CanvasEvent::Touch(
                iced::touch::Event::FingerLifted { .. } | iced::touch::Event::FingerLost { .. },
            ) if state.dragging => {
                state.dragging = false;
                super::views_browse::set_color_picker_drag_active(false);
                Some(CanvasAction::capture())
            }
            CanvasEvent::Window(iced::window::Event::Unfocused) if state.dragging => {
                state.dragging = false;
                super::views_browse::set_color_picker_drag_active(false);
                None
            }
            _ => None,
        }
    }

    fn draw(
        &self,
        _state: &Self::State,
        renderer: &iced::Renderer,
        _theme: &iced::Theme,
        bounds: Rectangle,
        _cursor: mouse::Cursor,
    ) -> Vec<Geometry> {
        let mut frame = Frame::new(renderer, bounds.size());
        let x = self.s.clamp(0.0, 1.0) * bounds.width;
        let span = (self.max_v - self.min_v).max(1e-4);
        let v_norm = ((self.v - self.min_v) / span).clamp(0.0, 1.0);
        let y = (1.0 - v_norm) * bounds.height;
        let center = Point::new(
            x.clamp(6.0, (bounds.width - 6.0).max(6.0)),
            y.clamp(6.0, (bounds.height - 6.0).max(6.0)),
        );
        let preview = theme::hsv_to_color(self.h, self.s, self.v);
        frame.fill(
            &Path::circle(center, 7.5),
            Color::from_rgba(0.0, 0.0, 0.0, 0.65),
        );
        frame.fill(&Path::circle(center, 5.5), preview);
        frame.stroke(
            &Path::circle(center, 6.5),
            Stroke::default().with_color(Color::WHITE).with_width(2.0),
        );
        vec![frame.into_geometry()]
    }

    fn mouse_interaction(
        &self,
        state: &Self::State,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> mouse::Interaction {
        if state.dragging || cursor.is_over(bounds) {
            mouse::Interaction::Crosshair
        } else {
            mouse::Interaction::default()
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct HueBarOverlay {
    target: ColorPickerTarget,
    h: f32,
    s: f32,
    v: f32,
}

impl HueBarOverlay {
    fn emit(&self, bounds: Rectangle, pos: Point) -> Message {
        let h = (((pos.x - bounds.x) / bounds.width.max(1.0)).clamp(0.0, 1.0)) * 360.0;
        match self.target {
            ColorPickerTarget::AppBg => {
                Message::SetCustomBgHsv(h, self.s.max(0.25), self.v.max(0.14))
            }
            ColorPickerTarget::Accent => {
                Message::SetCustomAccentHsv(h, self.s.max(0.45), self.v.max(0.75))
            }
        }
    }
}

impl canvas::Program<Message> for HueBarOverlay {
    type State = PickerDragState;

    fn update(
        &self,
        state: &mut Self::State,
        event: &CanvasEvent,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> Option<CanvasAction<Message>> {
        match event {
            CanvasEvent::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) => {
                if let Some(pos) = cursor.position_over(bounds) {
                    state.dragging = true;
                    super::views_browse::set_color_picker_drag_active(true);
                    return Some(CanvasAction::publish(self.emit(bounds, pos)).and_capture());
                }
                None
            }
            CanvasEvent::Mouse(mouse::Event::CursorMoved { .. }) if state.dragging => {
                if let Some(pos) = cursor.position() {
                    return Some(CanvasAction::publish(self.emit(bounds, pos)).and_capture());
                }
                None
            }
            CanvasEvent::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left))
                if state.dragging =>
            {
                state.dragging = false;
                super::views_browse::set_color_picker_drag_active(false);
                Some(CanvasAction::capture())
            }
            CanvasEvent::Touch(iced::touch::Event::FingerPressed { position, .. }) => {
                let hit = cursor
                    .position_over(bounds)
                    .or_else(|| bounds.contains(*position).then_some(*position));
                if let Some(pos) = hit {
                    state.dragging = true;
                    super::views_browse::set_color_picker_drag_active(true);
                    return Some(CanvasAction::publish(self.emit(bounds, pos)).and_capture());
                }
                None
            }
            CanvasEvent::Touch(iced::touch::Event::FingerMoved { position, .. })
                if state.dragging =>
            {
                let pos = cursor.position().unwrap_or(*position);
                Some(CanvasAction::publish(self.emit(bounds, pos)).and_capture())
            }
            CanvasEvent::Touch(
                iced::touch::Event::FingerLifted { .. } | iced::touch::Event::FingerLost { .. },
            ) if state.dragging => {
                state.dragging = false;
                super::views_browse::set_color_picker_drag_active(false);
                Some(CanvasAction::capture())
            }
            CanvasEvent::Window(iced::window::Event::Unfocused) if state.dragging => {
                state.dragging = false;
                super::views_browse::set_color_picker_drag_active(false);
                None
            }
            _ => None,
        }
    }

    fn draw(
        &self,
        _state: &Self::State,
        renderer: &iced::Renderer,
        _theme: &iced::Theme,
        bounds: Rectangle,
        _cursor: mouse::Cursor,
    ) -> Vec<Geometry> {
        let mut frame = Frame::new(renderer, bounds.size());
        let x = (self.h.rem_euclid(360.0) / 360.0) * bounds.width;
        let center = Point::new(
            x.clamp(8.0, (bounds.width - 8.0).max(8.0)),
            bounds.height * 0.5,
        );
        let hue_col = theme::hsv_to_color(self.h, 1.0, 1.0);
        frame.fill(
            &Path::circle(center, 7.5),
            Color::from_rgba(0.0, 0.0, 0.0, 0.55),
        );
        frame.fill(&Path::circle(center, 5.5), hue_col);
        frame.stroke(
            &Path::circle(center, 6.5),
            Stroke::default().with_color(Color::WHITE).with_width(2.0),
        );
        vec![frame.into_geometry()]
    }

    fn mouse_interaction(
        &self,
        state: &Self::State,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> mouse::Interaction {
        if state.dragging || cursor.is_over(bounds) {
            mouse::Interaction::Pointer
        } else {
            mouse::Interaction::default()
        }
    }
}

fn color_swatch_btn<'a>(color: Color, selected: bool, on_press: Message) -> Element<'a, Message> {
    button(
        container(if selected {
            Element::from(icon_svg(
                Icon::Check,
                13.0,
                if theme::is_light_color(color) {
                    Color::BLACK
                } else {
                    Color::WHITE
                },
            ))
        } else {
            Space::new().width(13).height(13).into()
        })
        .width(Length::Fixed(26.0))
        .height(Length::Fixed(26.0))
        .align_x(Alignment::Center)
        .align_y(Alignment::Center)
        .style(move |_| container::Style {
            background: Some(Background::Color(color)),
            border: Border {
                color: if selected {
                    Color::WHITE
                } else {
                    Color::from_rgba(1.0, 1.0, 1.0, 0.24)
                },
                width: if selected { 2.0 } else { 1.0 },
                radius: Radius::from(999.0),
            },
            ..Default::default()
        }),
    )
    .padding(0)
    .style(|_, _| button::Style {
        background: None,
        ..Default::default()
    })
    .on_press(on_press)
    .into()
}

#[allow(clippy::too_many_arguments)]
fn spectrum_picker_block<'a>(
    title: &'a str,
    subtitle: &'a str,
    status_label: String,
    active_color: Color,
    is_custom: bool,
    reset_label: &'a str,
    reset_msg: Message,
    presets: Vec<(Option<Color>, Color)>,
    target: ColorPickerTarget,
    hsv: (f32, f32, f32),
    min_v: f32,
    max_v: f32,
) -> Element<'a, Message> {
    let (h, s, v) = hsv;
    let mut header = row![
        container(Space::new().width(20).height(20)).style(move |_| container::Style {
            background: Some(Background::Color(active_color)),
            border: Border {
                color: Color::from_rgba(1.0, 1.0, 1.0, 0.28),
                width: 1.0,
                radius: Radius::from(999.0),
            },
            ..Default::default()
        }),
        column![
            text(title)
                .font(FONT_SEMIBOLD)
                .size(13.5)
                .color(TEXT_PRIMARY),
            text(subtitle)
                .font(FONT_REGULAR)
                .size(11.5)
                .color(TEXT_SECONDARY),
        ]
        .spacing(2)
        .width(Length::Fill),
        container(
            text(status_label)
                .font(FONT_MEDIUM)
                .size(11.5)
                .color(TEXT_SECONDARY),
        )
        .padding([4, 9])
        .style(|_| container::Style {
            background: Some(Background::Color(Color::from_rgba(1.0, 1.0, 1.0, 0.07))),
            border: Border {
                radius: Radius::from(999.0),
                ..Default::default()
            },
            ..Default::default()
        }),
    ]
    .spacing(10)
    .align_y(Alignment::Center);

    if is_custom {
        header = header.push(
            button(
                text(reset_label)
                    .font(FONT_MEDIUM)
                    .size(11.5)
                    .color(TEXT_PRIMARY),
            )
            .padding([5, 10])
            .style(|_, s| theme::glass_pill_btn(false, None, s))
            .on_press(reset_msg),
        );
    }

    let swatch_row =
        presets
            .into_iter()
            .fold(Row::new().spacing(8), |r, (opt_col, display_col)| {
                let sel = match opt_col {
                    None => !is_custom,
                    Some(c) => {
                        is_custom
                            && (c.r - active_color.r).abs() < 0.03
                            && (c.g - active_color.g).abs() < 0.03
                            && (c.b - active_color.b).abs() < 0.03
                    }
                };
                let msg = match target {
                    ColorPickerTarget::AppBg => Message::SetCustomBgColor(opt_col),
                    ColorPickerTarget::Accent => Message::SetCustomAccentColor(opt_col),
                };
                r.push(color_swatch_btn(display_col, sel, msg))
            });

    let sv_pad = container(
        stack![
            iced_image(cached_sv_pad_handle(h, min_v, max_v))
                .width(Length::Fill)
                .height(Length::Fill)
                .content_fit(ContentFit::Fill)
                .border_radius(10.0),
            Canvas::new(SpectrumPadOverlay {
                target,
                h,
                s,
                v,
                min_v,
                max_v,
            })
            .width(Length::Fill)
            .height(Length::Fill),
        ]
        .width(Length::Fill)
        .height(Length::Fill),
    )
    .width(Length::Fill)
    .height(Length::Fixed(116.0))
    .clip(true)
    .style(|_| container::Style {
        border: Border {
            color: Color::from_rgba(1.0, 1.0, 1.0, 0.14),
            width: 1.0,
            radius: Radius::from(10.0),
        },
        ..Default::default()
    });

    let hue_bar = container(
        stack![
            iced_image(cached_hue_rainbow_handle())
                .width(Length::Fill)
                .height(Length::Fill)
                .content_fit(ContentFit::Fill)
                .border_radius(11.0),
            Canvas::new(HueBarOverlay { target, h, s, v })
                .width(Length::Fill)
                .height(Length::Fill),
        ]
        .width(Length::Fill)
        .height(Length::Fill),
    )
    .width(Length::Fill)
    .height(Length::Fixed(24.0))
    .clip(true)
    .style(|_| container::Style {
        border: Border {
            color: Color::from_rgba(1.0, 1.0, 1.0, 0.14),
            width: 1.0,
            radius: Radius::from(11.0),
        },
        ..Default::default()
    });

    column![header, swatch_row, sv_pad, hue_bar]
        .spacing(10)
        .width(Length::Fill)
        .into()
}

fn slider_mockup<'a>(classic: bool, accent: Color) -> Element<'a, Message> {
    let track_h = if classic { 3.0 } else { 6.0 };
    let thumb_sz = if classic { 12.0 } else { 4.0 };
    row![
        container(Space::new().width(76).height(track_h)).style(move |_| container::Style {
            background: Some(Background::Color(accent)),
            border: Border {
                radius: Radius::from(999.0),
                ..Default::default()
            },
            ..Default::default()
        }),
        container(Space::new().width(thumb_sz).height(thumb_sz)).style(|_| container::Style {
            background: Some(Background::Color(Color::WHITE)),
            border: Border {
                radius: Radius::from(999.0),
                ..Default::default()
            },
            ..Default::default()
        }),
        container(Space::new().width(56).height(track_h)).style(|_| container::Style {
            background: Some(Background::Color(Color::from_rgba(1.0, 1.0, 1.0, 0.18))),
            border: Border {
                radius: Radius::from(999.0),
                ..Default::default()
            },
            ..Default::default()
        }),
    ]
    .spacing(1)
    .align_y(Alignment::Center)
    .into()
}

fn view_appearance<'a>(app: &'a RecordLabsApp) -> Element<'a, Message> {
    let accent = app.effective_accent();

    let material_group = settings_group(
        "Material",
        vec![setting_toggle(
            None,
            "Liquid Glass Material",
            "Translucent frosted glass headers, dialogs, and controls",
            app.liquid_glass_material,
            true,
            accent,
            Message::ToggleLiquidGlass(!app.liquid_glass_material),
        )],
    );

    let visuals_group = settings_group(
        "Visuals",
        vec![
            setting_toggle(
                None,
                "Animated artwork",
                "Play motion artwork on the Now Playing screen when available",
                app.animated_artwork,
                true,
                accent,
                Message::ToggleAnimatedArtwork(!app.animated_artwork),
            ),
            setting_toggle(
                None,
                "Pause visuals in the background",
                "Stop artwork motion and video rendering when the window is unfocused",
                app.pause_visuals_in_background,
                true,
                accent,
                Message::TogglePauseVisualsInBackground(!app.pause_visuals_in_background),
            ),
        ],
    );

    let live_pill_t =
        super::lyrics_canvas::ease_out_cubic(app.mini_player_pill_anim.clamp(0.0, 1.0));
    let live_min_t =
        super::lyrics_canvas::ease_out_cubic(app.mini_player_minimalist_anim.clamp(0.0, 1.0));
    let is_flat_style = app.theme_style == "flat";
    let is_flat_queue_style = app.theme_style == "flatQueue";
    let live_queue_flat_t = app.browse_queue_flat_t();

    let live_accent_base = app.custom_accent_color.unwrap_or(app.accent_color);
    let style_cards = settings_group(
        "Style",
        vec![entry(
            false,
            container(
                column![
                    row![
                        kmp_appearance_preview_card(
                            "Accent colours",
                            if app.custom_accent_color.is_some() {
                                "Using your custom accent colour"
                            } else {
                                "Icons and highlights follow the song's artwork"
                            },
                            !is_flat_style && !is_flat_queue_style,
                            kmp_app_preview(app, live_accent_base, 0.0, live_pill_t, live_min_t,),
                            Message::SetThemeStyle("accent".into()),
                        ),
                        kmp_appearance_preview_card(
                            "Flat queue",
                            "Accent colours everywhere, flat queue on Home",
                            is_flat_queue_style,
                            kmp_app_preview(app, live_accent_base, 1.0, live_pill_t, live_min_t,),
                            Message::SetThemeStyle("flatQueue".into()),
                        ),
                        kmp_appearance_preview_card(
                            "Flat",
                            "Neutral white icons, no colour behind the queue",
                            is_flat_style,
                            kmp_app_preview(app, theme::FLAT_ACCENT, 1.0, live_pill_t, live_min_t,),
                            Message::SetThemeStyle("flat".into()),
                        ),
                    ]
                    .spacing(12),
                    text("Queue background styles (Flat queue) take full effect on landscape, tablet, or desktop layouts; Accent & Flat icon colours apply everywhere.")
                        .font(FONT_REGULAR)
                        .size(11.5)
                        .line_height(1.35)
                        .color(TEXT_TERTIARY),
                ]
                .spacing(10),
            )
            .padding(14)
            .into(),
        )],
    );

    let bg_presets = vec![
        (None, Color::BLACK),
        (
            theme::parse_hex_color("#0B132B"),
            theme::parse_hex_color("#0B132B").unwrap_or(Color::BLACK),
        ),
        (
            theme::parse_hex_color("#0B2018"),
            theme::parse_hex_color("#0B2018").unwrap_or(Color::BLACK),
        ),
        (
            theme::parse_hex_color("#1E0F2B"),
            theme::parse_hex_color("#1E0F2B").unwrap_or(Color::BLACK),
        ),
        (
            theme::parse_hex_color("#280D14"),
            theme::parse_hex_color("#280D14").unwrap_or(Color::BLACK),
        ),
        (
            theme::parse_hex_color("#201510"),
            theme::parse_hex_color("#201510").unwrap_or(Color::BLACK),
        ),
        (
            theme::parse_hex_color("#1A1E26"),
            theme::parse_hex_color("#1A1E26").unwrap_or(Color::BLACK),
        ),
        (
            theme::parse_hex_color("#0A2229"),
            theme::parse_hex_color("#0A2229").unwrap_or(Color::BLACK),
        ),
    ];
    let accent_presets = vec![
        (
            theme::parse_hex_color("#FF4D6D"),
            theme::parse_hex_color("#FF4D6D").unwrap_or(Color::WHITE),
        ),
        (
            theme::parse_hex_color("#3B82F6"),
            theme::parse_hex_color("#3B82F6").unwrap_or(Color::WHITE),
        ),
        (
            theme::parse_hex_color("#22C55E"),
            theme::parse_hex_color("#22C55E").unwrap_or(Color::WHITE),
        ),
        (
            theme::parse_hex_color("#F59E0B"),
            theme::parse_hex_color("#F59E0B").unwrap_or(Color::WHITE),
        ),
        (
            theme::parse_hex_color("#A855F7"),
            theme::parse_hex_color("#A855F7").unwrap_or(Color::WHITE),
        ),
        (
            theme::parse_hex_color("#EC4899"),
            theme::parse_hex_color("#EC4899").unwrap_or(Color::WHITE),
        ),
        (
            theme::parse_hex_color("#06B6D4"),
            theme::parse_hex_color("#06B6D4").unwrap_or(Color::WHITE),
        ),
        (
            theme::parse_hex_color("#FB923C"),
            theme::parse_hex_color("#FB923C").unwrap_or(Color::WHITE),
        ),
    ];
    let active_bg = app.custom_bg_color.unwrap_or(Color::BLACK);
    let bg_status = match app.custom_bg_color {
        Some(c) => theme::color_to_hex(c),
        None => "Default (#000000)".into(),
    };
    let accent_status = match app.custom_accent_color {
        Some(c) => theme::color_to_hex(c),
        None => "Following artwork".into(),
    };
    let theme_colors_group = settings_group(
        "Theme & Colors",
        vec![
            entry(
                false,
                container(spectrum_picker_block(
                    "App background",
                    "Customize the app canvas & surfaces across the full colour spectrum",
                    bg_status,
                    active_bg,
                    app.custom_bg_color.is_some(),
                    "Reset",
                    Message::SetCustomBgColor(None),
                    bg_presets,
                    ColorPickerTarget::AppBg,
                    app.custom_bg_hsv,
                    0.0,
                    0.48,
                ))
                .padding(14)
                .into(),
            ),
            entry(
                true,
                container(spectrum_picker_block(
                    "Accent colour",
                    "Pick any custom accent colour or follow the active song's artwork",
                    accent_status,
                    live_accent_base,
                    app.custom_accent_color.is_some(),
                    "Follow artwork",
                    Message::SetCustomAccentColor(None),
                    accent_presets,
                    ColorPickerTarget::Accent,
                    app.custom_accent_hsv,
                    0.35,
                    1.0,
                ))
                .padding(14)
                .into(),
            ),
        ],
    );

    let mut mini_entries = vec![entry(
        false,
        container(
            column![
                text("Shape")
                    .font(FONT_MEDIUM)
                    .size(13)
                    .color(TEXT_SECONDARY),
                row![
                    kmp_appearance_preview_card(
                        "Rounded Bar",
                        "A pill with round ends",
                        app.mini_player_pill,
                        kmp_app_preview(app, accent, live_queue_flat_t, 1.0, live_min_t),
                        Message::ToggleMiniPlayerShape(true),
                    ),
                    kmp_appearance_preview_card(
                        "Squared Bar",
                        "Square sides with slightly rounded corners",
                        !app.mini_player_pill,
                        kmp_app_preview(app, accent, live_queue_flat_t, 0.0, live_min_t),
                        Message::ToggleMiniPlayerShape(false),
                    ),
                ]
                .spacing(12),
                text("Size")
                    .font(FONT_MEDIUM)
                    .size(13)
                    .color(TEXT_SECONDARY),
                row![
                    kmp_appearance_preview_card(
                        "Minimalist",
                        "Compact centered bar",
                        app.mini_player_minimalist,
                        kmp_app_preview(app, accent, live_queue_flat_t, live_pill_t, 1.0),
                        Message::ToggleMiniPlayerSize(true),
                    ),
                    kmp_appearance_preview_card(
                        "Full",
                        "Full-width bottom bar",
                        !app.mini_player_minimalist,
                        kmp_app_preview(app, accent, live_queue_flat_t, live_pill_t, 0.0),
                        Message::ToggleMiniPlayerSize(false),
                    ),
                ]
                .spacing(12),
            ]
            .spacing(12),
        )
        .padding(14)
        .into(),
    )];
    if app.mini_player_minimalist && !app.is_compact_layout() {
        let pct = (app.mini_player_minimalist_scale * 100.0).round() as i32;
        mini_entries.push(setting_slider(
            app,
            "Minimalist size",
            "Adjust the minimalist mini player size in real time",
            format!("{pct}%"),
            app.mini_player_minimalist_scale,
            super::MINI_PLAYER_MINIMALIST_SCALE_MIN..=super::MINI_PLAYER_MINIMALIST_SCALE_MAX,
            0.01,
            Message::SetMiniPlayerMinimalistScale,
            Some(Message::ResetMiniPlayerMinimalistScale),
        ));
    }
    let mini_cards = settings_group("Mini player (Landscape mode)", mini_entries);

    let sliders_group = settings_group(
        "Sliders",
        vec![
            entry(
                false,
                container(
                    column![
                        text("Song position slider")
                            .font(FONT_MEDIUM)
                            .size(13)
                            .color(TEXT_SECONDARY),
                        row![
                            preview_card(
                                "Modern",
                                "Smooth capsule track",
                                app.seek_bar_style != "classic",
                                accent,
                                slider_mockup(false, accent),
                                Message::SetSeekBarStyle("modern".into()),
                            ),
                            preview_card(
                                "Classic",
                                "Thin line + thumb",
                                app.seek_bar_style == "classic",
                                accent,
                                slider_mockup(true, accent),
                                Message::SetSeekBarStyle("classic".into()),
                            ),
                        ]
                        .spacing(10),
                    ]
                    .spacing(8),
                )
                .padding(14)
                .into(),
            ),
            entry(
                false,
                container(
                    column![
                        text("Volume slider")
                            .font(FONT_MEDIUM)
                            .size(13)
                            .color(TEXT_SECONDARY),
                        row![
                            preview_card(
                                "Modern",
                                "Smooth capsule track",
                                app.volume_bar_style != "classic",
                                accent,
                                slider_mockup(false, accent),
                                Message::SetVolumeBarStyle("modern".into()),
                            ),
                            preview_card(
                                "Classic",
                                "Thin line + thumb",
                                app.volume_bar_style == "classic",
                                accent,
                                slider_mockup(true, accent),
                                Message::SetVolumeBarStyle("classic".into()),
                            ),
                        ]
                        .spacing(10),
                    ]
                    .spacing(8),
                )
                .padding(14)
                .into(),
            ),
        ],
    );

    let wait_group = settings_group(
        "Lyrics wait indicator",
        vec![entry(
            false,
            container(
                row![
                    preview_card(
                        "Music note",
                        "Animated note pulse during gaps",
                        app.lyrics_wait_style != "ring",
                        accent,
                        icon_svg(Icon::MusicNote, 24.0, accent),
                        Message::SetLyricsWaitStyle("note".into()),
                    ),
                    preview_card(
                        "Ring",
                        "Countdown progress ring",
                        app.lyrics_wait_style == "ring",
                        accent,
                        container(icon_svg(Icon::Timer, 24.0, accent)).into(),
                        Message::SetLyricsWaitStyle("ring".into()),
                    ),
                ]
                .spacing(10),
            )
            .padding(14)
            .into(),
        )],
    );

    let global_off = app.global_lyrics_offset_ms;
    let offset_label = if global_off == 0 {
        "In sync".to_string()
    } else if global_off > 0 {
        format!("Delay +{global_off} ms")
    } else {
        format!("Advance {} ms", -global_off)
    };

    let is_narrow_lyrics = app.is_compact_layout() || app.window_size.width < 980.0;
    let cur_lyrics_size = if is_narrow_lyrics {
        app.lyrics_font_size_narrow
    } else {
        app.lyrics_font_size
    };
    let lyrics_group = settings_group(
        "Lyrics",
        vec![
            setting_slider(
                app,
                "Lyrics text size",
                if is_narrow_lyrics {
                    "Portrait layout (saved separately from landscape — default 28 sp)"
                } else {
                    "Landscape layout (saved separately from portrait — default 36 sp)"
                },
                format!("{} sp", cur_lyrics_size.round() as i32),
                cur_lyrics_size,
                20.0..=68.0,
                1.0,
                if is_narrow_lyrics {
                    Message::SetLyricsFontSizeNarrow
                } else {
                    Message::SetLyricsFontSize
                },
                Some(Message::ResetLyricsFontSize(!is_narrow_lyrics)),
            ),
            setting_slider(
                app,
                "Lyrics timing offset",
                "Global shift applied across all synced lyrics",
                offset_label,
                global_off as f32,
                -5000.0..=5000.0,
                50.0,
                |v| Message::SetGlobalLyricsOffsetMs(v.round() as i32),
                Some(Message::ResetGlobalLyricsOffsetMs),
            ),
        ],
    );

    column![
        material_group,
        visuals_group,
        style_cards,
        theme_colors_group,
        mini_cards,
        sliders_group,
        wait_group,
        lyrics_group,
    ]
    .spacing(18)
    .width(Length::Fill)
    .into()
}

fn view_playback_settings<'a>(app: &'a RecordLabsApp) -> Element<'a, Message> {
    let accent = app.effective_accent();
    let crossfade_on = app.playback.crossfade_seconds > 0;

    let mut audio_rows = vec![
        entry(
            false,
            container(
                row![
                    column![
                        text("Audio quality")
                            .font(FONT_MEDIUM)
                            .size(14)
                            .color(TEXT_PRIMARY),
                        text("Used from the next song")
                            .font(FONT_REGULAR)
                            .size(12)
                            .color(TEXT_SECONDARY),
                    ]
                    .spacing(2)
                    .width(Length::Fill),
                    row![
                        button(text("High").font(FONT_MEDIUM).size(12).color(
                            if !app.low_quality {
                                Color::from_rgb(0.067, 0.067, 0.078)
                            } else {
                                TEXT_PRIMARY
                            }
                        ),)
                        .padding([6, 12])
                        .style(|_, s| theme::dialog_pill_btn(!app.low_quality, s))
                        .on_press(Message::ToggleLowQuality(false)),
                        button(text("Low (saves data)").font(FONT_MEDIUM).size(12).color(
                            if app.low_quality {
                                Color::from_rgb(0.067, 0.067, 0.078)
                            } else {
                                TEXT_PRIMARY
                            }
                        ),)
                        .padding([6, 12])
                        .style(|_, s| theme::dialog_pill_btn(app.low_quality, s))
                        .on_press(Message::ToggleLowQuality(true)),
                    ]
                    .spacing(8),
                ]
                .spacing(12)
                .align_y(Alignment::Center),
            )
            .padding([13, 16])
            .into(),
        ),
        setting_toggle(
            None,
            "Normalize volume",
            "Balance loudness across tracks",
            app.playback.normalize_volume,
            true,
            accent,
            Message::ToggleNormalizeVolume(!app.playback.normalize_volume),
        ),
        setting_toggle(
            None,
            "Crossfade",
            "Smoothly blend from the end of one song into the next",
            crossfade_on,
            true,
            accent,
            Message::ToggleCrossfadeEnabled(!crossfade_on),
        ),
    ];
    if crossfade_on {
        audio_rows.push(setting_slider(
            app,
            "Crossfade length",
            "Duration of overlap between tracks",
            format!("{} s", app.playback.crossfade_seconds),
            app.playback.crossfade_seconds as f32,
            1.0..=12.0,
            1.0,
            |v| Message::CrossfadeChanged(v.round() as i32),
            Some(Message::ResetCrossfade),
        ));
    }

    let queue_group = settings_group(
        "Queue",
        vec![
            setting_toggle(
                None,
                "Autoplay",
                "Keep playing similar tracks when your queue ends",
                app.autoplay,
                true,
                accent,
                Message::ToggleAutoplay(!app.autoplay),
            ),
            setting_toggle(
                None,
                "Load more automatically",
                "Prefill related songs ahead of time while playing radio",
                app.auto_load_more,
                true,
                accent,
                Message::ToggleAutoLoadMore(!app.auto_load_more),
            ),
            setting_toggle(
                None,
                "Skip songs that can't play",
                "Advance automatically when a stream fails to resolve",
                app.auto_skip_next_on_error,
                true,
                accent,
                Message::ToggleAutoSkipNextOnError(!app.auto_skip_next_on_error),
            ),
            setting_toggle(
                None,
                "Remember volume",
                "Restore volume level across restarts",
                app.remember_volume,
                true,
                accent,
                Message::ToggleRememberVolume(!app.remember_volume),
            ),
            setting_toggle(
                None,
                "Remember shuffle and repeat",
                "Restore shuffle and repeat modes across restarts",
                app.remember_shuffle_and_repeat,
                true,
                accent,
                Message::ToggleRememberShuffleAndRepeat(!app.remember_shuffle_and_repeat),
            ),
            setting_toggle(
                None,
                "Remember speed and pitch",
                "Restore tempo and pitch adjustments across restarts",
                app.remember_speed_and_pitch,
                true,
                accent,
                Message::ToggleRememberSpeedAndPitch(!app.remember_speed_and_pitch),
            ),
        ],
    );

    let history_group = settings_group(
        "Listening history",
        vec![setting_slider(
            app,
            "Count a listen after",
            "How long a song plays before it enters My Top 50 & stats",
            format!("{} s", app.history_min_seconds),
            app.history_min_seconds as f32,
            1.0..=100.0,
            1.0,
            |v| Message::SetHistoryMinSeconds(v.round() as i32),
            Some(Message::ResetHistoryMinSeconds),
        )],
    );

    column![
        settings_group("Audio", audio_rows),
        queue_group,
        history_group
    ]
    .spacing(18)
    .width(Length::Fill)
    .into()
}

fn stream_source_meta(src: &str) -> (&'static str, &'static str, bool) {
    match src {
        "IOS" => ("iOS", "Fast mobile client stream", false),
        "ANDROID_VR" => (
            "Android VR",
            "High-reliability stereo & opus streams",
            false,
        ),
        "WEB_REMIX" => ("Web", "YouTube Music web player client", false),
        "TVHTML5_SIMPLY_EMBEDDED_PLAYER" => ("TV (embedded)", "Fallback embedded TV player", false),
        "VISIONOS" => ("visionOS", "Spatial / Apple headset client", false),
        "NEWPIPE" => ("NewPipe", "Pure extractor fallback", true),
        "YTDLP" => ("yt-dlp", "External CLI extractor fallback", true),
        _ => ("Client", "InnerTube stream source", false),
    }
}

fn view_stream_sources<'a>(app: &'a RecordLabsApp) -> Element<'a, Message> {
    let accent = app.effective_accent();
    let enabled_count = ALL_STREAM_SOURCES
        .iter()
        .filter(|s| app.prefs.is_stream_source_enabled(s))
        .count();

    let mut yt_rows = Vec::new();
    let mut fb_rows = Vec::new();
    for src in ALL_STREAM_SOURCES {
        let on = app.prefs.is_stream_source_enabled(src);
        let allowed = toggle_allowed(on, enabled_count);
        let (title, sub, is_fallback) = stream_source_meta(src);
        let row = setting_toggle(
            None,
            title,
            sub,
            on,
            allowed,
            accent,
            Message::ToggleStreamSource(src.to_string()),
        );
        if is_fallback {
            fb_rows.push(row);
        } else {
            yt_rows.push(row);
        }
    }

    column![
        settings_group("YouTube clients", yt_rows),
        settings_group("Fallbacks", fb_rows),
        container(
            text("At least one stream source must stay enabled. Clients race concurrently and pick the quickest healthy stream.")
                .font(FONT_REGULAR)
                .size(12)
                .color(TEXT_TERTIARY),
        )
        .padding([0, 6]),
    ]
    .spacing(16)
    .width(Length::Fill)
    .into()
}

fn lyrics_provider_desc(prov: &str) -> (&'static str, &'static str) {
    match prov {
        "Paxsenix" => ("Paxsenix", "Apple Music & synced word-by-word lyrics"),
        "LRC.RED" => ("LRC.RED", "Word-synced Apple Music TTML & LRC lyrics"),
        "BetterLyrics" | "Better Lyrics" => {
            ("BetterLyrics", "Word-synced syllable timing database")
        }
        "Musixmatch" => (
            "Musixmatch",
            "Rich-synced & line-synced global lyrics catalog",
        ),
        "KuGou" => ("KuGou", "Synced karaoke lyrics & Asian catalog"),
        "LRCLIB" | "LRCLib" => ("LRCLIB", "Community synced & plain LRC database"),
        "LyricsPlus" => ("LyricsPlus", "Multi-source synced lyrics aggregator"),
        "SimpMusic" => ("SimpMusic", "Community synced & translated lyrics"),
        "YouTube Music" => ("YouTube Music", "Built-in track lyrics from YouTube Music"),
        _ => ("Provider", "Lyrics source"),
    }
}

fn view_content_settings<'a>(app: &'a RecordLabsApp) -> Element<'a, Message> {
    let accent = app.effective_accent();
    let enabled_prov = ALL_LYRICS_PROVIDERS
        .iter()
        .filter(|p| app.prefs.is_lyrics_provider_enabled(p))
        .count();

    let general_group = settings_group(
        "General",
        vec![
            setting_row(
                Some(Icon::Public),
                "Content region",
                "Country catalog for charts, new releases, and moods",
                Some(app.content_region.clone()),
                None,
                true,
                true,
                Some(Message::OpenModal(ActiveModal::RegionPicker)),
            ),
            setting_toggle(
                None,
                "Hide explicit tracks",
                "Filter explicit songs from Home, search, albums, and radio",
                app.hide_explicit,
                true,
                accent,
                Message::ToggleExplicitFilter(!app.hide_explicit),
            ),
        ],
    );

    let mut prov_rows = Vec::with_capacity(ALL_LYRICS_PROVIDERS.len());
    for (idx, prov) in ALL_LYRICS_PROVIDERS.iter().enumerate() {
        let on = app.prefs.is_lyrics_provider_enabled(prov);
        let allowed = toggle_allowed(on, enabled_prov);
        let (title, sub) = lyrics_provider_desc(prov);
        prov_rows.push(setting_toggle(
            None,
            format!("{}. {title}", idx + 1),
            sub,
            on,
            allowed,
            accent,
            Message::ToggleLyricsProvider(prov.to_string()),
        ));
    }

    let romanize_group = settings_group(
        "Romanization",
        vec![setting_toggle(
            None,
            "Show pronunciation",
            "Display romanized lyrics for Japanese, Korean, Chinese and Cyrillic scripts",
            app.romanize_enabled,
            true,
            accent,
            Message::ToggleRomanize(!app.romanize_enabled),
        )],
    );

    column![
        general_group,
        settings_group("Lyrics providers", prov_rows),
        container(
            text("Lyrics are fetched in priority order (1–7) until a matching result is found.")
                .font(FONT_REGULAR)
                .size(12)
                .color(TEXT_TERTIARY),
        )
        .padding([0, 6]),
        romanize_group,
    ]
    .spacing(16)
    .width(Length::Fill)
    .into()
}

fn view_lyrics_settings<'a>(app: &'a RecordLabsApp) -> Element<'a, Message> {
    let accent = app.effective_accent();
    settings_group(
        "Translation",
        vec![
            setting_toggle(
                None,
                "Translate lyrics",
                "Show translated lines below original lyrics",
                app.lyrics_translate_enabled,
                true,
                accent,
                Message::ToggleTranslateLyrics(!app.lyrics_translate_enabled),
            ),
            setting_row(
                Some(Icon::Translate),
                "Target language",
                "Choose what language lyrics are translated into",
                Some(lyrics_language_name(&app.lyrics_target_lang)),
                None,
                true,
                true,
                Some(Message::OpenModal(ActiveModal::LyricsLanguage)),
            ),
            setting_row(
                None,
                "Translation provider",
                lyrics_translation_provider_desc(&app.lyrics_translation_provider),
                Some(
                    lyrics_translation_provider_name(&app.lyrics_translation_provider).to_string(),
                ),
                None,
                false,
                true,
                Some(Message::OpenModal(ActiveModal::LyricsTranslationProvider)),
            ),
        ],
    )
}

fn view_privacy_settings<'a>(app: &'a RecordLabsApp) -> Element<'a, Message> {
    let accent = app.effective_accent();
    column![
        settings_group(
            "Listening history",
            vec![
                setting_toggle(
                    None,
                    "Pause listen history",
                    "Stop adding newly played tracks to recently played & charts",
                    app.pause_listen_history,
                    true,
                    accent,
                    Message::TogglePauseListenHistory(!app.pause_listen_history),
                ),
                setting_row(
                    None,
                    "Clear listening history",
                    "Reset Recently played, My Top 50, Weekly Most and Monthly Most",
                    None,
                    None,
                    false,
                    true,
                    Some(Message::OpenModal(ActiveModal::Confirm(
                        ConfirmKind::ClearListenHistory,
                    ))),
                ),
            ],
        ),
        settings_group(
            "Search history",
            vec![
                setting_toggle(
                    None,
                    "Pause search history",
                    "Stop saving queries locally when searching",
                    app.pause_search_history,
                    true,
                    accent,
                    Message::TogglePauseSearchHistory(!app.pause_search_history),
                ),
                setting_row(
                    None,
                    "Clear search history",
                    "Remove all recent local search suggestions",
                    None,
                    None,
                    false,
                    true,
                    Some(Message::OpenModal(ActiveModal::Confirm(
                        ConfirmKind::ClearSearchHistory,
                    ))),
                ),
            ],
        ),
    ]
    .spacing(18)
    .width(Length::Fill)
    .into()
}

fn format_bytes(bytes: u64) -> String {
    if bytes < 1_024 {
        format!("{bytes} B")
    } else if bytes < 1_024 * 1_024 {
        format!("{:.1} KB", (bytes as f64) / 1_024.0)
    } else if bytes < 1_024 * 1_024 * 1_024 {
        format!("{:.1} MB", (bytes as f64) / (1_024.0 * 1_024.0))
    } else {
        format!("{:.2} GB", (bytes as f64) / (1_024.0 * 1_024.0 * 1_024.0))
    }
}

fn view_storage_settings<'a>(app: &'a RecordLabsApp) -> Element<'a, Message> {
    let (audio_mb, art_mb, lyr_mb) = app.storage_sizes.unwrap_or((0.0, 0.0, 0.0));
    let dl_count = app.runtime.audio_cache.download_count();
    let dl_bytes = app
        .runtime
        .audio_cache
        .download_bytes()
        .saturating_add(app.runtime.audio_cache.offline_artwork_bytes());
    let cache_bytes = (audio_mb * 1_048_576.0).round().max(0.0) as u64;
    let art_bytes = (art_mb * 1_048_576.0).round().max(0.0) as u64;
    let lyr_bytes = (lyr_mb * 1_048_576.0).round().max(0.0) as u64;

    let downloads_group = settings_group(
        "Downloads",
        vec![
            setting_row(
                Some(Icon::DownloadDone),
                "Downloaded songs",
                "Offline tracks and artwork saved to this device",
                Some(format!("{dl_count} · {}", format_bytes(dl_bytes))),
                None,
                false,
                true,
                None,
            ),
            setting_row(
                None,
                "Remove all downloads",
                "Delete downloaded files (keeps the song playing right now)",
                None,
                None,
                false,
                dl_count > 0,
                Some(Message::OpenModal(ActiveModal::Confirm(
                    ConfirmKind::RemoveAllDownloads,
                ))),
            ),
        ],
    );

    let limit_options: &[(i32, &str)] = &[
        (0, "No limit"),
        (256, "256 MB"),
        (512, "512 MB"),
        (1024, "1 GB"),
        (2048, "2 GB"),
        (4096, "4 GB"),
        (8192, "8 GB"),
    ];
    let mut limit_pills = Row::new().spacing(6).align_y(Alignment::Center);
    for (mb, lbl) in limit_options {
        let sel = app.song_cache_limit_mb == *mb;
        limit_pills = limit_pills.push(
            button(text(*lbl).font(FONT_MEDIUM).size(11).color(if sel {
                Color::from_rgb(0.067, 0.067, 0.078)
            } else {
                TEXT_PRIMARY
            }))
            .padding([5, 9])
            .style(move |_, s| theme::dialog_pill_btn(sel, s))
            .on_press(Message::SetSongCacheLimit(*mb)),
        );
    }

    let cache_group = settings_group(
        "Cache",
        vec![
            setting_row(
                None,
                "Cached songs",
                "Temporary streamed audio stored for fast replay",
                Some(if app.storage_sizes.is_some() {
                    format_bytes(cache_bytes)
                } else {
                    "Measuring…".into()
                }),
                None,
                false,
                true,
                None,
            ),
            setting_row(
                None,
                "Clear song cache",
                "Free cached audio chunks (keeps the song playing right now)",
                None,
                None,
                false,
                true,
                Some(Message::OpenModal(ActiveModal::Confirm(
                    ConfirmKind::ClearSongCache,
                ))),
            ),
            entry(
                false,
                container(
                    column![
                        text("Maximum cache size")
                            .font(FONT_MEDIUM)
                            .size(14)
                            .color(TEXT_PRIMARY),
                        super::views_browse::horizontal_drag_scrollable(limit_pills),
                    ]
                    .spacing(8),
                )
                .padding([13, 16])
                .into(),
            ),
            setting_row(
                None,
                "Image cache",
                "Cached album covers and artist portraits",
                Some(if app.storage_sizes.is_some() {
                    format_bytes(art_bytes)
                } else {
                    "Measuring…".into()
                }),
                None,
                false,
                true,
                Some(Message::OpenModal(ActiveModal::Confirm(
                    ConfirmKind::ClearImageCache,
                ))),
            ),
            setting_row(
                None,
                "Lyrics cache",
                "Saved synced lyrics and custom lyric picks",
                Some(if app.storage_sizes.is_some() {
                    format_bytes(lyr_bytes)
                } else {
                    "Measuring…".into()
                }),
                None,
                false,
                true,
                Some(Message::OpenModal(ActiveModal::Confirm(
                    ConfirmKind::ClearLyricsCache,
                ))),
            ),
        ],
    );

    let mut folder_rows = vec![
        setting_row(
            Some(Icon::Folder),
            "Add local music folder",
            format!("{} local songs indexed", app.local_tracks.len()),
            Some("Browse".into()),
            None,
            false,
            true,
            Some(Message::PickLocalMusicFolder),
        ),
        setting_row(
            Some(Icon::OpenInNew),
            "Open data folder",
            app.runtime.paths.data_dir.to_string_lossy().into_owned(),
            None,
            None,
            true,
            true,
            Some(Message::OpenDataFolder),
        ),
    ];
    for folder in &app.local_folders {
        folder_rows.push(setting_row(
            Some(Icon::Delete),
            folder.clone(),
            "Click to remove from local library scan",
            Some("Remove".into()),
            None,
            false,
            true,
            Some(Message::RemoveLocalMusicFolder(folder.clone())),
        ));
    }

    column![
        downloads_group,
        cache_group,
        settings_group("Local music & folders", folder_rows),
    ]
    .spacing(18)
    .width(Length::Fill)
    .into()
}

fn view_backup_settings<'a>(app: &'a RecordLabsApp) -> Element<'a, Message> {
    let accent = app.effective_accent();
    column![
        settings_group(
            "Backup",
            vec![
                setting_toggle(
                    None,
                    "Include sign-ins",
                    "Also save your Google and Last.fm sign-ins in the backup file",
                    app.backup_include_accounts,
                    true,
                    accent,
                    Message::ToggleBackupIncludeAccounts(!app.backup_include_accounts),
                ),
                setting_row(
                    Some(Icon::DownloadDone),
                    "Export backup",
                    "Save playlists, library, history and settings to a .zip file",
                    Some("Save…".into()),
                    None,
                    true,
                    true,
                    Some(Message::ExportBackup),
                ),
            ],
        ),
        settings_group(
            "Restore",
            vec![
                setting_row(
                    Some(Icon::Folder),
                    "Restore from backup",
                    "Choose a Record Labs .zip backup file to restore",
                    Some("Choose file…".into()),
                    None,
                    true,
                    true,
                    Some(Message::PickAndRestoreBackup),
                ),
                setting_row(
                    Some(Icon::Sync),
                    "Merge KMP backup",
                    "Merge listening history & playlists from another Record Labs .zip without overwriting current data",
                    Some("Merge file…".into()),
                    None,
                    true,
                    true,
                    Some(Message::PickAndMergeKmpBackup),
                ),
            ],
        ),
        container(
            text("Downloads and caches are not part of a backup.")
                .font(FONT_REGULAR)
                .size(12)
                .color(TEXT_TERTIARY),
        )
        .padding([0, 6]),
    ]
    .spacing(18)
    .width(Length::Fill)
    .into()
}

fn view_about_settings<'a>(app: &'a RecordLabsApp) -> Element<'a, Message> {
    let accent = app.effective_accent();
    let mut update_rows = Vec::new();

    if let Some(ref problem) = app.last_install_problem {
        update_rows.push(entry(
            false,
            container(
                row![
                    icon_svg(Icon::Warning, 16.0, WARNING_AMBER),
                    text(problem)
                        .font(FONT_MEDIUM)
                        .size(12)
                        .color(WARNING_AMBER)
                        .width(Length::Fill),
                ]
                .spacing(8)
                .align_y(Alignment::Center),
            )
            .padding([12, 16])
            .into(),
        ));
    }

    match &app.update_state {
        UpdateState::Idle { last_checked_at } => {
            let sub = last_checked_at
                .as_ref()
                .map(|ts| format!("Last checked {ts}"))
                .unwrap_or_else(|| format!("Installed version {APP_VERSION}"));
            update_rows.push(setting_row(
                Some(Icon::Refresh),
                "Check for updates",
                sub,
                Some("Check now".into()),
                None,
                false,
                true,
                Some(Message::CheckUpdates),
            ));
        }
        UpdateState::Checking => {
            update_rows.push(setting_row(
                Some(Icon::Sync),
                "Checking for updates…",
                "Contacting GitHub Releases",
                None,
                None,
                false,
                false,
                None,
            ));
        }
        UpdateState::UpToDate { checked_at } => {
            let sub = checked_at
                .as_ref()
                .map(|ts| format!("checked {ts}"))
                .unwrap_or_else(|| format!("Version {APP_VERSION} is the latest"));
            update_rows.push(setting_row(
                Some(Icon::CheckCircle),
                "You're up to date",
                sub,
                Some("Check now".into()),
                None,
                false,
                true,
                Some(Message::CheckUpdates),
            ));
        }
        UpdateState::Available(rel) => {
            let notes = if rel.notes.trim().is_empty() {
                if cfg!(target_os = "android") {
                    "New Android release available.".to_string()
                } else if cfg!(target_os = "windows") {
                    "New Windows release available.".to_string()
                } else if cfg!(target_os = "macos") {
                    "New macOS release available.".to_string()
                } else {
                    "New Linux release available.".to_string()
                }
            } else {
                rel.notes.trim().to_string()
            };
            let mut action_row = Row::new().spacing(8);
            if !rel.download_url.is_empty() {
                action_row = action_row.push(
                    button(
                        text("Update now")
                            .font(FONT_SEMIBOLD)
                            .size(12)
                            .color(Color::from_rgb(0.067, 0.067, 0.078)),
                    )
                    .padding([8, 16])
                    .style(|_, s| theme::dialog_pill_btn(true, s))
                    .on_press(Message::DownloadUpdate(rel.clone())),
                );
            }
            if !rel.page_url.is_empty() {
                action_row = action_row.push(
                    button(
                        text("Open release page")
                            .font(FONT_MEDIUM)
                            .size(12)
                            .color(TEXT_PRIMARY),
                    )
                    .padding([8, 14])
                    .style(|_, s| theme::glass_pill_btn(false, None, s))
                    .on_press(Message::OpenExternalUrl(rel.page_url.clone())),
                );
            }
            update_rows.push(entry(
                false,
                container(
                    column![
                        row![
                            text(format!("Update available · {}", rel.version))
                                .font(FONT_SEMIBOLD)
                                .size(15)
                                .color(TEXT_PRIMARY)
                                .width(Length::Fill),
                            update_badge(1),
                        ]
                        .align_y(Alignment::Center),
                        text("What's new")
                            .font(FONT_MEDIUM)
                            .size(12)
                            .color(TEXT_SECONDARY),
                        text(notes).font(FONT_REGULAR).size(12).color(TEXT_PRIMARY),
                        action_row,
                    ]
                    .spacing(8),
                )
                .padding([14, 16])
                .into(),
            ));
        }
        UpdateState::Downloading { release, progress } => {
            let pct = (*progress * 100.0).round() as i32;
            update_rows.push(entry(
                false,
                container(
                    column![
                        row![
                            text(format!("Downloading {}…", release.version))
                                .font(FONT_MEDIUM)
                                .size(14)
                                .color(TEXT_PRIMARY)
                                .width(Length::Fill),
                            value_pill(format!("{pct}%"), true),
                            button(
                                text("Cancel")
                                    .font(FONT_MEDIUM)
                                    .size(12)
                                    .color(TEXT_PRIMARY),
                            )
                            .padding([6, 12])
                            .style(|_, s| theme::glass_pill_btn(false, None, s))
                            .on_press(Message::CancelUpdateDownload),
                        ]
                        .spacing(8)
                        .align_y(Alignment::Center),
                        progress_bar(0.0..=1.0, *progress).style(move |_| {
                            progress_bar::Style {
                                background: Background::Color(Color::from_rgba(
                                    1.0, 1.0, 1.0, 0.14,
                                )),
                                bar: Background::Color(accent),
                                border: Border {
                                    radius: Radius::from(999.0),
                                    ..Default::default()
                                },
                            }
                        }),
                    ]
                    .spacing(10),
                )
                .padding([14, 16])
                .into(),
            ));
        }
        UpdateState::Ready { release, .. } => {
            update_rows.push(entry(
                false,
                container(
                    row![
                        column![
                            text(format!("Update {} ready to install", release.version))
                                .font(FONT_SEMIBOLD)
                                .size(14)
                                .color(TEXT_PRIMARY),
                            text("Record Labs will close, apply the update and relaunch.")
                                .font(FONT_REGULAR)
                                .size(12)
                                .color(TEXT_SECONDARY),
                        ]
                        .spacing(2)
                        .width(Length::Fill),
                        button(
                            text("Restart to update")
                                .font(FONT_SEMIBOLD)
                                .size(13)
                                .color(Color::from_rgb(0.067, 0.067, 0.078)),
                        )
                        .padding([9, 16])
                        .style(|_, s| theme::dialog_pill_btn(true, s))
                        .on_press(Message::InstallUpdate),
                    ]
                    .spacing(12)
                    .align_y(Alignment::Center),
                )
                .padding([14, 16])
                .into(),
            ));
        }
        UpdateState::Failed { message, release } => {
            let retry_btn = if let Some(rel) = release.clone() {
                button(
                    text("Try again")
                        .font(FONT_SEMIBOLD)
                        .size(12)
                        .color(TEXT_PRIMARY),
                )
                .padding([7, 14])
                .style(|_, s| theme::glass_pill_btn(false, None, s))
                .on_press(Message::DownloadUpdate(rel))
            } else {
                button(
                    text("Try again")
                        .font(FONT_SEMIBOLD)
                        .size(12)
                        .color(TEXT_PRIMARY),
                )
                .padding([7, 14])
                .style(|_, s| theme::glass_pill_btn(false, None, s))
                .on_press(Message::CheckUpdates)
            };
            update_rows.push(entry(
                false,
                container(
                    row![
                        column![
                            text("Update check or download failed")
                                .font(FONT_SEMIBOLD)
                                .size(14)
                                .color(LIKE_RED),
                            text(message)
                                .font(FONT_REGULAR)
                                .size(12)
                                .color(TEXT_SECONDARY),
                        ]
                        .spacing(2)
                        .width(Length::Fill),
                        retry_btn,
                    ]
                    .spacing(12)
                    .align_y(Alignment::Center),
                )
                .padding([14, 16])
                .into(),
            ));
        }
    }

    let os_label = about_platform_label();
    let arch_subtitle = about_architecture_subtitle();

    let info_group = settings_group(
        "About Record Labs",
        vec![
            setting_row(
                Some(Icon::Info),
                "Version",
                os_label,
                Some(APP_VERSION.into()),
                None,
                false,
                true,
                None,
            ),
            setting_row(
                None,
                "Made by",
                arch_subtitle,
                Some("Byonkiee".into()),
                None,
                false,
                true,
                None,
            ),
            setting_row(
                None,
                "Open source licenses",
                "Third-party Rust libraries and licenses",
                None,
                None,
                true,
                true,
                Some(Message::OpenModal(ActiveModal::OpenSourceLicenses)),
            ),
        ],
    );

    column![settings_group("Updates", update_rows), info_group]
        .spacing(18)
        .width(Length::Fill)
        .into()
}

pub(crate) fn about_platform_label() -> &'static str {
    if cfg!(target_os = "windows") {
        "Record Labs for Windows"
    } else if cfg!(target_os = "macos") {
        "Record Labs for macOS"
    } else if cfg!(target_os = "android") {
        "Record Labs for Android"
    } else if cfg!(target_os = "ios") {
        "Record Labs for iOS"
    } else {
        "Record Labs for Linux"
    }
}

pub(crate) fn about_architecture_subtitle() -> &'static str {
    if cfg!(target_os = "android") {
        "Pure Rust Android architecture & Liquid Glass UI"
    } else if cfg!(target_os = "ios") {
        "Pure Rust iOS architecture & Liquid Glass UI"
    } else {
        "Pure Rust desktop architecture & Liquid Glass UI"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn about_branding_matches_target_os() {
        let label = about_platform_label();
        let arch = about_architecture_subtitle();
        if cfg!(target_os = "windows") {
            assert_eq!(label, "Record Labs for Windows");
            assert_eq!(arch, "Pure Rust desktop architecture & Liquid Glass UI");
        } else if cfg!(target_os = "macos") {
            assert_eq!(label, "Record Labs for macOS");
            assert_eq!(arch, "Pure Rust desktop architecture & Liquid Glass UI");
        } else if cfg!(target_os = "android") {
            assert_eq!(label, "Record Labs for Android");
            assert_eq!(arch, "Pure Rust Android architecture & Liquid Glass UI");
        } else if cfg!(target_os = "ios") {
            assert_eq!(label, "Record Labs for iOS");
            assert_eq!(arch, "Pure Rust iOS architecture & Liquid Glass UI");
        } else {
            assert_eq!(label, "Record Labs for Linux");
            assert_eq!(arch, "Pure Rust desktop architecture & Liquid Glass UI");
        }
    }
}
