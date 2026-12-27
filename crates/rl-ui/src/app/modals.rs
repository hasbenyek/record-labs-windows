//! All 14 KMP modal sheets and context menus (`GlassDialog`, `IosMenuDialog`, `SongRecognitionUi`,
//! `PlaylistUi`, `SettingsPages` login dialogs) in Liquid Glass style.

use iced::border::Radius;
use iced::mouse;
use iced::widget::{
    Column, Row, Space, button,
    canvas::{self, Canvas},
    column, container, mouse_area, progress_bar, row, scrollable, slider, stack, text, text_input,
};
use iced::{Alignment, Background, Border, Color, Element, Length, Point, Rectangle, Size};
use rl_core::models::Track;

use super::chrome::artwork_box;
use super::runtime::MigrationMatchItem;
use super::state::{
    ActiveModal, ConfirmKind, LYRICS_TRANSLATION_LANGUAGES, LYRICS_TRANSLATION_PROVIDERS, Message,
    OPEN_SOURCE_LICENSES, RecordLabsApp, content_region_options, lyrics_translation_provider_name,
    now_ms,
};
use super::views_browse::horizontal_drag_scrollable;
use super::views_recap::{
    CARD_THEME_NAMES, RECAP_STORY_SLIDE_COUNT, RecapCardFormat, RecapExportTarget,
    STORY_SLIDE_NAMES, card_theme_dot, view_recap_export_preview_card,
};
use crate::icons::{FONT_BOLD, FONT_MEDIUM, FONT_REGULAR, FONT_SEMIBOLD, Icon, icon_svg};
use crate::shaders::{LiquidGlassMode, liquid_glass};
use crate::theme::{
    self, BLUE_ACCENT, LIKE_RED, SUCCESS_GREEN, TEXT_PRIMARY, TEXT_SECONDARY, TEXT_TERTIARY,
    format_duration,
};

pub(crate) fn anchored_menu_origin_with_insets(
    anchor: Point,
    win: Size,
    menu_w: f32,
    est_h: f32,
    at_pointer: bool,
    safe_top: f32,
    safe_bottom: f32,
) -> (f32, f32, f32, f32) {
    let min_top = safe_top.max(0.0) + 10.0;
    let bot_margin = safe_bottom.max(0.0) + 10.0;
    let win_w = win.width.max(menu_w + 20.0);
    let win_h = win.height.max(200.0);
    let max_y = (win_h - bot_margin - est_h).max(min_top);
    if at_pointer {
        let (x, origin_x) = if anchor.x + menu_w <= win_w - 10.0 {
            (anchor.x.max(10.0), 0.0)
        } else {
            (
                (anchor.x - menu_w).clamp(10.0, (win_w - menu_w - 10.0).max(10.0)),
                1.0,
            )
        };
        let below_y = anchor.y + 2.0;
        if below_y + est_h <= win_h - bot_margin {
            (x, below_y.max(min_top), origin_x, 0.0)
        } else {
            (x, (anchor.y - est_h).clamp(min_top, max_y), origin_x, 1.0)
        }
    } else {
        let x = (anchor.x + 22.0 - menu_w).clamp(10.0, (win_w - menu_w - 10.0).max(10.0));
        let below_y = anchor.y + 18.0;
        if below_y + est_h <= win_h - bot_margin {
            (x, below_y.max(min_top), 1.0, 0.0)
        } else {
            (x, (anchor.y - 18.0 - est_h).clamp(min_top, max_y), 1.0, 1.0)
        }
    }
}

pub(crate) fn anchored_menu_origin(
    anchor: Point,
    win: Size,
    menu_w: f32,
    est_h: f32,
    at_pointer: bool,
) -> (f32, f32, f32, f32) {
    anchored_menu_origin_with_insets(anchor, win, menu_w, est_h, at_pointer, 0.0, 0.0)
}

pub fn view_active_modal<'a>(
    app: &'a RecordLabsApp,
    modal: &'a ActiveModal,
) -> Element<'a, Message> {
    let is_context_menu = matches!(
        modal,
        ActiveModal::TrackMenu(_)
            | ActiveModal::PlayerMenu
            | ActiveModal::LyricsPageMenu
            | ActiveModal::TranslateProviderMenu
            | ActiveModal::LyricsProviderMenu
            | ActiveModal::PlaylistMenu(_)
            | ActiveModal::CollectionPageMenu { .. }
    );
    let base_dialog_width: f32 = match modal {
        ActiveModal::RecapExportPicker { .. } => 760.0,
        ActiveModal::PlaylistMigration { .. }
        | ActiveModal::LyricsSearch { .. }
        | ActiveModal::LyricsEdit { .. } => 560.0,
        ActiveModal::SongRecognition => 480.0,
        ActiveModal::TrackMenu(_) | ActiveModal::PlaylistMenu(_) => 228.0,
        ActiveModal::TranslateProviderMenu | ActiveModal::LyricsProviderMenu => 236.0,
        ActiveModal::CollectionPageMenu { .. } => 240.0,
        ActiveModal::PlayerMenu | ActiveModal::LyricsPageMenu => 248.0,
        _ => 460.0,
    };
    let (safe_top, safe_right, safe_bottom, safe_left) = app.safe_insets();
    let dialog_width = if is_context_menu {
        base_dialog_width
    } else {
        base_dialog_width.min((app.window_size.width - safe_left - safe_right - 32.0).max(260.0))
    };

    let inner: Element<'a, Message> = match modal {
        ActiveModal::ConnectDevices => view_connect_dialog(app),
        ActiveModal::SongRecognition => view_recognition_dialog(app),
        ActiveModal::TrackMenu(track) => view_track_menu(app, track),
        ActiveModal::PlayerMenu => view_player_menu(app),
        ActiveModal::LyricsPageMenu => view_lyrics_page_menu(app),
        ActiveModal::TranslateProviderMenu => view_translate_provider_menu(app),
        ActiveModal::LyricsProviderMenu => view_lyrics_provider_menu(app),
        ActiveModal::PlaylistPicker(track) => view_playlist_picker(app, track),
        ActiveModal::PlaylistEditor {
            original_name,
            name,
            description,
            privacy,
            error,
        } => view_playlist_editor(
            original_name.as_deref(),
            name,
            description,
            privacy,
            error.as_deref(),
        ),
        ActiveModal::DeletePlaylistConfirm(pl_name) => view_delete_playlist_confirm(pl_name),
        ActiveModal::PlaylistMenu(pl_name) => view_playlist_menu(app, pl_name),
        ActiveModal::CollectionPageMenu {
            browse_id,
            title,
            subtitle,
            kind,
            artwork_url,
            tracks,
        } => view_collection_page_menu(
            app,
            browse_id,
            title,
            subtitle,
            kind,
            artwork_url.as_deref(),
            tracks.as_ref(),
        ),
        ActiveModal::PlaylistMigration {
            tab,
            input,
            resolving,
            progress_done,
            progress_total,
            progress_status,
            service,
            parsed_name,
            matches,
            status,
        } => view_playlist_migration(
            app,
            *tab,
            input,
            *resolving,
            *progress_done,
            *progress_total,
            progress_status,
            service,
            parsed_name,
            matches,
            status.as_deref(),
        ),
        ActiveModal::TrackDetails(track) => view_track_details(app, track),
        ActiveModal::TempoPitch => view_tempo_pitch_dialog(app),
        ActiveModal::SleepTimer => view_sleep_timer_dialog(app),
        ActiveModal::LyricsOffset => view_lyrics_offset_dialog(app),
        ActiveModal::LyricsSearch {
            title,
            artist,
            show_results,
            loading,
            candidates,
            expanded_idx,
        } => view_lyrics_search_dialog(
            title,
            artist,
            *show_results,
            *loading,
            candidates,
            *expanded_idx,
        ),
        ActiveModal::LyricsEdit { draft } => view_lyrics_edit_dialog(draft),
        ActiveModal::LyricsLanguage => view_lyrics_language_dialog(app),
        ActiveModal::LyricsTranslationProvider => view_lyrics_translation_provider_dialog(app),
        ActiveModal::RegionPicker => view_region_picker_dialog(app),
        ActiveModal::Confirm(kind) => view_confirm_dialog(*kind),
        ActiveModal::OpenSourceLicenses => view_open_source_licenses_dialog(),
        ActiveModal::LastFmLogin {
            api_key,
            api_secret,
            username,
            password,
            submitting,
            error,
        } => view_lastfm_login_dialog(
            api_key,
            api_secret,
            username,
            password,
            *submitting,
            error.as_deref(),
        ),
        ActiveModal::DiscordTemplateEditor { is_details, draft } => {
            view_discord_template_editor_dialog(*is_details, draft)
        }
        ActiveModal::ListenBlockedUsers => view_listen_blocked_users_dialog(app),
        ActiveModal::RecapExportPicker {
            target,
            format,
            theme_idx,
        } => view_recap_export_picker_dialog(app, *target, *format, *theme_idx),
    };

    if is_context_menu {
        let est_h: f32 = match modal {
            ActiveModal::TrackMenu(_) => 460.0,
            ActiveModal::PlayerMenu => {
                if app.sleep_timer_menu_expanded {
                    520.0
                } else {
                    440.0
                }
            }
            ActiveModal::LyricsPageMenu => 500.0,
            ActiveModal::LyricsProviderMenu => 380.0,
            ActiveModal::TranslateProviderMenu => {
                if app.lyrics_translate_enabled {
                    164.0
                } else {
                    116.0
                }
            }
            ActiveModal::PlaylistMenu(_) => 380.0,
            ActiveModal::CollectionPageMenu { .. } => 260.0,
            _ => 320.0,
        };
        let max_h = (app.window_size.height - safe_top - safe_bottom - 24.0).clamp(200.0, 560.0);
        let (left_x, top_y, origin_x, origin_y) = anchored_menu_origin_with_insets(
            app.menu_anchor,
            app.window_size,
            dialog_width,
            est_h.min(max_h),
            app.menu_at_pointer,
            safe_top,
            safe_bottom,
        );

        let anim_p = app.menu_anim_pos.clamp(0.0, 1.08);
        let (menu_sx, menu_sy) = if app.menu_at_pointer {
            (
                (0.90 + 0.10 * anim_p).clamp(0.85, 1.03),
                (0.85 + 0.15 * anim_p).clamp(0.80, 1.03),
            )
        } else {
            (
                (0.70 + 0.30 * anim_p).clamp(0.55, 1.05),
                (0.40 + 0.60 * anim_p).clamp(0.30, 1.05),
            )
        };
        let menu_alpha = (anim_p / 0.45).clamp(0.0, 1.0);

        let panel_max_h = (app.window_size.height - top_y - safe_bottom - 10.0).clamp(160.0, max_h);
        let menu_panel = container(super::views_browse::vertical_drag_scrollable_ex(
            scrollable(inner)
                .height(Length::Shrink)
                .direction(theme::page_scrollbar_direction())
                .style(theme::page_scrollbar_style),
            None,
            0.0,
        ))
        .width(Length::Fixed(dialog_width))
        .max_height(panel_max_h)
        .padding([6, 6])
        .style(move |_| container::Style {
            background: Some(Background::Gradient(
                iced::gradient::Linear::new(iced::Radians(std::f32::consts::PI))
                    .add_stop(0.0, Color::from_rgba(1.0, 1.0, 1.0, 0.05 * menu_alpha))
                    .add_stop(0.35, Color::TRANSPARENT)
                    .into(),
            )),
            border: Border {
                color: Color::from_rgba(1.0, 1.0, 1.0, 0.16 * menu_alpha),
                width: 0.8,
                radius: Radius::from(12.0),
            },
            ..Default::default()
        });

        let glass_menu = liquid_glass(menu_panel, LiquidGlassMode::Frosted, 12.0)
            .capture_layer(2)
            .interactive(false)
            .panel_unfold(menu_sx, menu_sy, origin_x, origin_y, menu_alpha)
            .border_alpha(0.18 * menu_alpha)
            .fallback_tint(Color::from_rgb(0.14, 0.14, 0.16), 0.84 * menu_alpha);

        let menu_box = mouse_area(glass_menu)
            .interaction(mouse::Interaction::Idle)
            .on_press(Message::Tick);
        let outside = mouse_area(
            container(Space::new().width(Length::Fill).height(Length::Fill))
                .width(Length::Fill)
                .height(Length::Fill),
        )
        .interaction(mouse::Interaction::Idle)
        .on_press(Message::CloseModal);

        return stack![
            outside,
            container(menu_box)
                .width(Length::Fill)
                .height(Length::Fill)
                .align_x(Alignment::Start)
                .align_y(Alignment::Start)
                .padding(theme::pad4(top_y, 0.0, 0.0, left_x)),
        ]
        .into();
    }

    let pill = container(Space::new().width(44).height(4)).style(|_| container::Style {
        background: Some(Background::Color(Color::from_rgba(1.0, 1.0, 1.0, 0.28))),
        border: Border {
            radius: Radius::from(999.0),
            ..Default::default()
        },
        ..Default::default()
    });

    let card = mouse_area(
        container(
            column![pill, inner]
                .spacing(14)
                .align_x(Alignment::Center)
                .padding([14, 20]),
        )
        .width(Length::Fixed(dialog_width))
        .max_height(640.0)
        .style(theme::glass_dialog_style),
    )
    .interaction(mouse::Interaction::Idle)
    .on_press(Message::Tick); // Stops backdrop click propagation cleanly

    let scrim = mouse_area(
        container(Space::new().width(Length::Fill).height(Length::Fill))
            .width(Length::Fill)
            .height(Length::Fill)
            .style(theme::modal_scrim_style),
    )
    .interaction(mouse::Interaction::Idle)
    .on_press(Message::CloseModal);

    let anim_pad = (1.0 - super::lyrics_canvas::ease_out_cubic(app.modal_anim)) * 22.0;

    stack![
        scrim,
        container(card)
            .width(Length::Fill)
            .height(Length::Fill)
            .align_x(Alignment::Center)
            .align_y(Alignment::Center)
            .padding(theme::pad4(
                24.0 + anim_pad + safe_top,
                24.0 + safe_right,
                24.0 + safe_bottom,
                24.0 + safe_left,
            ))
    ]
    .into()
}

fn dialog_header<'a>(icon: Icon, title: &'a str) -> Element<'a, Message> {
    row![
        icon_svg(icon, 20.0, TEXT_PRIMARY),
        text(title)
            .font(FONT_BOLD)
            .size(18)
            .color(TEXT_PRIMARY)
            .width(Length::Fill),
        button(icon_svg(Icon::Close, 18.0, TEXT_SECONDARY))
            .padding(6)
            .style(|_, s| theme::icon_btn_style(s))
            .on_press(Message::CloseModal),
    ]
    .spacing(10)
    .align_y(Alignment::Center)
    .into()
}

fn menu_action_row<'a>(
    icon: Icon,
    label: String,
    tint: Color,
    msg: Message,
) -> Element<'a, Message> {
    button(
        row![
            icon_svg(icon, 18.0, tint),
            text(label)
                .font(FONT_MEDIUM)
                .size(14)
                .color(TEXT_PRIMARY)
                .width(Length::Fill),
        ]
        .spacing(12)
        .align_y(Alignment::Center),
    )
    .padding([10, 12])
    .width(Length::Fill)
    .style(|_, s| theme::row_btn_style(false, s))
    .on_press(msg)
    .into()
}

// ---------------------------------------------------------------------------
// 1. Connect Devices (`ConnectDevicesPage` Main.kt:4446-4640)
// ---------------------------------------------------------------------------

fn format_connect_platform_label(platform: &str) -> String {
    if platform.eq_ignore_ascii_case("ios") {
        return "iPhone".into();
    }
    if platform.eq_ignore_ascii_case("android") {
        return "Android".into();
    }
    if platform.eq_ignore_ascii_case("windows") {
        return "Windows".into();
    }
    if platform.eq_ignore_ascii_case("linux") {
        return "Linux".into();
    }
    if platform.eq_ignore_ascii_case("mac") || platform.eq_ignore_ascii_case("macos") {
        return "macOS".into();
    }
    let trimmed = platform.trim();
    if trimmed.is_empty() {
        return "Desktop".into();
    }
    let mut chars = trimmed.chars();
    match chars.next() {
        Some(first) => format!("{}{}", first.to_uppercase(), chars.as_str().to_lowercase()),
        None => "Desktop".into(),
    }
}

fn connect_device_row<'a>(
    name: String,
    subtitle: String,
    selected: bool,
    is_phone: bool,
    accent: Color,
    msg: Message,
) -> Element<'a, Message> {
    let icon = if is_phone { Icon::Phone } else { Icon::Connect };
    let icon_tint = if selected { accent } else { Color::WHITE };
    button(
        row![
            container(icon_svg(icon, 22.0, icon_tint))
                .width(Length::Fixed(44.0))
                .height(Length::Fixed(44.0))
                .align_x(Alignment::Center)
                .align_y(Alignment::Center)
                .style(|_| container::Style {
                    background: Some(Background::Color(Color::from_rgba(0.0, 0.0, 0.0, 0.32))),
                    border: Border {
                        radius: Radius::from(22.0),
                        ..Default::default()
                    },
                    ..Default::default()
                }),
            column![
                text(name).font(FONT_SEMIBOLD).size(15).color(TEXT_PRIMARY),
                text(subtitle)
                    .font(FONT_REGULAR)
                    .size(12)
                    .color(if selected { accent } else { TEXT_SECONDARY }),
            ]
            .spacing(2)
            .width(Length::Fill),
        ]
        .spacing(14)
        .align_y(Alignment::Center),
    )
    .padding([12, 14])
    .width(Length::Fill)
    .style(move |_, s| {
        let hovered = matches!(
            s,
            iced::widget::button::Status::Hovered | iced::widget::button::Status::Pressed
        );
        let bg = if selected {
            Color { a: 0.18, ..accent }
        } else if hovered {
            Color::from_rgba(1.0, 1.0, 1.0, 0.10)
        } else {
            Color::from_rgba(1.0, 1.0, 1.0, 0.06)
        };
        let border_color = if selected {
            Color { a: 0.72, ..accent }
        } else {
            Color::from_rgba(1.0, 1.0, 1.0, 0.10)
        };
        iced::widget::button::Style {
            background: Some(Background::Color(bg)),
            text_color: TEXT_PRIMARY,
            border: Border {
                color: border_color,
                width: 1.0,
                radius: Radius::from(16.0),
            },
            ..Default::default()
        }
    })
    .on_press(msg)
    .into()
}

fn cast_device_row<'a>(
    icon: Icon,
    name: String,
    subtitle: String,
    selected: bool,
    accent: Color,
    trailing: Option<Element<'a, Message>>,
    msg: Message,
) -> Element<'a, Message> {
    let icon_tint = if selected { accent } else { Color::WHITE };
    let mut inner = row![
        container(icon_svg(icon, 21.0, icon_tint))
            .width(Length::Fixed(44.0))
            .height(Length::Fixed(44.0))
            .align_x(Alignment::Center)
            .align_y(Alignment::Center)
            .style(|_| container::Style {
                background: Some(Background::Color(Color::from_rgba(0.0, 0.0, 0.0, 0.32))),
                border: Border {
                    radius: Radius::from(22.0),
                    ..Default::default()
                },
                ..Default::default()
            }),
        column![
            text(name).font(FONT_SEMIBOLD).size(15).color(TEXT_PRIMARY),
            text(subtitle)
                .font(FONT_REGULAR)
                .size(12)
                .color(if selected { accent } else { TEXT_SECONDARY }),
        ]
        .spacing(2)
        .width(Length::Fill),
    ]
    .spacing(14)
    .align_y(Alignment::Center);
    if let Some(t) = trailing {
        inner = inner.push(t);
    }

    button(inner)
        .padding([12, 14])
        .width(Length::Fill)
        .style(move |_, s| {
            let hovered = matches!(
                s,
                iced::widget::button::Status::Hovered | iced::widget::button::Status::Pressed
            );
            let bg = if selected {
                Color { a: 0.18, ..accent }
            } else if hovered {
                Color::from_rgba(1.0, 1.0, 1.0, 0.10)
            } else {
                Color::from_rgba(1.0, 1.0, 1.0, 0.06)
            };
            let border_color = if selected {
                Color { a: 0.72, ..accent }
            } else {
                Color::from_rgba(1.0, 1.0, 1.0, 0.10)
            };
            iced::widget::button::Style {
                background: Some(Background::Color(bg)),
                text_color: TEXT_PRIMARY,
                border: Border {
                    color: border_color,
                    width: 1.0,
                    radius: Radius::from(16.0),
                },
                ..Default::default()
            }
        })
        .on_press(msg)
        .into()
}

fn view_connect_dialog(app: &RecordLabsApp) -> Element<'_, Message> {
    let accent = app.effective_accent();
    let local_id = app.runtime.lan_connect.local_device_id().to_string();
    let local_os_label = format_connect_platform_label(rl_platform::env::connect_os_name());
    let local_is_phone = cfg!(any(target_os = "android", target_os = "ios"));
    let active_cast = app.cast_active_session.as_ref();
    let has_airplay = app.cast_airplay_route.is_some();
    let any_remote = app.connect_remote_owner_id.is_some() || active_cast.is_some() || has_airplay;
    let active_is_phone = app
        .connect_remote_owner_id
        .as_deref()
        .and_then(|id| app.connect_devices.iter().find(|d| d.id == id))
        .map_or(local_is_phone, |d| {
            d.platform.eq_ignore_ascii_case("ios") || d.platform.eq_ignore_ascii_case("android")
        });
    let header_icon = if active_cast.is_some() {
        Icon::Cast
    } else if has_airplay {
        Icon::AirPlay
    } else if active_is_phone {
        Icon::Phone
    } else {
        Icon::Connect
    };

    let mut list = Column::new()
        .spacing(10)
        .width(Length::Fill)
        .push(
            text("RECORD LABS CONNECT")
                .font(FONT_SEMIBOLD)
                .size(11)
                .color(TEXT_TERTIARY),
        )
        .push(connect_standalone_row(app.connect_standalone_mode, accent))
        .push(connect_device_row(
            rl_platform::env::device_name(),
            if app.connect_standalone_mode {
                format!("{local_os_label} • This device • Standalone")
            } else {
                format!("{local_os_label} • This device")
            },
            !any_remote || app.connect_standalone_mode,
            local_is_phone,
            accent,
            Message::TransferConnectTo(local_id),
        ));

    if app.connect_devices.is_empty() {
        let st = &app.connect_status;
        let relay_str = if st.relay.is_empty() {
            "off"
        } else {
            st.relay.as_str()
        };
        let other_acc = if st.rejected_account_packets > 0 {
            format!(" • Other account {}", st.rejected_account_packets)
        } else {
            String::new()
        };
        let diag = format!(
            "{} • IDs {} • IPv4 {} • RX {} • TX {}{} • Internet {}",
            if st.listener_ready {
                "Discovery listening"
            } else {
                "Discovery not listening"
            },
            st.account_identity_count,
            st.ipv4_interface_count,
            st.received_packets,
            st.sent_packets,
            other_acc,
            relay_str,
        );
        let mut empty_col = Column::new()
            .spacing(8)
            .push(
                text("No other device found yet. Open Record Labs on a phone or computer signed in to the same Google account (on the same Wi-Fi, or anywhere online), or enable Bluetooth on both devices.")
                    .font(FONT_REGULAR)
                    .size(13)
                    .color(TEXT_SECONDARY),
            )
            .push(text(diag).font(FONT_REGULAR).size(12).color(TEXT_TERTIARY));
        if let Some(ref err) = st.last_error {
            empty_col = empty_col.push(
                text(err)
                    .font(FONT_REGULAR)
                    .size(12)
                    .color(Color::from_rgb(1.0, 0.42, 0.42)),
            );
        }
        if st.rejected_account_packets > 0 {
            empty_col = empty_col.push(
                text("Network packets arrived, but their Google account identity did not match.")
                    .font(FONT_REGULAR)
                    .size(12)
                    .color(Color::from_rgb(1.0, 0.42, 0.42)),
            );
        }
        list = list.push(
            container(empty_col)
                .padding(14)
                .width(Length::Fill)
                .style(theme::card_style),
        );
    } else {
        for dev in &app.connect_devices {
            let is_phone = dev.platform.eq_ignore_ascii_case("ios")
                || dev.platform.eq_ignore_ascii_case("android");
            let platform = format_connect_platform_label(&dev.platform);
            let transport = if dev.over_internet {
                "Over the internet"
            } else {
                "Nearby"
            };
            let selected = !app.connect_standalone_mode
                && active_cast.is_none()
                && app.connect_remote_owner_id.as_deref() == Some(dev.id.as_str());
            let sub = if dev.standalone {
                format!("{platform} • {transport} • Standalone")
            } else {
                format!("{platform} • {transport}")
            };
            list = list.push(connect_device_row(
                dev.name.clone(),
                sub,
                selected,
                is_phone,
                accent,
                Message::TransferConnectTo(dev.id.clone()),
            ));
        }
    }

    // Cast to Device section (strictly BELOW Record Labs Connect)
    let cast_proto_label = if rl_platform::supports_native_airplay() {
        "AirPlay • Google Cast • DLNA"
    } else {
        "Google Cast • DLNA"
    };
    list = list
        .push(Space::new().height(6))
        .push(
            container(Space::new().width(Length::Fill).height(1)).style(|_| container::Style {
                background: Some(Background::Color(Color::from_rgba(1.0, 1.0, 1.0, 0.10))),
                ..Default::default()
            }),
        )
        .push(Space::new().height(4))
        .push(
            row![
                text("CAST TO DEVICE")
                    .font(FONT_SEMIBOLD)
                    .size(11)
                    .color(TEXT_TERTIARY)
                    .width(Length::Fill),
                text(cast_proto_label)
                    .font(FONT_REGULAR)
                    .size(11)
                    .color(TEXT_TERTIARY),
            ]
            .align_y(Alignment::Center),
        );

    if rl_platform::supports_native_airplay() {
        let airplay_active = app.cast_airplay_route.as_deref();
        let airplay_sub = if let Some(route) = airplay_active {
            format!("Connected to {route}")
        } else {
            "Apple TV, HomePod & AirPlay speakers".to_string()
        };
        list = list.push(cast_device_row(
            Icon::AirPlay,
            "AirPlay".to_string(),
            airplay_sub,
            airplay_active.is_some(),
            accent,
            None,
            Message::OpenAirPlayPicker,
        ));
    }

    if app.cast_devices.is_empty() {
        let empty_msg = if app.cast_discovering {
            "Scanning Wi-Fi for Cast & DLNA devices…"
        } else {
            "No Google Cast or DLNA devices found on this Wi-Fi."
        };
        list = list.push(
            container(
                row![
                    icon_svg(Icon::Cast, 18.0, TEXT_TERTIARY),
                    text(empty_msg)
                        .font(FONT_REGULAR)
                        .size(13)
                        .color(TEXT_SECONDARY),
                ]
                .spacing(10)
                .align_y(Alignment::Center),
            )
            .padding(14)
            .width(Length::Fill)
            .style(theme::card_style),
        );
    } else {
        for dev in &app.cast_devices {
            let selected = active_cast.is_some_and(|s| s.device_id == dev.id);
            let proto = match dev.protocol {
                rl_connect::cast::CastProtocol::GoogleCast => "Google Cast",
                rl_connect::cast::CastProtocol::Dlna => "DLNA",
            };
            let sub = if selected {
                format!("{proto} • Connected")
            } else {
                format!("{proto} • {}", dev.model)
            };
            let trailing = selected.then(|| {
                container(text("Disconnect").font(FONT_MEDIUM).size(12).color(accent))
                    .padding([5, 10])
                    .style(move |_| container::Style {
                        background: Some(Background::Color(Color { a: 0.16, ..accent })),
                        border: Border {
                            color: Color { a: 0.55, ..accent },
                            width: 1.0,
                            radius: Radius::from(999.0),
                        },
                        ..Default::default()
                    })
                    .into()
            });
            let msg = if selected {
                Message::DisconnectCast
            } else {
                Message::SelectCastDevice(dev.id.clone())
            };
            list = list.push(cast_device_row(
                Icon::Cast,
                dev.name.clone(),
                sub,
                selected,
                accent,
                trailing,
                msg,
            ));
        }
    }

    let (_, _, safe_bottom, _) = app.safe_insets();
    let max_scroll_h = (app.window_size.height - safe_bottom - 220.0).clamp(220.0, 520.0);

    Column::new()
        .spacing(10)
        .width(Length::Fill)
        .push(
            row![
                column![
                    text("Devices Connect")
                        .font(FONT_BOLD)
                        .size(22)
                        .color(TEXT_PRIMARY),
                    text("Choose where Record Labs plays audio")
                        .font(FONT_REGULAR)
                        .size(13)
                        .color(TEXT_SECONDARY),
                ]
                .spacing(2)
                .width(Length::Fill),
                icon_svg(header_icon, 26.0, accent),
            ]
            .align_y(Alignment::Center),
        )
        .push(Space::new().height(2))
        .push(
            container(super::views_browse::vertical_drag_scrollable_ex(
                scrollable(list.padding(iced::Padding {
                    top: 0.0,
                    right: 4.0,
                    bottom: 0.0,
                    left: 0.0,
                }))
                .height(Length::Shrink)
                .direction(theme::page_scrollbar_direction())
                .style(theme::page_scrollbar_style),
                None,
                14.0,
            ))
            .width(Length::Fill)
            .max_height(max_scroll_h),
        )
        .push(
            row![
                Space::new().width(Length::Fill).height(1),
                button(
                    row![
                        icon_svg(Icon::Refresh, 15.0, TEXT_PRIMARY),
                        text("Refresh").font(FONT_MEDIUM).size(13),
                    ]
                    .spacing(6)
                    .align_y(Alignment::Center),
                )
                .padding([8, 16])
                .style(|_, s| theme::chip_btn_style(false, s))
                .on_press(Message::RefreshConnect),
            ]
            .align_y(Alignment::Center),
        )
        .into()
}

fn connect_standalone_row(enabled: bool, accent: Color) -> Element<'static, Message> {
    let track_color = if enabled {
        accent
    } else {
        Color::from_rgba(1.0, 1.0, 1.0, 0.18)
    };
    let thumb_color = if enabled && theme::is_light_color(accent) {
        Color::from_rgb(0.149, 0.157, 0.180)
    } else if enabled {
        Color::WHITE
    } else {
        Color::from_rgb(0.812, 0.816, 0.831)
    };
    let thumb = container(Space::new().width(18).height(18)).style(move |_| container::Style {
        background: Some(Background::Color(thumb_color)),
        border: Border {
            radius: Radius::from(999.0),
            ..Default::default()
        },
        ..Default::default()
    });
    let track_inner = if enabled {
        row![Space::new().width(Length::Fill).height(1), thumb]
    } else {
        row![thumb, Space::new().width(Length::Fill).height(1)]
    }
    .align_y(Alignment::Center);
    let switch_pill = container(track_inner)
        .width(Length::Fixed(44.0))
        .height(Length::Fixed(24.0))
        .padding(3)
        .align_y(Alignment::Center)
        .style(move |_| container::Style {
            background: Some(Background::Color(track_color)),
            border: Border {
                color: Color::from_rgba(1.0, 1.0, 1.0, 0.12),
                width: 1.0,
                radius: Radius::from(999.0),
            },
            ..Default::default()
        });

    button(
        row![
            container(icon_svg(
                Icon::MusicNote,
                19.0,
                if enabled { accent } else { TEXT_PRIMARY },
            ))
            .width(Length::Fixed(38.0))
            .height(Length::Fixed(38.0))
            .align_x(Alignment::Center)
            .align_y(Alignment::Center)
            .style(|_| container::Style {
                background: Some(Background::Color(Color::from_rgba(1.0, 1.0, 1.0, 0.06))),
                border: Border {
                    radius: Radius::from(12.0),
                    ..Default::default()
                },
                ..Default::default()
            }),
            column![
                text("Standalone streaming")
                    .font(FONT_SEMIBOLD)
                    .size(14)
                    .color(TEXT_PRIMARY),
                text(if enabled {
                    "Playing independently without pausing or syncing other devices"
                } else {
                    "Play on this device independently even while another device is active"
                })
                .font(FONT_REGULAR)
                .size(12)
                .color(if enabled { accent } else { TEXT_SECONDARY }),
            ]
            .spacing(2)
            .width(Length::Fill),
            switch_pill,
        ]
        .spacing(12)
        .align_y(Alignment::Center),
    )
    .padding([11, 14])
    .width(Length::Fill)
    .style(move |_, s| {
        let hovered = matches!(
            s,
            iced::widget::button::Status::Hovered | iced::widget::button::Status::Pressed
        );
        let bg = if enabled {
            Color { a: 0.12, ..accent }
        } else if hovered {
            Color::from_rgba(1.0, 1.0, 1.0, 0.09)
        } else {
            Color::from_rgba(1.0, 1.0, 1.0, 0.045)
        };
        iced::widget::button::Style {
            background: Some(Background::Color(bg)),
            text_color: TEXT_PRIMARY,
            border: Border {
                color: if enabled {
                    Color { a: 0.45, ..accent }
                } else {
                    Color::from_rgba(1.0, 1.0, 1.0, 0.10)
                },
                width: 1.0,
                radius: Radius::from(16.0),
            },
            ..Default::default()
        }
    })
    .on_press(Message::ToggleConnectStandaloneMode(!enabled))
    .into()
}

// ---------------------------------------------------------------------------
// 2. Song Recognition (`SongRecognitionDialog` SongRecognitionUi.kt)
// ---------------------------------------------------------------------------

struct RecognitionSpectrumProgram {
    spectrum: [f32; rl_media::microphone::MIC_SPECTRUM_BARS],
    level: f32,
    accent: Color,
}

impl canvas::Program<Message> for RecognitionSpectrumProgram {
    type State = ();

    fn draw(
        &self,
        _state: &Self::State,
        renderer: &iced::Renderer,
        _theme: &iced::Theme,
        bounds: Rectangle,
        _cursor: mouse::Cursor,
    ) -> Vec<canvas::Geometry> {
        let mut frame = canvas::Frame::new(renderer, bounds.size());
        let count = rl_media::microphone::MIC_SPECTRUM_BARS;
        let inner_w = (bounds.width - 16.0).max(80.0);
        let bar_w = ((inner_w / (count as f32)) * 0.56).clamp(3.0, 8.0);
        let gap = (inner_w - (count as f32) * bar_w) / ((count.saturating_sub(1).max(1)) as f32);
        let total_w = (count as f32) * bar_w + (count.saturating_sub(1) as f32) * gap;
        let start_x = ((bounds.width - total_w) * 0.5).max(0.0);
        let cy = bounds.height * 0.5;
        let min_h = 4.0_f32;
        let max_h = (bounds.height - 8.0).max(12.0);
        let center_idx = (count as f32 - 1.0) * 0.5;

        for (i, &band) in self.spectrum.iter().enumerate() {
            let center_bias = (1.0 - ((i as f32 - center_idx).abs() / (center_idx + 2.5))).max(0.2);
            let energy = band.max(self.level * 0.25 * center_bias).clamp(0.0, 1.0);
            let bar_h = min_h + energy * (max_h - min_h);
            let x = start_x + (i as f32) * (bar_w + gap);
            let y = cy - bar_h * 0.5;
            let color = if energy < 0.04 {
                Color::from_rgba(1.0, 1.0, 1.0, 0.22)
            } else {
                let lift = (energy * 0.35).clamp(0.0, 0.35);
                Color::from_rgba(
                    (self.accent.r + (1.0 - self.accent.r) * lift).clamp(0.0, 1.0),
                    (self.accent.g + (1.0 - self.accent.g) * lift).clamp(0.0, 1.0),
                    (self.accent.b + (1.0 - self.accent.b) * lift).clamp(0.0, 1.0),
                    (0.65 + 0.35 * energy).clamp(0.0, 1.0),
                )
            };
            let path = canvas::Path::rounded_rectangle(
                Point::new(x, y),
                Size::new(bar_w, bar_h),
                Radius::from(bar_w * 0.5),
            );
            frame.fill(&path, color);
        }

        vec![frame.into_geometry()]
    }
}

fn truncate_mic_label(name: &str, max_chars: usize) -> String {
    let trimmed = name.trim();
    if trimmed.chars().count() <= max_chars {
        return trimmed.to_string();
    }
    let prefix: String = trimmed.chars().take(max_chars.saturating_sub(1)).collect();
    format!("{prefix}…")
}

fn recognition_source_pill<'a>(
    label: String,
    selected: bool,
    accent: Color,
    msg: Message,
) -> Element<'a, Message> {
    button(
        text(label)
            .font(if selected { FONT_SEMIBOLD } else { FONT_MEDIUM })
            .size(11.5)
            .color(if selected {
                Color::from_rgb(0.067, 0.067, 0.078)
            } else {
                TEXT_SECONDARY
            }),
    )
    .padding([5, 10])
    .style(move |_, s| theme::glass_pill_btn(selected, selected.then_some(accent), s))
    .on_press(msg)
    .into()
}

struct RecognitionOrbProgram {
    active: bool,
    humming: bool,
    level: f32,
    seconds: f32,
    accent: Color,
}

impl canvas::Program<Message> for RecognitionOrbProgram {
    type State = ();

    fn draw(
        &self,
        _state: &Self::State,
        renderer: &iced::Renderer,
        _theme: &iced::Theme,
        bounds: Rectangle,
        _cursor: mouse::Cursor,
    ) -> Vec<canvas::Geometry> {
        let mut frame = canvas::Frame::new(renderer, bounds.size());
        let center = Point::new(bounds.width * 0.5, bounds.height * 0.5);
        let base_r = (bounds.width.min(bounds.height) * 0.28).max(26.0);
        let phase = (self.seconds * 3.1).sin() * 0.5 + 0.5;
        let pulse = if self.active {
            (self.level * 0.9 + 0.25 * phase).clamp(0.08, 1.0)
        } else {
            0.0
        };

        let tint = if self.humming {
            Color::from_rgb(
                (self.accent.r * 0.72 + 0.28 * 0.56).clamp(0.0, 1.0),
                (self.accent.g * 0.72 + 0.28 * 0.42).clamp(0.0, 1.0),
                (self.accent.b * 0.72 + 0.28 * 0.98).clamp(0.0, 1.0),
            )
        } else {
            self.accent
        };

        if self.active {
            for ring in 0..3 {
                let offset = ((self.seconds * 0.85 + ring as f32 * 0.33) % 1.0).clamp(0.0, 1.0);
                let ring_r = base_r + 6.0 + offset * (base_r * 0.82 + pulse * 6.0);
                let alpha = (1.0 - offset) * (0.28 + pulse * 0.26);
                let ring_path = canvas::Path::circle(center, ring_r);
                frame.stroke(
                    &ring_path,
                    canvas::Stroke::default()
                        .with_color(Color::from_rgba(tint.r, tint.g, tint.b, alpha))
                        .with_width(2.0 - offset * 0.8),
                );
            }
        } else {
            let halo = canvas::Path::circle(center, base_r + 12.0);
            frame.fill(&halo, Color::from_rgba(tint.r, tint.g, tint.b, 0.12));
            let outer = canvas::Path::circle(center, base_r + 22.0);
            frame.stroke(
                &outer,
                canvas::Stroke::default()
                    .with_color(Color::from_rgba(tint.r, tint.g, tint.b, 0.18))
                    .with_width(1.2),
            );
        }

        let core_r = base_r + if self.active { pulse * 3.5 } else { 0.0 };
        let core = canvas::Path::circle(center, core_r);
        frame.fill(
            &core,
            Color::from_rgba(
                tint.r,
                tint.g,
                tint.b,
                if self.active { 0.92 } else { 0.86 },
            ),
        );
        let sheen = canvas::Path::circle(
            Point::new(center.x - core_r * 0.22, center.y - core_r * 0.26),
            core_r * 0.48,
        );
        frame.fill(&sheen, Color::from_rgba(1.0, 1.0, 1.0, 0.20));
        let rim = canvas::Path::circle(center, core_r);
        frame.stroke(
            &rim,
            canvas::Stroke::default()
                .with_color(Color::from_rgba(1.0, 1.0, 1.0, 0.34))
                .with_width(1.2),
        );

        vec![frame.into_geometry()]
    }
}

fn view_recognition_dialog(app: &RecordLabsApp) -> Element<'_, Message> {
    let accent = app.effective_accent();
    let (_, _, safe_bottom, _) = app.safe_insets();
    let max_body_h = (app.window_size.height - safe_bottom - 140.0).clamp(260.0, 620.0);

    let header = row![
        container(icon_svg(Icon::GraphicEq, 18.0, accent))
            .width(Length::Fixed(34.0))
            .height(Length::Fixed(34.0))
            .align_x(Alignment::Center)
            .align_y(Alignment::Center)
            .style(move |_| container::Style {
                background: Some(Background::Color(Color::from_rgba(
                    accent.r, accent.g, accent.b, 0.16
                ))),
                border: Border {
                    color: Color::from_rgba(accent.r, accent.g, accent.b, 0.32),
                    width: 1.0,
                    radius: Radius::from(10.0),
                },
                ..Default::default()
            }),
        column![
            text("Song Recognition")
                .font(FONT_BOLD)
                .size(17)
                .color(TEXT_PRIMARY),
            text("Play, hum, or sing any melody")
                .font(FONT_REGULAR)
                .size(11.5)
                .color(TEXT_TERTIARY),
        ]
        .spacing(1)
        .width(Length::Fill),
        button(icon_svg(Icon::Close, 18.0, TEXT_SECONDARY))
            .padding(6)
            .style(|_, s| theme::icon_btn_style(s))
            .on_press(Message::CloseModal),
    ]
    .spacing(10)
    .align_y(Alignment::Center);

    let is_humming_pitch = app.recognition_detected_note.is_some();
    let orb_glyph = if app.recognizing_busy {
        Icon::Stop
    } else {
        Icon::GraphicEq
    };
    let orb_stack = stack![
        Canvas::new(RecognitionOrbProgram {
            active: app.recognizing_busy,
            humming: is_humming_pitch,
            level: app.recognition_level,
            seconds: app.recognition_seconds,
            accent,
        })
        .width(Length::Fixed(116.0))
        .height(Length::Fixed(116.0)),
        container(icon_svg(
            orb_glyph,
            30.0,
            Color::from_rgb(0.067, 0.067, 0.078),
        ))
        .width(Length::Fixed(116.0))
        .height(Length::Fixed(116.0))
        .align_x(Alignment::Center)
        .align_y(Alignment::Center),
    ];
    let orb_button = button(orb_stack)
        .padding(0)
        .style(|_, _| button::Style::default())
        .on_press(if app.recognizing_busy {
            Message::CancelMicRecognition
        } else {
            Message::TriggerMicRecognition
        });

    let headline = if app.recognizing_busy {
        if app.recognition_seconds < 4.0 {
            format!("Listening… {:.0}s", app.recognition_seconds.floor())
        } else if app.recognition_seconds < 7.0 {
            format!(
                "Matching song or melody… {:.0}s",
                app.recognition_seconds.floor()
            )
        } else {
            format!(
                "Analyzing with Google & Shazam… {:.0}s",
                app.recognition_seconds.floor()
            )
        }
    } else if let Some(ref st) = app.recognition_status {
        st.clone()
    } else {
        "Tap to identify playing music, humming, or singing".into()
    };

    let target_secs = 11.0_f32;
    let mut hero_col = column![
        orb_button,
        text(headline)
            .font(if app.recognizing_busy {
                FONT_SEMIBOLD
            } else {
                FONT_MEDIUM
            })
            .size(13.5)
            .color(if app.recognizing_busy {
                TEXT_PRIMARY
            } else {
                TEXT_SECONDARY
            })
            .align_x(iced::alignment::Horizontal::Center),
    ]
    .spacing(8)
    .align_x(Alignment::Center)
    .width(Length::Fill);

    if app.recognizing_busy {
        hero_col = hero_col.push(
            Canvas::new(RecognitionSpectrumProgram {
                spectrum: app.recognition_spectrum,
                level: app.recognition_level,
                accent,
            })
            .width(Length::Fill)
            .height(Length::Fixed(44.0)),
        );

        let mut meta_row = Row::new().spacing(8).align_y(Alignment::Center);
        let signal_active =
            app.recognition_level >= 0.03 || app.recognition_spectrum.iter().any(|&v| v >= 0.12);
        meta_row = meta_row.push(
            text(if signal_active {
                if is_humming_pitch {
                    "Hearing melody"
                } else {
                    "Audio detected"
                }
            } else {
                "Waiting for sound…"
            })
            .font(FONT_MEDIUM)
            .size(11.5)
            .color(if signal_active { accent } else { TEXT_TERTIARY }),
        );
        if let Some(ref note) = app.recognition_detected_note {
            let pct = (app.recognition_hum_confidence * 100.0).round() as i32;
            meta_row = meta_row.push(
                container(
                    text(if pct > 0 {
                        format!("Note {note} · {pct}%")
                    } else {
                        format!("Note {note}")
                    })
                    .font(FONT_SEMIBOLD)
                    .size(11)
                    .color(TEXT_PRIMARY),
                )
                .padding([3, 8])
                .style(move |_| container::Style {
                    background: Some(Background::Color(Color::from_rgba(
                        accent.r, accent.g, accent.b, 0.22,
                    ))),
                    border: Border {
                        color: Color::from_rgba(accent.r, accent.g, accent.b, 0.40),
                        width: 0.8,
                        radius: Radius::from(999.0),
                    },
                    ..Default::default()
                }),
            );
        }
        hero_col = hero_col.push(meta_row);

        let pct = (app.recognition_seconds / target_secs).clamp(0.0, 1.0);
        hero_col = hero_col.push(
            container(progress_bar(0.0..=1.0, pct).girth(Length::Fixed(4.0)))
                .width(Length::Fill)
                .padding([0, 12]),
        );

        if let Some(ref dev) = app.recognition_device {
            hero_col = hero_col.push(
                text(format!("Input: {dev}"))
                    .font(FONT_REGULAR)
                    .size(11)
                    .color(TEXT_TERTIARY),
            );
        }
    } else {
        hero_col = hero_col.push(
            container(
                text("Shazam + Google Sound Search")
                    .font(FONT_MEDIUM)
                    .size(11)
                    .color(TEXT_TERTIARY),
            )
            .padding([3, 10])
            .style(|_| container::Style {
                background: Some(Background::Color(Color::from_rgba(1.0, 1.0, 1.0, 0.06))),
                border: Border {
                    color: Color::from_rgba(1.0, 1.0, 1.0, 0.12),
                    width: 0.7,
                    radius: Radius::from(999.0),
                },
                ..Default::default()
            }),
        );
    }

    let show_pc_audio = cfg!(target_os = "windows");
    let has_multiple_mics = app.recognition_input_devices.len() > 1;
    if show_pc_audio || has_multiple_mics {
        let mut sources = Row::new().spacing(6).align_y(Alignment::Center);
        sources = sources.push(recognition_source_pill(
            "Auto Mic".into(),
            app.recognition_selected_device.is_none(),
            accent,
            Message::SelectRecognitionDevice(None),
        ));
        if show_pc_audio {
            let loopback_id = rl_media::microphone::SYSTEM_LOOPBACK_DEVICE_ID.to_string();
            let selected = app.recognition_selected_device.as_deref() == Some(loopback_id.as_str());
            sources = sources.push(recognition_source_pill(
                "PC Audio".into(),
                selected,
                accent,
                Message::SelectRecognitionDevice(Some(loopback_id)),
            ));
        }
        if has_multiple_mics {
            for dev in app.recognition_input_devices.iter().take(3) {
                let selected =
                    app.recognition_selected_device.as_deref() == Some(dev.name.as_str());
                sources = sources.push(recognition_source_pill(
                    truncate_mic_label(&dev.name, 16),
                    selected,
                    accent,
                    Message::SelectRecognitionDevice(Some(dev.name.clone())),
                ));
            }
        }
        hero_col = hero_col.push(horizontal_drag_scrollable(sources));
    }

    let mut body = Column::new().spacing(12).width(Length::Fill).push(
        container(hero_col)
            .padding([18, 14])
            .width(Length::Fill)
            .style(theme::elevated_card_style),
    );

    if let Some(matched) = &app.last_recognition {
        let mut badge_label = if matched.source.is_empty() {
            "Shazam".to_string()
        } else {
            matched.source.clone()
        };
        if let Some(conf) = matched.confidence_pct {
            badge_label = format!("{badge_label} · {conf}% match");
        }
        let info_col = column![
            container(
                text(badge_label)
                    .font(FONT_SEMIBOLD)
                    .size(10.5)
                    .color(accent),
            )
            .padding([2, 7])
            .style(move |_| container::Style {
                background: Some(Background::Color(Color::from_rgba(
                    accent.r, accent.g, accent.b, 0.16,
                ))),
                border: Border {
                    color: Color::from_rgba(accent.r, accent.g, accent.b, 0.30),
                    width: 0.7,
                    radius: Radius::from(999.0),
                },
                ..Default::default()
            }),
            text(matched.title.clone())
                .font(FONT_BOLD)
                .size(15.5)
                .color(TEXT_PRIMARY),
            text(if matched.album.is_empty() {
                matched.artist.clone()
            } else {
                format!("{} · {}", matched.artist, matched.album)
            })
            .font(FONT_REGULAR)
            .size(12.5)
            .color(TEXT_SECONDARY),
        ]
        .spacing(4)
        .width(Length::Fill);

        let cta = if let Some(track) = matched.track.clone() {
            button(
                row![
                    icon_svg(Icon::Play, 15.0, Color::from_rgb(0.067, 0.067, 0.078)),
                    text("Play")
                        .font(FONT_SEMIBOLD)
                        .size(13)
                        .color(Color::from_rgb(0.067, 0.067, 0.078)),
                ]
                .spacing(4)
                .align_y(Alignment::Center),
            )
            .padding([8, 14])
            .style(|_, s| theme::dialog_pill_btn(true, s))
            .on_press(Message::PlayTrack(track))
        } else {
            let query = format!("{} {}", matched.artist, matched.title);
            button(
                text("Search")
                    .font(FONT_SEMIBOLD)
                    .size(13)
                    .color(Color::from_rgb(0.067, 0.067, 0.078)),
            )
            .padding([8, 14])
            .style(|_, s| theme::dialog_pill_btn(true, s))
            .on_press(Message::SelectSearchSuggestion(query))
        };

        let main_match = row![
            artwork_box(
                app,
                matched.artwork_url.as_deref(),
                64.0,
                12.0,
                Icon::AudioFile
            ),
            info_col,
            cta,
        ]
        .spacing(12)
        .align_y(Alignment::Center);

        let mut res_col = Column::new().spacing(8).push(main_match);
        if !matched.candidates.is_empty() {
            res_col = res_col.push(
                text("Other possible matches")
                    .font(FONT_SEMIBOLD)
                    .size(11)
                    .color(TEXT_TERTIARY),
            );
            for cand in &matched.candidates {
                let q = if cand.artist.is_empty() {
                    cand.title.clone()
                } else {
                    format!("{} {}", cand.artist, cand.title)
                };
                let label = if cand.confidence_pct > 0 {
                    format!(
                        "{} — {} ({}%)",
                        cand.title, cand.artist, cand.confidence_pct
                    )
                } else if cand.artist.is_empty() {
                    cand.title.clone()
                } else {
                    format!("{} — {}", cand.title, cand.artist)
                };
                res_col = res_col.push(menu_action_row(
                    Icon::Search,
                    label,
                    TEXT_SECONDARY,
                    Message::SelectSearchSuggestion(q),
                ));
            }
        }
        body = body.push(
            container(res_col)
                .padding(12)
                .width(Length::Fill)
                .style(theme::card_style),
        );
    }

    if !app.recognition_history.is_empty() {
        let mut hist = Column::new().spacing(4).push(
            row![
                text("Recent identifications")
                    .font(FONT_SEMIBOLD)
                    .size(12)
                    .color(TEXT_TERTIARY)
                    .width(Length::Fill),
                button(
                    text("Clear")
                        .font(FONT_MEDIUM)
                        .size(11.5)
                        .color(TEXT_SECONDARY),
                )
                .padding([3, 8])
                .style(|_, s| theme::icon_btn_style(s))
                .on_press(Message::ClearRecognitionHistory),
            ]
            .align_y(Alignment::Center),
        );
        for entry in app.recognition_history.iter().take(5) {
            let msg = if let Some(t) = entry.track.clone() {
                Message::PlayTrack(t)
            } else {
                Message::SelectSearchSuggestion(format!("{} {}", entry.artist, entry.title))
            };
            hist = hist.push(menu_action_row(
                Icon::History,
                if entry.artist.is_empty() {
                    entry.title.clone()
                } else {
                    format!("{} — {}", entry.title, entry.artist)
                },
                TEXT_SECONDARY,
                msg,
            ));
        }
        body = body.push(
            container(hist)
                .padding([10, 10])
                .width(Length::Fill)
                .style(theme::card_style),
        );
    }

    Column::new()
        .spacing(12)
        .width(Length::Fill)
        .push(header)
        .push(
            container(super::views_browse::vertical_drag_scrollable_ex(
                scrollable(body)
                    .height(Length::Shrink)
                    .direction(theme::page_scrollbar_direction())
                    .style(theme::page_scrollbar_style),
                None,
                0.0,
            ))
            .width(Length::Fill)
            .max_height(max_body_h),
        )
        .into()
}

// ---------------------------------------------------------------------------
// 3. Track Menu & Player Menu & Lyrics Page Menu
// ---------------------------------------------------------------------------

fn ios_menu_tile<'a>(icon: Icon, label: &'a str, msg: Message) -> Element<'a, Message> {
    button(
        container(
            column![
                icon_svg(icon, 18.0, TEXT_PRIMARY),
                text(label).font(FONT_MEDIUM).size(11).color(TEXT_PRIMARY),
            ]
            .spacing(4)
            .align_x(Alignment::Center),
        )
        .width(Length::Fill)
        .height(Length::Fixed(48.0))
        .align_x(Alignment::Center)
        .align_y(Alignment::Center),
    )
    .padding(4)
    .width(Length::Fill)
    .style(|_, s| theme::row_btn_style(false, s))
    .on_press(msg)
    .into()
}

fn ios_menu_value_row<'a>(
    title: String,
    subtitle: Option<String>,
    value: Option<String>,
    icon: Icon,
    tint: Color,
    msg: Message,
) -> Element<'a, Message> {
    let mut left = Column::new().spacing(1).width(Length::Fill).push(
        text(title)
            .font(FONT_REGULAR)
            .size(13.5)
            .color(TEXT_PRIMARY),
    );
    if let Some(sub) = subtitle
        && !sub.is_empty()
    {
        left = left.push(text(sub).font(FONT_REGULAR).size(11).color(TEXT_TERTIARY));
    }
    let mut r = Row::new().spacing(8).align_y(Alignment::Center).push(left);
    if let Some(val) = value
        && !val.is_empty()
    {
        r = r.push(text(val).font(FONT_REGULAR).size(12.5).color(TEXT_TERTIARY));
    }
    r = r.push(icon_svg(icon, 16.0, tint));
    button(r)
        .padding([7, 10])
        .width(Length::Fill)
        .style(|_, s| theme::row_btn_style(false, s))
        .on_press(msg)
        .into()
}

fn ios_menu_row<'a>(
    title: String,
    subtitle: Option<String>,
    icon: Icon,
    tint: Color,
    msg: Message,
) -> Element<'a, Message> {
    ios_menu_value_row(title, subtitle, None, icon, tint, msg)
}

fn ios_menu_toggle_row<'a>(
    title: &'a str,
    subtitle: Option<&'a str>,
    checked: bool,
    accent: Color,
    msg: Message,
) -> Element<'a, Message> {
    let mut left = Column::new().spacing(1).width(Length::Fill).push(
        text(title)
            .font(FONT_REGULAR)
            .size(13.5)
            .color(TEXT_PRIMARY),
    );
    if let Some(sub) = subtitle
        && !sub.is_empty()
    {
        left = left.push(text(sub).font(FONT_REGULAR).size(11).color(TEXT_TERTIARY));
    }
    container(
        row![left, theme::kmp_switch(checked, accent, msg)]
            .spacing(10)
            .align_y(Alignment::Center),
    )
    .padding([6, 10])
    .width(Length::Fill)
    .into()
}

fn sleep_timer_label(app: &RecordLabsApp) -> String {
    if app.sleep_timer_end_of_track {
        "End of song".into()
    } else if let Some(deadline) = app.sleep_timer_until_ms {
        let rem_secs = (deadline - now_ms()).max(0) / 1000;
        if rem_secs >= 60 {
            format!("{} min", (rem_secs + 59) / 60)
        } else {
            format!("{rem_secs} s")
        }
    } else {
        "Off".into()
    }
}

fn lyrics_font_display_label(style: &str) -> &'static str {
    if style.eq_ignore_ascii_case("Classic") || style.eq_ignore_ascii_case("Serif") {
        "Classic"
    } else if style.eq_ignore_ascii_case("Mono") {
        "Mono"
    } else {
        "Display"
    }
}

fn language_display_name(code: &str) -> &'static str {
    match code.to_ascii_lowercase().as_str() {
        "en" => "English",
        "id" => "Indonesian",
        "ja" => "Japanese",
        "ko" => "Korean",
        "zh" | "zh-cn" | "zh-tw" => "Chinese",
        "es" => "Spanish",
        "fr" => "French",
        "de" => "German",
        "pt" => "Portuguese",
        "it" => "Italian",
        "ru" => "Russian",
        "ar" => "Arabic",
        "hi" => "Hindi",
        "th" => "Thai",
        "vi" => "Vietnamese",
        _ => "Language",
    }
}

fn push_animated_artwork_row<'a>(
    app: &'a RecordLabsApp,
    accent: Color,
    col: Column<'a, Message>,
) -> Column<'a, Message> {
    col.push(ios_menu_toggle_row(
        "Animated artwork",
        Some("Moving album artwork when there is one"),
        app.animated_artwork,
        accent,
        Message::ToggleAnimatedArtwork(!app.animated_artwork),
    ))
}

fn push_sleep_timer_group<'a>(
    app: &'a RecordLabsApp,
    accent: Color,
    mut col: Column<'a, Message>,
) -> Column<'a, Message> {
    let active_sleep = app.sleep_timer_end_of_track || app.sleep_timer_until_ms.is_some();
    let sleep_val = sleep_timer_label(app);
    col = col.push(ios_menu_value_row(
        "Sleep timer".into(),
        Some(if active_sleep {
            "Pauses playback".into()
        } else {
            "Pause playback after a while".into()
        }),
        Some(sleep_val),
        Icon::ExpandMore,
        if active_sleep { accent } else { TEXT_SECONDARY },
        Message::ToggleSleepTimerSubmenu,
    ));

    if app.sleep_timer_menu_expanded {
        let choices: &[(Option<i64>, &str)] = &[
            (Some(5), "5 minutes"),
            (Some(10), "10 minutes"),
            (Some(15), "15 minutes"),
            (Some(30), "30 minutes"),
            (Some(45), "45 minutes"),
            (Some(60), "1 hour"),
            (Some(90), "1 h 30 min"),
            (Some(120), "2 hours"),
        ];
        col = col.push(ios_menu_row(
            "Off".into(),
            None,
            if !active_sleep {
                Icon::Check
            } else {
                Icon::Close
            },
            if !active_sleep { accent } else { TEXT_TERTIARY },
            Message::SetSleepTimerMinutes(None),
        ));
        for &(mins, label) in choices {
            col = col.push(ios_menu_row(
                format!("  {label}"),
                None,
                Icon::SleepTimer,
                TEXT_SECONDARY,
                Message::SetSleepTimerMinutes(mins),
            ));
        }
        col = col.push(ios_menu_row(
            "  End of song".into(),
            None,
            if app.sleep_timer_end_of_track {
                Icon::Check
            } else {
                Icon::SleepTimer
            },
            if app.sleep_timer_end_of_track {
                accent
            } else {
                TEXT_SECONDARY
            },
            Message::SetSleepTimerEndOfTrack,
        ));
    }
    col
}

fn push_sleep_timer_and_artwork<'a>(
    app: &'a RecordLabsApp,
    accent: Color,
    mut col: Column<'a, Message>,
) -> Column<'a, Message> {
    col = push_sleep_timer_group(app, accent, col);
    col = col.push(menu_hairline());
    push_animated_artwork_row(app, accent, col)
}

fn push_lyrics_style_group<'a>(
    app: &'a RecordLabsApp,
    accent: Color,
    mut col: Column<'a, Message>,
) -> Column<'a, Message> {
    col = col
        .push(ios_menu_value_row(
            "Lyrics font".into(),
            None,
            Some(lyrics_font_display_label(&app.lyrics_font_style).into()),
            Icon::Lyrics,
            TEXT_PRIMARY,
            Message::CycleLyricsFontStyle,
        ))
        .push(menu_hairline())
        .push(ios_menu_toggle_row(
            "Translate lyrics",
            Some("A translation under each line"),
            app.lyrics_translate_enabled,
            accent,
            Message::ToggleTranslateLyrics(!app.lyrics_translate_enabled),
        ))
        .push(menu_hairline())
        .push(ios_menu_value_row(
            "Translate to".into(),
            None,
            Some(language_display_name(&app.lyrics_target_lang).into()),
            Icon::Translate,
            TEXT_PRIMARY,
            Message::OpenModal(ActiveModal::LyricsLanguage),
        ))
        .push(menu_hairline())
        .push(ios_menu_value_row(
            "Translation source".into(),
            None,
            Some(lyrics_translation_provider_name(&app.lyrics_translation_provider).into()),
            Icon::Lyrics,
            TEXT_PRIMARY,
            Message::OpenModal(ActiveModal::LyricsTranslationProvider),
        ));
    col
}

fn push_song_menu_groups<'a>(
    app: &'a RecordLabsApp,
    track: Track,
    share_label: &'a str,
    show_library_subtitle: bool,
    mut col: Column<'a, Message>,
) -> Column<'a, Message> {
    let liked = app.is_liked(&track.id);
    let downloaded = app.is_downloaded(&track.id);

    col = col
        .push(ios_menu_row(
            "Details".into(),
            None,
            Icon::Info,
            TEXT_PRIMARY,
            Message::OpenModal(ActiveModal::TrackDetails(track.clone())),
        ))
        .push(menu_gap())
        .push(ios_menu_row(
            if liked {
                "Remove from library".into()
            } else {
                "Add to library".into()
            },
            if show_library_subtitle {
                Some(if liked {
                    "Saved in Liked".into()
                } else {
                    "Saves it to Liked".into()
                })
            } else {
                None
            },
            if liked {
                Icon::FavoriteFilled
            } else {
                Icon::Add
            },
            if liked { LIKE_RED } else { TEXT_PRIMARY },
            Message::ToggleLike(track.clone()),
        ))
        .push(menu_hairline())
        .push(ios_menu_row(
            "Add to playlist…".into(),
            None,
            Icon::PlaylistAdd,
            TEXT_PRIMARY,
            Message::OpenModal(ActiveModal::PlaylistPicker(track.clone())),
        ))
        .push(menu_gap())
        .push(ios_menu_row(
            share_label.into(),
            None,
            Icon::Share,
            TEXT_PRIMARY,
            Message::CopyTrackLink(track.clone()),
        ))
        .push(menu_hairline())
        .push(ios_menu_row(
            "View artist".into(),
            Some(track.artist.clone()),
            Icon::Person,
            TEXT_PRIMARY,
            Message::OpenTrackArtist(track.clone()),
        ));

    if !rl_jvm::is_blank(&track.album) {
        col = col.push(menu_hairline()).push(ios_menu_row(
            "View album".into(),
            Some(track.album.clone()),
            Icon::Album,
            TEXT_PRIMARY,
            Message::OpenTrackAlbum(track.clone()),
        ));
    }

    col = col
        .push(menu_hairline())
        .push(ios_menu_row(
            "Start radio".into(),
            None,
            Icon::Radio,
            TEXT_PRIMARY,
            Message::StartRadio(track.clone()),
        ))
        .push(menu_gap())
        .push(ios_menu_row(
            if downloaded {
                "Remove download".into()
            } else {
                "Download".into()
            },
            None,
            if downloaded {
                Icon::DownloadDone
            } else {
                Icon::Download
            },
            if downloaded {
                SUCCESS_GREEN
            } else {
                TEXT_PRIMARY
            },
            if downloaded {
                Message::DeleteDownloadedTrack(track)
            } else {
                Message::DownloadTrack(track)
            },
        ))
        .push(menu_hairline())
        .push(ios_menu_row(
            "Listen Together".into(),
            None,
            Icon::Group,
            TEXT_PRIMARY,
            Message::OpenListenTogetherFromMenu,
        ))
        .push(menu_hairline())
        .push(ios_menu_value_row(
            "Tempo and pitch".into(),
            None,
            Some(format!("{:.2}x", app.playback.tempo)),
            Icon::Tune,
            TEXT_PRIMARY,
            Message::OpenModal(ActiveModal::TempoPitch),
        ));
    col
}

fn menu_gap<'a>() -> Element<'a, Message> {
    container(Space::new().width(Length::Fill).height(4))
        .style(theme::menu_gap_style)
        .into()
}

fn menu_hairline<'a>() -> Element<'a, Message> {
    container(Space::new().width(Length::Fill).height(1))
        .style(theme::divider_style)
        .into()
}

fn view_track_menu<'a>(app: &'a RecordLabsApp, track: &'a Track) -> Element<'a, Message> {
    let liked = app.is_liked(&track.id);
    let pinned = app.is_pinned(&track.id);
    let downloaded = app.is_downloaded(&track.id);

    column![
        // Header (`IosMenuTrackHeader`)
        row![
            artwork_box(
                app,
                track.artwork_url.as_deref(),
                36.0,
                6.0,
                Icon::AudioFile
            ),
            column![
                text(track.title.clone())
                    .font(FONT_SEMIBOLD)
                    .size(13)
                    .color(TEXT_PRIMARY),
                text(track.artist.clone())
                    .font(FONT_REGULAR)
                    .size(11)
                    .color(TEXT_SECONDARY),
            ]
            .spacing(1)
            .width(Length::Fill),
        ]
        .spacing(10)
        .align_y(Alignment::Center),
        menu_hairline(),
        // Top quick-action tiles (`Play next`, `Playlist`, `Share`)
        row![
            ios_menu_tile(Icon::Play, "Play next", Message::EnqueueNext(track.clone())),
            ios_menu_tile(
                Icon::PlaylistAdd,
                "Playlist",
                Message::OpenModal(ActiveModal::PlaylistPicker(track.clone())),
            ),
            ios_menu_tile(Icon::Share, "Share", Message::CopyTrackLink(track.clone())),
        ]
        .spacing(4)
        .width(Length::Fill),
        menu_gap(),
        // Group 1: Details
        ios_menu_row(
            "Details".into(),
            None,
            Icon::Info,
            TEXT_PRIMARY,
            Message::OpenModal(ActiveModal::TrackDetails(track.clone())),
        ),
        menu_gap(),
        // Group 2: Library, Queue, Speed Dial Pin
        ios_menu_row(
            if liked {
                "Remove from library".into()
            } else {
                "Add to library".into()
            },
            Some(if liked {
                "Saved in Liked".into()
            } else {
                "Saves it to Liked".into()
            }),
            if liked {
                Icon::FavoriteFilled
            } else {
                Icon::Add
            },
            if liked { LIKE_RED } else { TEXT_PRIMARY },
            Message::ToggleLike(track.clone()),
        ),
        menu_hairline(),
        ios_menu_row(
            "Add to queue".into(),
            Some("After the songs already requested".into()),
            Icon::QueueMusic,
            TEXT_PRIMARY,
            Message::EnqueueNext(track.clone()),
        ),
        menu_hairline(),
        ios_menu_row(
            if pinned {
                "Unpin from speed dial".into()
            } else {
                "Pin to speed dial".into()
            },
            None,
            Icon::PushPin,
            if pinned { LIKE_RED } else { TEXT_PRIMARY },
            Message::TogglePinTrack(track.clone()),
        ),
        menu_gap(),
        // Group 3: Artist, Album, Radio, Download
        ios_menu_row(
            "View artist".into(),
            Some(track.artist.clone()),
            Icon::Person,
            TEXT_PRIMARY,
            Message::OpenTrackArtist(track.clone()),
        ),
        if !rl_jvm::is_blank(&track.album) {
            column![
                menu_hairline(),
                ios_menu_row(
                    "View album".into(),
                    Some(track.album.clone()),
                    Icon::Album,
                    TEXT_PRIMARY,
                    Message::OpenTrackAlbum(track.clone()),
                ),
            ]
            .into()
        } else {
            Element::from(Space::new().width(0).height(0))
        },
        menu_hairline(),
        ios_menu_row(
            "Start radio".into(),
            None,
            Icon::Radio,
            TEXT_PRIMARY,
            Message::StartRadio(track.clone()),
        ),
        menu_hairline(),
        ios_menu_row(
            if downloaded {
                "Remove download".into()
            } else {
                "Download".into()
            },
            None,
            if downloaded {
                Icon::DownloadDone
            } else {
                Icon::Download
            },
            if downloaded {
                SUCCESS_GREEN
            } else {
                TEXT_PRIMARY
            },
            if downloaded {
                Message::DeleteDownloadedTrack(track.clone())
            } else {
                Message::DownloadTrack(track.clone())
            },
        ),
    ]
    .spacing(2)
    .width(Length::Fill)
    .into()
}

fn view_player_menu(app: &RecordLabsApp) -> Element<'_, Message> {
    let accent = app.effective_accent();
    let mut col = Column::new().spacing(2).width(Length::Fill);
    let show_artwork_top =
        app.is_compact_layout() || cfg!(any(target_os = "android", target_os = "ios"));

    if show_artwork_top {
        col = push_animated_artwork_row(app, accent, col).push(menu_gap());
    }
    if let Some(track) = app.current_track.clone() {
        col = push_song_menu_groups(app, track, "Copy link", true, col);
        col = col.push(menu_gap());
    }
    col = push_lyrics_style_group(app, accent, col).push(menu_gap());
    col = if show_artwork_top {
        push_sleep_timer_group(app, accent, col)
    } else {
        push_sleep_timer_and_artwork(app, accent, col)
    };
    col.into()
}

fn view_lyrics_page_menu(app: &RecordLabsApp) -> Element<'_, Message> {
    let accent = app.effective_accent();
    let mut col = Column::new().spacing(2).width(Length::Fill);

    // Top 4 tiles matching KMP `LyricsPageMenuDialog` (`Main.kt:11929-12043`)
    col = col
        .push(
            row![
                ios_menu_tile(
                    Icon::Edit,
                    "Edit",
                    Message::OpenModal(ActiveModal::LyricsEdit {
                        draft: app
                            .lyrics_result
                            .as_ref()
                            .map(|r| r.lyrics.clone())
                            .unwrap_or_default(),
                    }),
                ),
                ios_menu_tile(Icon::Refresh, "Refetch", Message::RefetchLyrics),
                ios_menu_tile(
                    Icon::Search,
                    "Search",
                    Message::OpenModal(ActiveModal::LyricsSearch {
                        title: app
                            .lyrics_source_track
                            .as_ref()
                            .or(app.current_track.as_ref())
                            .map(|t| t.title.clone())
                            .unwrap_or_default(),
                        artist: app
                            .lyrics_source_track
                            .as_ref()
                            .or(app.current_track.as_ref())
                            .map(|t| t.artist.clone())
                            .unwrap_or_default(),
                        show_results: false,
                        loading: false,
                        candidates: Vec::new(),
                        expanded_idx: None,
                    }),
                ),
                ios_menu_tile(Icon::Share, "Copy", Message::CopyLyrics),
            ]
            .spacing(4)
            .width(Length::Fill),
        )
        .push(menu_gap())
        .push(
            container({
                let is_narrow = app.is_compact_layout() || app.window_size.width < 980.0;
                let cur_size = if is_narrow {
                    app.lyrics_font_size_narrow
                } else {
                    app.lyrics_font_size
                };
                let on_slide = if is_narrow {
                    Message::SetLyricsFontSizeNarrow
                } else {
                    Message::SetLyricsFontSize
                };
                column![
                    text(format!("Text size — {} sp", cur_size.round() as i32))
                        .font(FONT_MEDIUM)
                        .size(11.5)
                        .color(TEXT_SECONDARY),
                    row![
                        text("A").font(FONT_SEMIBOLD).size(12).color(TEXT_SECONDARY),
                        slider(20.0..=68.0, cur_size, on_slide)
                            .step(1.0_f32)
                            .width(Length::Fill)
                            .style(theme::modern_slider_style(Color::WHITE)),
                        text("A").font(FONT_BOLD).size(18).color(TEXT_PRIMARY),
                    ]
                    .spacing(8)
                    .align_y(Alignment::Center),
                ]
                .spacing(4)
            })
            .padding([6, 10]),
        )
        .push(menu_gap())
        .push(ios_menu_value_row(
            "Lyrics offset".into(),
            None,
            Some(format!("{:+} ms", app.current_lyrics_offset_ms())),
            Icon::Timer,
            TEXT_PRIMARY,
            Message::OpenModal(ActiveModal::LyricsOffset),
        ))
        .push(menu_hairline())
        .push(ios_menu_toggle_row(
            "Show interval indicator",
            None,
            app.lyrics_wait_style != "off",
            accent,
            Message::ToggleIntervalIndicator(app.lyrics_wait_style == "off"),
        ));

    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    let col = col.push(menu_hairline()).push(ios_menu_toggle_row(
        "Floating lyrics (PiP)",
        None,
        app.pip_lyrics_enabled,
        accent,
        Message::TogglePipLyrics,
    ));

    let mut col = col
        .push(menu_hairline())
        .push(ios_menu_toggle_row(
            "Pronunciation",
            Some("Shown automatically for non-Latin lyrics"),
            app.romanize_enabled,
            accent,
            Message::ToggleRomanize(!app.romanize_enabled),
        ))
        .push(menu_gap());

    if cfg!(any(target_os = "android", target_os = "ios")) {
        col = push_animated_artwork_row(app, accent, col).push(menu_gap());
    }

    col = push_lyrics_style_group(app, accent, col).push(menu_gap());
    if let Some(track) = app.current_track.clone() {
        col = push_song_menu_groups(app, track, "Share song…", false, col).push(menu_gap());
    }
    col = if cfg!(any(target_os = "android", target_os = "ios")) {
        push_sleep_timer_group(app, accent, col)
    } else {
        push_sleep_timer_and_artwork(app, accent, col)
    };
    col.into()
}

// ---------------------------------------------------------------------------
// 4. Playlist Picker, Editor, Menu & Migration
// ---------------------------------------------------------------------------

fn view_playlist_picker<'a>(app: &'a RecordLabsApp, track: &'a Track) -> Element<'a, Message> {
    let mut col = Column::new()
        .spacing(8)
        .width(Length::Fill)
        .push(dialog_header(Icon::PlaylistAdd, "Add to playlist"))
        .push(menu_action_row(
            Icon::Add,
            "New playlist…".into(),
            BLUE_ACCENT,
            Message::OpenModal(ActiveModal::PlaylistEditor {
                original_name: None,
                name: String::new(),
                description: String::new(),
                privacy: "PRIVATE".into(),
                error: None,
            }),
        ));

    let playlists = app.sorted_playlists();
    if playlists.is_empty() {
        col = col.push(
            text("No playlists yet. Create one above.")
                .font(FONT_REGULAR)
                .size(13)
                .color(TEXT_SECONDARY),
        );
    } else {
        let mut list = Column::new().spacing(4);
        for pl in playlists {
            list = list.push(menu_action_row(
                Icon::LibraryMusic,
                format!("{} ({} songs)", pl.name, pl.song_total()),
                TEXT_PRIMARY,
                Message::AddTrackToPlaylist(pl.name.clone(), track.clone()),
            ));
        }
        col = col.push(
            container(super::views_browse::vertical_drag_scrollable_ex(
                scrollable(list).height(Length::Fill),
                None,
                0.0,
            ))
            .width(Length::Fill)
            .height(Length::Fixed(260.0)),
        );
    }
    col.into()
}

fn view_playlist_editor<'a>(
    original_name: Option<&'a str>,
    name: &'a str,
    description: &'a str,
    privacy: &'a str,
    error: Option<&'a str>,
) -> Element<'a, Message> {
    let title = if original_name.is_some() {
        "Edit playlist"
    } else {
        "New playlist"
    };
    let privacy_options = [
        ("PRIVATE", "Private", "Only you can see this", Icon::Lock),
        ("UNLISTED", "Unlisted", "Anyone with the link", Icon::Link),
        ("PUBLIC", "Public", "Anyone can find this", Icon::Public),
    ];
    let mut privacy_col = Column::new().spacing(6);
    for (val, label, hint, ic) in privacy_options {
        let active = privacy == val;
        let val_own = val.to_string();
        privacy_col = privacy_col.push(
            button(
                row![
                    icon_svg(ic, 16.0, if active { BLUE_ACCENT } else { TEXT_SECONDARY }),
                    column![
                        text(label).font(FONT_SEMIBOLD).size(13).color(if active {
                            BLUE_ACCENT
                        } else {
                            TEXT_PRIMARY
                        }),
                        text(hint).font(FONT_REGULAR).size(11).color(TEXT_SECONDARY),
                    ]
                    .spacing(1)
                    .width(Length::Fill),
                ]
                .spacing(10)
                .align_y(Alignment::Center),
            )
            .padding([8, 12])
            .width(Length::Fill)
            .style(move |_, s| theme::selectable_option_card_style(active, BLUE_ACCENT, s))
            .on_press(Message::UpdatePlaylistEditor {
                name: None,
                description: None,
                privacy: Some(val_own),
            }),
        );
    }

    let mut col = column![
        dialog_header(Icon::Edit, title),
        text_input("Playlist name", name)
            .font(FONT_REGULAR)
            .size(14)
            .padding(10)
            .style(theme::glass_input_style)
            .on_input(|v| Message::UpdatePlaylistEditor {
                name: Some(v),
                description: None,
                privacy: None,
            })
            .on_submit(Message::SavePlaylistEditor),
        text_input("Description (optional)", description)
            .font(FONT_REGULAR)
            .size(13)
            .padding(10)
            .style(theme::glass_input_style)
            .on_input(|v| Message::UpdatePlaylistEditor {
                name: None,
                description: Some(v),
                privacy: None,
            }),
        text("Visibility")
            .font(FONT_MEDIUM)
            .size(12)
            .color(TEXT_SECONDARY),
        privacy_col,
    ]
    .spacing(10)
    .width(Length::Fill);

    if let Some(err) = error {
        col = col.push(text(err).font(FONT_MEDIUM).size(12).color(LIKE_RED));
    }

    col.push(
        row![
            button(
                container(
                    text("Cancel")
                        .font(FONT_MEDIUM)
                        .size(13)
                        .color(TEXT_PRIMARY)
                )
                .width(Length::Fill)
                .align_x(Alignment::Center),
            )
            .padding([10, 16])
            .width(Length::Fill)
            .style(|_, s| theme::dialog_pill_btn(false, s))
            .on_press(Message::CloseModal),
            button(
                container(
                    text("Save")
                        .font(FONT_SEMIBOLD)
                        .size(13)
                        .color(Color::from_rgb(0.067, 0.067, 0.078)),
                )
                .width(Length::Fill)
                .align_x(Alignment::Center),
            )
            .padding([10, 16])
            .width(Length::Fill)
            .style(|_, s| theme::dialog_pill_btn(true, s))
            .on_press(Message::SavePlaylistEditor),
        ]
        .spacing(10),
    )
    .into()
}

fn view_delete_playlist_confirm<'a>(pl_name: &'a str) -> Element<'a, Message> {
    column![
        dialog_header(Icon::Delete, "Delete playlist?"),
        text(format!(
            "\"{pl_name}\" will be removed from your library and YouTube Music account. This cannot be undone."
        ))
        .font(FONT_REGULAR)
        .size(13)
        .color(TEXT_SECONDARY),
        row![
            button(
                container(
                    text("Cancel")
                        .font(FONT_MEDIUM)
                        .size(13)
                        .color(TEXT_PRIMARY)
                )
                .width(Length::Fill)
                .align_x(Alignment::Center),
            )
            .padding([10, 16])
            .width(Length::Fill)
            .style(|_, s| theme::dialog_pill_btn(false, s))
            .on_press(Message::CloseModal),
            button(
                container(
                    text("Delete")
                        .font(FONT_SEMIBOLD)
                        .size(13)
                        .color(Color::WHITE),
                )
                .width(Length::Fill)
                .align_x(Alignment::Center),
            )
            .padding([10, 16])
            .width(Length::Fill)
            .style(|_, s| theme::glass_pill_btn(true, Some(LIKE_RED), s))
            .on_press(Message::ConfirmDeletePlaylist(pl_name.to_string())),
        ]
        .spacing(10),
    ]
    .spacing(12)
    .width(Length::Fill)
    .into()
}

fn view_playlist_menu<'a>(app: &'a RecordLabsApp, pl_name: &'a str) -> Element<'a, Message> {
    let pl = app
        .library
        .snapshot()
        .playlists
        .iter()
        .find(|p| p.name == pl_name);
    let pinned = pl.is_some_and(|p| p.pinned);
    let has_custom_cover = pl.is_some_and(|p| p.custom_cover);
    let is_collab = pl.is_some_and(|p| p.collaborative);
    let has_browse_id = pl.is_some_and(|p| p.browse_id.is_some());
    let desc = pl.map(|p| p.description.clone()).unwrap_or_default();
    let privacy = pl
        .map(|p| p.privacy.clone())
        .unwrap_or_else(|| "PRIVATE".into());

    let mut col = column![
        dialog_header(Icon::LibraryMusic, pl_name),
        menu_action_row(
            Icon::Edit,
            "Edit details…".into(),
            TEXT_PRIMARY,
            Message::OpenModal(ActiveModal::PlaylistEditor {
                original_name: Some(pl_name.to_string()),
                name: pl_name.to_string(),
                description: desc,
                privacy,
                error: None,
            }),
        ),
        menu_action_row(
            Icon::Sparkles,
            "Change cover…".into(),
            TEXT_PRIMARY,
            Message::PickPlaylistCover(pl_name.to_string()),
        ),
    ]
    .spacing(4)
    .width(Length::Fill);

    if has_custom_cover && has_browse_id {
        col = col.push(menu_action_row(
            Icon::Close,
            "Remove custom cover".into(),
            TEXT_PRIMARY,
            Message::RemovePlaylistCover(pl_name.to_string()),
        ));
    }

    col = col
        .push(menu_action_row(
            Icon::PushPin,
            if pinned {
                "Unpin from sidebar"
            } else {
                "Pin to sidebar"
            }
            .into(),
            TEXT_PRIMARY,
            Message::TogglePlaylistPin(pl_name.to_string()),
        ))
        .push(menu_action_row(
            Icon::Share,
            "Share link".into(),
            TEXT_PRIMARY,
            Message::SharePlaylistLink(pl_name.to_string()),
        ))
        .push(menu_action_row(
            Icon::Group,
            if is_collab {
                "Copy invite link"
            } else {
                "Collaborate…"
            }
            .into(),
            TEXT_PRIMARY,
            Message::InvitePlaylistCollaborators(pl_name.to_string()),
        ));

    if is_collab && has_browse_id {
        col = col.push(menu_action_row(
            Icon::Close,
            "Stop collaborating".into(),
            TEXT_PRIMARY,
            Message::StopPlaylistCollaboration(pl_name.to_string()),
        ));
    }

    col.push(menu_action_row(
        Icon::SwapHoriz,
        "Export playlist…".into(),
        TEXT_PRIMARY,
        Message::OpenModal(ActiveModal::PlaylistMigration {
            tab: 1,
            input: String::new(),
            resolving: false,
            progress_done: 0,
            progress_total: 0,
            progress_status: String::new(),
            service: String::new(),
            parsed_name: pl_name.to_string(),
            matches: Vec::new(),
            status: None,
        }),
    ))
    .push(menu_action_row(
        Icon::Delete,
        "Delete playlist".into(),
        LIKE_RED,
        Message::RequestDeletePlaylist(pl_name.to_string()),
    ))
    .into()
}

fn view_collection_page_menu<'a>(
    app: &'a RecordLabsApp,
    browse_id: &'a str,
    title: &'a str,
    subtitle: &'a str,
    kind: &'a str,
    artwork_url: Option<&'a str>,
    tracks: &'a [Track],
) -> Element<'a, Message> {
    let saved = app.library.is_saved_collection(browse_id);
    let mut col = Column::new()
        .spacing(4)
        .width(Length::Fill)
        .push(dialog_header(Icon::Album, title));

    if !tracks.is_empty() {
        col = col
            .push(menu_action_row(
                Icon::QueueMusic,
                "Play next".into(),
                TEXT_PRIMARY,
                Message::EnqueueCollectionNext(tracks.to_vec()),
            ))
            .push(menu_action_row(
                Icon::PlaylistAdd,
                "Add to queue".into(),
                TEXT_PRIMARY,
                Message::EnqueueCollectionEnd(tracks.to_vec()),
            ))
            .push(menu_action_row(
                Icon::Radio,
                "Start radio".into(),
                TEXT_PRIMARY,
                Message::StartRadio(tracks[0].clone()),
            ))
            .push(menu_action_row(
                Icon::Shuffle,
                "Shuffle play".into(),
                TEXT_PRIMARY,
                Message::ShufflePlayTracks(tracks.to_vec()),
            ));
    }

    col = col
        .push(menu_action_row(
            if saved {
                Icon::FavoriteFilled
            } else {
                Icon::Favorite
            },
            if saved {
                "Remove from library"
            } else {
                "Save to library"
            }
            .into(),
            if saved { LIKE_RED } else { TEXT_PRIMARY },
            Message::ToggleSaveCollection {
                browse_id: browse_id.to_string(),
                title: title.to_string(),
                subtitle: subtitle.to_string(),
                kind: kind.to_string(),
                artwork_url: artwork_url.map(ToString::to_string),
            },
        ))
        .push(menu_action_row(
            Icon::Share,
            "Share".into(),
            TEXT_PRIMARY,
            Message::CopyCollectionLink {
                browse_id: browse_id.to_string(),
                kind: kind.to_string(),
            },
        ));

    col.into()
}

#[allow(clippy::too_many_arguments)]
fn view_playlist_migration<'a>(
    app: &'a RecordLabsApp,
    tab: u8,
    input: &'a str,
    resolving: bool,
    progress_done: usize,
    progress_total: usize,
    progress_status: &'a str,
    service: &'a str,
    parsed_name: &'a str,
    matches: &'a [MigrationMatchItem],
    status: Option<&'a str>,
) -> Element<'a, Message> {
    let active_tab_txt = Color::from_rgb(0.06, 0.06, 0.07);
    let inactive_tab_txt = Color::from_rgba(1.0, 1.0, 1.0, 0.80);
    let tabs = row![
        button(
            container(
                text("Import")
                    .font(FONT_SEMIBOLD)
                    .size(13)
                    .color(if tab == 0 {
                        active_tab_txt
                    } else {
                        inactive_tab_txt
                    }),
            )
            .width(Length::Fill)
            .align_x(Alignment::Center),
        )
        .padding([8, 12])
        .width(Length::Fill)
        .style(move |_, s| theme::chip_btn_style(tab == 0, s))
        .on_press(Message::MigrationTabChanged(0)),
        button(
            container(
                text("Export")
                    .font(FONT_SEMIBOLD)
                    .size(13)
                    .color(if tab == 1 {
                        active_tab_txt
                    } else {
                        inactive_tab_txt
                    }),
            )
            .width(Length::Fill)
            .align_x(Alignment::Center),
        )
        .padding([8, 12])
        .width(Length::Fill)
        .style(move |_, s| theme::chip_btn_style(tab == 1, s))
        .on_press(Message::MigrationTabChanged(1)),
    ]
    .spacing(8);

    let mut col = Column::new()
        .spacing(12)
        .width(Length::Fill)
        .push(dialog_header(Icon::SwapHoriz, "Playlist transfer"))
        .push(tabs);

    if tab == 0 {
        let ready_count = matches.iter().filter(|m| m.track.is_some()).count();
        col = col
            .push(
                text("Paste a Spotify, Apple Music, Deezer or YouTube link — or paste lines as 'Title - Artist'.")
                    .font(FONT_REGULAR)
                    .size(12)
                    .color(TEXT_SECONDARY),
            )
            .push(
                text_input("Playlist link or 'Title - Artist' per line…", input)
                    .font(FONT_REGULAR)
                    .size(13)
                    .padding(10)
                    .style(theme::glass_input_style)
                    .on_input(Message::MigrationInputChanged)
                    .on_submit(Message::ParseAndResolveMigration),
            );

        if resolving {
            let pct = if progress_total > 0 {
                (progress_done as f32 / progress_total as f32).clamp(0.0, 1.0)
            } else {
                0.0
            };
            col = col.push(
                column![
                    progress_bar(0.0..=1.0, pct).girth(6.0).style(|_| {
                        iced::widget::progress_bar::Style {
                            background: Background::Color(Color::from_rgba(1.0, 1.0, 1.0, 0.14)),
                            bar: Background::Color(BLUE_ACCENT),
                            border: Border {
                                radius: Radius::from(4.0),
                                ..Default::default()
                            },
                        }
                    }),
                    text(if progress_total > 0 {
                        format!("{progress_status} ({progress_done}/{progress_total})")
                    } else {
                        progress_status.to_string()
                    })
                    .font(FONT_MEDIUM)
                    .size(12)
                    .color(BLUE_ACCENT),
                ]
                .spacing(6),
            );
        } else if let Some(msg) = status {
            col = col.push(text(msg).font(FONT_MEDIUM).size(12).color(BLUE_ACCENT));
        }

        if !matches.is_empty() {
            let mut rows = Column::new().spacing(4);
            for m in matches {
                let (badge, col_txt, sub_txt) = if let Some(ref tr) = m.track {
                    (
                        Icon::CheckCircle,
                        SUCCESS_GREEN,
                        format!("{} · {}", tr.title, tr.artist),
                    )
                } else {
                    (
                        Icon::Close,
                        LIKE_RED,
                        format!("No match: {} — {}", m.source_title, m.source_artist),
                    )
                };
                rows = rows.push(
                    row![
                        icon_svg(badge, 14.0, col_txt),
                        text(sub_txt)
                            .font(FONT_REGULAR)
                            .size(12)
                            .color(if m.track.is_some() {
                                TEXT_PRIMARY
                            } else {
                                TEXT_TERTIARY
                            }),
                    ]
                    .spacing(8)
                    .align_y(Alignment::Center),
                );
            }
            col = col
                .push(row![
                    text(if service.is_empty() {
                        "Playlist name".into()
                    } else {
                        format!("From {service}")
                    })
                    .font(FONT_MEDIUM)
                    .size(12)
                    .color(TEXT_SECONDARY),
                ])
                .push(
                    text_input("Imported playlist name", parsed_name)
                        .font(FONT_REGULAR)
                        .size(13)
                        .padding(10)
                        .style(theme::glass_input_style)
                        .on_input(Message::MigrationNameChanged),
                )
                .push(
                    container(
                        container(super::views_browse::vertical_drag_scrollable_ex(
                            scrollable(rows).height(Length::Fill),
                            None,
                            0.0,
                        ))
                        .width(Length::Fill)
                        .height(Length::Fixed(180.0)),
                    )
                    .padding(10)
                    .width(Length::Fill)
                    .style(theme::card_style),
                );
        }

        let mut btns = Row::new().spacing(10).push(
            button(
                container(
                    text(if resolving {
                        "Matching…"
                    } else {
                        "Find tracks"
                    })
                    .font(FONT_MEDIUM)
                    .size(13)
                    .color(TEXT_PRIMARY),
                )
                .width(Length::Fill)
                .align_x(Alignment::Center),
            )
            .padding([10, 16])
            .width(Length::Fill)
            .style(|_, s| theme::dialog_pill_btn(false, s))
            .on_press_maybe((!resolving).then_some(Message::ParseAndResolveMigration)),
        );
        if ready_count > 0 && !resolving {
            btns = btns.push(
                button(
                    container(
                        text(format!("Save playlist ({ready_count})"))
                            .font(FONT_SEMIBOLD)
                            .size(13)
                            .color(Color::from_rgb(0.067, 0.067, 0.078)),
                    )
                    .width(Length::Fill)
                    .align_x(Alignment::Center),
                )
                .padding([10, 16])
                .width(Length::Fill)
                .style(|_, s| theme::dialog_pill_btn(true, s))
                .on_press(Message::SaveMigratedPlaylist),
            );
        }
        col = col.push(btns);
    } else {
        let playlists: Vec<_> = app
            .sorted_playlists()
            .into_iter()
            .filter(|p| !p.is_liked_music())
            .collect();
        if playlists.is_empty() {
            col = col.push(
                container(
                    text("No playlists to export yet.")
                        .font(FONT_REGULAR)
                        .size(13)
                        .color(TEXT_SECONDARY),
                )
                .padding(16)
                .width(Length::Fill)
                .style(theme::card_style),
            );
        } else {
            let mut list = Column::new().spacing(6);
            for pl in playlists {
                list = list.push(
                    container(
                        row![
                            column![
                                text(pl.name.clone())
                                    .font(FONT_SEMIBOLD)
                                    .size(13)
                                    .color(TEXT_PRIMARY),
                                text(format!("{} songs", pl.song_total()))
                                    .font(FONT_REGULAR)
                                    .size(11.5)
                                    .color(TEXT_SECONDARY),
                            ]
                            .spacing(2)
                            .width(Length::Fill),
                            button(
                                text("Copy list")
                                    .font(FONT_MEDIUM)
                                    .size(12)
                                    .color(TEXT_PRIMARY),
                            )
                            .padding([6, 12])
                            .style(|_, s| theme::dialog_pill_btn(false, s))
                            .on_press(Message::ExportPlaylistCopy(pl.name.clone())),
                            button(
                                text("CSV")
                                    .font(FONT_SEMIBOLD)
                                    .size(12)
                                    .color(Color::from_rgb(0.067, 0.067, 0.078)),
                            )
                            .padding([6, 12])
                            .style(|_, s| theme::dialog_pill_btn(true, s))
                            .on_press(Message::ExportPlaylistCsvSave(pl.name)),
                        ]
                        .spacing(8)
                        .align_y(Alignment::Center),
                    )
                    .padding([8, 12])
                    .width(Length::Fill)
                    .style(theme::card_style),
                );
            }
            col = col.push(
                container(super::views_browse::vertical_drag_scrollable_ex(
                    scrollable(list).height(Length::Fill),
                    None,
                    0.0,
                ))
                .width(Length::Fill)
                .height(Length::Fixed(280.0)),
            );
        }
    }

    col.into()
}

// ---------------------------------------------------------------------------
// 5. Details, Tempo/Pitch, Sleep Timer, Lyrics Modals & Last.fm Login
// ---------------------------------------------------------------------------

fn view_track_details<'a>(app: &'a RecordLabsApp, track: &'a Track) -> Element<'a, Message> {
    let kv = |k: &'a str, v: String| {
        row![
            text(k)
                .font(FONT_MEDIUM)
                .size(12)
                .color(TEXT_TERTIARY)
                .width(Length::Fixed(100.0)),
            text(v)
                .font(FONT_REGULAR)
                .size(13)
                .color(TEXT_PRIMARY)
                .width(Length::Fill),
        ]
        .spacing(10)
    };
    column![
        dialog_header(Icon::Info, "Song details"),
        kv("Title", track.title.clone()),
        kv("Artist", track.artist.clone()),
        kv(
            "Album",
            if track.album.is_empty() {
                "—".into()
            } else {
                track.album.clone()
            }
        ),
        kv("Video ID", track.id.clone()),
        kv("Duration", format_duration(track.duration_ms)),
        kv("Explicit", if track.explicit { "Yes" } else { "No" }.into()),
        kv("Source", app.current_source_label.clone()),
        kv(
            "Offline",
            if app.is_downloaded(&track.id) {
                "Saved"
            } else {
                "Streaming"
            }
            .into()
        ),
    ]
    .spacing(8)
    .width(Length::Fill)
    .into()
}

fn view_tempo_pitch_dialog(app: &RecordLabsApp) -> Element<'_, Message> {
    column![
        dialog_header(Icon::Speed, "Tempo & Pitch"),
        row![
            text("Playback tempo")
                .font(FONT_MEDIUM)
                .size(13)
                .color(TEXT_PRIMARY)
                .width(Length::Fill),
            text(format!("{:.2}x", app.playback.tempo))
                .font(FONT_BOLD)
                .size(13)
                .color(BLUE_ACCENT),
        ],
        slider(0.50..=2.00, app.playback.tempo, Message::TempoChanged)
            .step(0.05_f32)
            .style(theme::seek_slider_style),
        row![
            text("Pitch shift")
                .font(FONT_MEDIUM)
                .size(13)
                .color(TEXT_PRIMARY)
                .width(Length::Fill),
            text(format!("{:+} semitones", app.playback.pitch_semitones))
                .font(FONT_BOLD)
                .size(13)
                .color(BLUE_ACCENT),
        ],
        slider(
            -12..=12,
            app.playback.pitch_semitones,
            Message::PitchChanged
        )
        .step(1)
        .style(theme::seek_slider_style),
        row![
            Space::new().width(Length::Fill).height(1),
            button(text("Reset 1.0x / 0 st").font(FONT_MEDIUM).size(13))
                .padding([8, 16])
                .style(|_, s| theme::chip_btn_style(false, s))
                .on_press(Message::ResetTempoPitch),
        ],
    ]
    .spacing(10)
    .width(Length::Fill)
    .into()
}

fn view_sleep_timer_dialog(app: &RecordLabsApp) -> Element<'_, Message> {
    let presets = [5_i64, 15, 30, 45, 60];
    let mut row1 = Row::new().spacing(8);
    for mins in presets {
        row1 = row1.push(
            button(text(format!("{mins}m")).font(FONT_SEMIBOLD).size(13))
                .padding([8, 14])
                .style(|_, s| theme::chip_btn_style(false, s))
                .on_press(Message::SetSleepTimerMinutes(Some(mins))),
        );
    }
    let active_desc = if app.sleep_timer_end_of_track {
        "Active: Pause after current track".into()
    } else if let Some(until) = app.sleep_timer_until_ms {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as i64);
        let rem_min = ((until - now).max(0) / 60_000) + 1;
        format!("Active: ~{rem_min} min remaining")
    } else {
        "Off".into()
    };

    column![
        dialog_header(Icon::SleepTimer, "Sleep timer"),
        text(active_desc)
            .font(FONT_REGULAR)
            .size(13)
            .color(TEXT_SECONDARY),
        row1,
        row![
            button(text("End of track").font(FONT_MEDIUM).size(13))
                .padding([8, 16])
                .style(move |_, s| theme::chip_btn_style(app.sleep_timer_end_of_track, s))
                .on_press(Message::SetSleepTimerEndOfTrack),
            button(text("Turn off").font(FONT_MEDIUM).size(13))
                .padding([8, 16])
                .style(|_, s| theme::chip_btn_style(false, s))
                .on_press(Message::SetSleepTimerMinutes(None)),
        ]
        .spacing(8),
    ]
    .spacing(12)
    .width(Length::Fill)
    .into()
}

fn view_lyrics_offset_dialog(app: &RecordLabsApp) -> Element<'_, Message> {
    let offset = app.current_lyrics_offset_ms();
    let status = if offset > 0 {
        format!("Lyrics delayed by {offset} ms")
    } else if offset < 0 {
        format!("Lyrics advanced by {} ms", -offset)
    } else {
        "Lyrics follows the original timestamp".to_string()
    };
    column![
        dialog_header(Icon::Timer, "Lyrics offset"),
        text(status).font(FONT_MEDIUM).size(13).color(BLUE_ACCENT),
        slider(
            -5_000.0_f32..=5_000.0_f32,
            (offset as f32).clamp(-5_000.0, 5_000.0),
            |v| Message::SetLyricsOffsetMs(((v / 50.0).round() as i64) * 50),
        )
        .step(50.0_f32)
        .style(theme::seek_slider_style),
        row![
            text("Advance (-5s)")
                .font(FONT_REGULAR)
                .size(11.5)
                .color(TEXT_SECONDARY)
                .width(Length::Fill),
            button(text("Reset").font(FONT_SEMIBOLD).size(12))
                .padding([6, 14])
                .style(move |_, s| theme::chip_btn_style(offset == 0, s))
                .on_press(Message::ResetLyricsOffset),
            Space::new().width(Length::Fill).height(1),
            text("Delay (+5s)")
                .font(FONT_REGULAR)
                .size(11.5)
                .color(TEXT_SECONDARY),
        ]
        .align_y(Alignment::Center),
        row![
            text_input("Custom offset (ms)", &app.lyrics_offset_input)
                .font(FONT_REGULAR)
                .size(13)
                .padding(8)
                .width(Length::Fill)
                .style(theme::glass_input_style)
                .on_input(Message::LyricsOffsetInputChanged)
                .on_submit(Message::CommitLyricsOffsetInput),
            text("ms")
                .font(FONT_MEDIUM)
                .size(12.5)
                .color(TEXT_SECONDARY),
            button(text("Apply").font(FONT_SEMIBOLD).size(12.5))
                .padding([8, 16])
                .style(|_, s| theme::glass_pill_btn(true, None, s))
                .on_press(Message::CommitLyricsOffsetInput),
        ]
        .spacing(8)
        .align_y(Alignment::Center),
    ]
    .spacing(12)
    .width(Length::Fill)
    .into()
}

fn lyrics_provider_display_label(provider: &str) -> &str {
    if provider.eq_ignore_ascii_case("YouTube Music") {
        "the music service"
    } else {
        provider
    }
}

fn candidate_is_synced(lyrics: &str) -> bool {
    lyrics.lines().any(|l| {
        let t = l.trim_start();
        t.starts_with('[') && t.len() >= 6 && t.as_bytes()[3] == b':'
    })
}

fn view_lyrics_search_dialog<'a>(
    title: &'a str,
    artist: &'a str,
    show_results: bool,
    loading: bool,
    candidates: &'a [rl_lyrics::providers::LyricsCandidate],
    expanded_idx: Option<usize>,
) -> Element<'a, Message> {
    if !show_results {
        return Column::new()
            .spacing(12)
            .width(Length::Fill)
            .push(dialog_header(Icon::Search, "Search lyrics"))
            .push(
                text("Title")
                    .font(FONT_MEDIUM)
                    .size(12)
                    .color(TEXT_SECONDARY),
            )
            .push(
                text_input("Song title", title)
                    .font(FONT_REGULAR)
                    .size(13.5)
                    .padding(10)
                    .width(Length::Fill)
                    .style(theme::glass_input_style)
                    .on_input(Message::LyricsSearchTitleChanged)
                    .on_submit(Message::SubmitLyricsSearch),
            )
            .push(
                text("Artist")
                    .font(FONT_MEDIUM)
                    .size(12)
                    .color(TEXT_SECONDARY),
            )
            .push(
                text_input("Artist name", artist)
                    .font(FONT_REGULAR)
                    .size(13.5)
                    .padding(10)
                    .width(Length::Fill)
                    .style(theme::glass_input_style)
                    .on_input(Message::LyricsSearchArtistChanged)
                    .on_submit(Message::SubmitLyricsSearch),
            )
            .push(
                row![
                    Space::new().width(Length::Fill).height(1),
                    button(
                        text("Cancel")
                            .font(FONT_MEDIUM)
                            .size(13)
                            .color(TEXT_PRIMARY),
                    )
                    .padding([9, 16])
                    .style(|_, s| theme::dialog_pill_btn(false, s))
                    .on_press(Message::CloseModal),
                    button(
                        text("Search")
                            .font(FONT_SEMIBOLD)
                            .size(13)
                            .color(Color::from_rgb(0.067, 0.067, 0.078)),
                    )
                    .padding([9, 18])
                    .style(|_, s| theme::dialog_pill_btn(true, s))
                    .on_press(Message::SubmitLyricsSearch),
                ]
                .spacing(10),
            )
            .into();
    }

    let count_text = if loading {
        "Searching all providers…".to_string()
    } else {
        format!("{} found", candidates.len())
    };
    let header_bar = row![
        button(icon_svg(Icon::ArrowBack, 16.0, TEXT_PRIMARY))
            .padding(6)
            .style(|_, s| theme::icon_btn_style(s))
            .on_press(Message::LyricsSearchBackToForm),
        column![
            text("Available lyrics")
                .font(FONT_BOLD)
                .size(17)
                .color(TEXT_PRIMARY),
            text(count_text)
                .font(FONT_REGULAR)
                .size(12)
                .color(TEXT_SECONDARY),
        ]
        .spacing(1)
        .width(Length::Fill),
        button(icon_svg(
            Icon::Refresh,
            16.0,
            if loading { TEXT_TERTIARY } else { TEXT_PRIMARY },
        ))
        .padding(6)
        .style(|_, s| theme::icon_btn_style(s))
        .on_press(Message::RefreshLyricsSearch),
        button(icon_svg(Icon::Close, 17.0, TEXT_SECONDARY))
            .padding(6)
            .style(|_, s| theme::icon_btn_style(s))
            .on_press(Message::CloseModal),
    ]
    .spacing(8)
    .align_y(Alignment::Center);

    let mut list = Column::new().spacing(8).width(Length::Fill);
    if loading {
        list = list.push(
            container(
                text("Querying LRC.RED, Paxsenix, BetterLyrics, Musixmatch, KuGou, LRCLIB & the music service…")
                    .font(FONT_REGULAR)
                    .size(12.5)
                    .color(TEXT_SECONDARY),
            )
            .padding([16, 4]),
        );
    } else if candidates.is_empty() {
        list = list.push(
            container(
                text("No lyrics matched this query. Go back to refine title or artist.")
                    .font(FONT_REGULAR)
                    .size(12.5)
                    .color(TEXT_SECONDARY),
            )
            .padding([16, 4]),
        );
    } else {
        for (idx, cand) in candidates.iter().enumerate() {
            let expanded = expanded_idx == Some(idx);
            let max_lines = if expanded { 160 } else { 4 };
            let preview: String = cand
                .lyrics
                .lines()
                .map(str::trim)
                .filter(|l| !l.is_empty())
                .take(max_lines)
                .collect::<Vec<_>>()
                .join("\n");
            let synced_tag = if candidate_is_synced(&cand.lyrics) {
                " · Synced"
            } else {
                ""
            };
            let label = format!(
                "{}{synced_tag}",
                lyrics_provider_display_label(&cand.provider)
            );

            let card = container(
                column![
                    row![
                        text(label)
                            .font(FONT_BOLD)
                            .size(13)
                            .color(BLUE_ACCENT)
                            .width(Length::Fill),
                        button(
                            text(if expanded { "Collapse" } else { "Preview" })
                                .font(FONT_MEDIUM)
                                .size(11.5)
                                .color(TEXT_SECONDARY),
                        )
                        .padding([4, 8])
                        .style(|_, s| theme::icon_btn_style(s))
                        .on_press(Message::ToggleLyricsCandidateExpand(idx)),
                        button(
                            text("Use these lyrics")
                                .font(FONT_SEMIBOLD)
                                .size(12)
                                .color(Color::from_rgb(0.067, 0.067, 0.078)),
                        )
                        .padding([5, 12])
                        .style(|_, s| theme::dialog_pill_btn(true, s))
                        .on_press(Message::SelectLyricsCandidate(cand.clone())),
                    ]
                    .spacing(6)
                    .align_y(Alignment::Center),
                    text(preview)
                        .font(FONT_REGULAR)
                        .size(12)
                        .color(TEXT_PRIMARY),
                ]
                .spacing(6),
            )
            .padding(10)
            .width(Length::Fill)
            .style(theme::card_style);

            list = list.push(card);
        }
    }

    Column::new()
        .spacing(10)
        .width(Length::Fill)
        .push(header_bar)
        .push(
            container(super::views_browse::vertical_drag_scrollable_ex(
                scrollable(list)
                    .height(Length::Fill)
                    .direction(theme::page_scrollbar_direction())
                    .style(theme::page_scrollbar_style),
                None,
                0.0,
            ))
            .width(Length::Fill)
            .height(Length::Fixed(320.0)),
        )
        .into()
}

fn view_lyrics_edit_dialog(draft: &str) -> Element<'_, Message> {
    column![
        dialog_header(Icon::Edit, "Custom lyrics"),
        text_input("Paste LRC or plain lyrics…", draft)
            .font(FONT_REGULAR)
            .size(13)
            .padding(10)
            .style(theme::glass_input_style)
            .on_input(Message::LyricsEditDraftChanged),
        row![
            button(
                container(
                    text("Revert auto")
                        .font(FONT_MEDIUM)
                        .size(13)
                        .color(TEXT_PRIMARY),
                )
                .width(Length::Fill)
                .align_x(Alignment::Center),
            )
            .padding([10, 14])
            .width(Length::Fill)
            .style(|_, s| theme::dialog_pill_btn(false, s))
            .on_press(Message::RevertAutoLyrics),
            button(
                container(
                    text("Apply")
                        .font(FONT_SEMIBOLD)
                        .size(13)
                        .color(Color::from_rgb(0.067, 0.067, 0.078)),
                )
                .width(Length::Fill)
                .align_x(Alignment::Center),
            )
            .padding([10, 18])
            .width(Length::Fill)
            .style(|_, s| theme::dialog_pill_btn(true, s))
            .on_press(Message::SaveCustomLyrics),
        ]
        .spacing(10),
    ]
    .spacing(12)
    .width(Length::Fill)
    .into()
}

fn view_lyrics_language_dialog(app: &RecordLabsApp) -> Element<'_, Message> {
    let mut list = Column::new().spacing(4).width(Length::Fill);
    for (code, label) in LYRICS_TRANSLATION_LANGUAGES {
        let active = app.lyrics_target_lang.eq_ignore_ascii_case(code);
        list = list.push(menu_action_row(
            if active { Icon::Check } else { Icon::Translate },
            label.to_string(),
            if active { BLUE_ACCENT } else { TEXT_PRIMARY },
            Message::SetLyricsTargetLanguage(code.to_string()),
        ));
    }
    column![
        dialog_header(Icon::Translate, "Translate into"),
        container(super::views_browse::vertical_drag_scrollable_ex(
            scrollable(list).height(Length::Fill),
            None,
            0.0,
        ))
        .width(Length::Fill)
        .height(Length::Fixed(420.0)),
    ]
    .spacing(6)
    .width(Length::Fill)
    .into()
}

fn view_translate_provider_menu(app: &RecordLabsApp) -> Element<'_, Message> {
    let accent = app.effective_accent();
    let active_norm = rl_lyrics::translate::normalize_provider(&app.lyrics_translation_provider);
    let mut col = Column::new().spacing(2).width(Length::Fill);
    for (idx, (id, _, _)) in LYRICS_TRANSLATION_PROVIDERS.iter().enumerate() {
        let active = app.lyrics_translate_enabled && active_norm.eq_ignore_ascii_case(id);
        let label = if *id == rl_lyrics::translate::PROVIDER_GENIUS {
            "Genius"
        } else {
            "Google Translate"
        };
        if idx > 0 {
            col = col.push(menu_hairline());
        }
        col = col.push(ios_menu_row(
            label.to_string(),
            None,
            if active { Icon::Check } else { Icon::Translate },
            if active { accent } else { TEXT_SECONDARY },
            Message::SelectLandscapeLyricsTranslation(Some((*id).to_string())),
        ));
    }
    if app.lyrics_translate_enabled {
        col = col.push(menu_hairline()).push(ios_menu_row(
            "Turn off translation".to_string(),
            None,
            Icon::Close,
            TEXT_SECONDARY,
            Message::SelectLandscapeLyricsTranslation(None),
        ));
    }
    col.into()
}

fn view_lyrics_provider_menu(app: &RecordLabsApp) -> Element<'_, Message> {
    let accent = app.effective_accent();
    let current_prov = app
        .lyrics_result
        .as_ref()
        .map(|r| r.provider.trim())
        .unwrap_or("");
    let has_override = app
        .current_track
        .as_ref()
        .is_some_and(|t| app.custom_lyrics_by_track.contains_key(&t.id));

    let mut col = Column::new().spacing(2).width(Length::Fill);
    col = col.push(
        container(
            text("Lyrics provider")
                .font(FONT_SEMIBOLD)
                .size(12)
                .color(TEXT_SECONDARY),
        )
        .padding([4, 10]),
    );
    for (idx, prov) in rl_store::prefs::ALL_LYRICS_PROVIDERS.iter().enumerate() {
        if idx > 0 {
            col = col.push(menu_hairline());
        }
        let active = !current_prov.is_empty() && current_prov.eq_ignore_ascii_case(prov);
        col = col.push(ios_menu_row(
            (*prov).to_string(),
            None,
            if active { Icon::Check } else { Icon::Lyrics },
            if active { accent } else { TEXT_SECONDARY },
            Message::FetchLyricsFromProvider((*prov).to_string()),
        ));
    }
    col = col.push(menu_gap());
    if has_override {
        col = col
            .push(ios_menu_row(
                "Auto (default order)".to_string(),
                None,
                Icon::Refresh,
                TEXT_SECONDARY,
                Message::ResetTrackLyricsProvider,
            ))
            .push(menu_hairline());
    }
    col = col.push(ios_menu_row(
        "Search lyrics…".to_string(),
        None,
        Icon::Search,
        TEXT_SECONDARY,
        Message::OpenModal(ActiveModal::LyricsSearch {
            title: app
                .lyrics_source_track
                .as_ref()
                .or(app.current_track.as_ref())
                .map(|t| t.title.clone())
                .unwrap_or_default(),
            artist: app
                .lyrics_source_track
                .as_ref()
                .or(app.current_track.as_ref())
                .map(|t| t.artist.clone())
                .unwrap_or_default(),
            show_results: false,
            loading: false,
            candidates: Vec::new(),
            expanded_idx: None,
        }),
    ));
    col.into()
}

fn view_lyrics_translation_provider_dialog(app: &RecordLabsApp) -> Element<'_, Message> {
    let active_norm = rl_lyrics::translate::normalize_provider(&app.lyrics_translation_provider);
    let mut list = Column::new().spacing(6).width(Length::Fill);
    for (id, label, desc) in LYRICS_TRANSLATION_PROVIDERS {
        let active = active_norm.eq_ignore_ascii_case(id);
        let row_body = container(
            row![
                icon_svg(
                    if active { Icon::Check } else { Icon::Translate },
                    18.0,
                    if active { BLUE_ACCENT } else { TEXT_SECONDARY },
                ),
                column![
                    text(label).font(FONT_SEMIBOLD).size(14).color(if active {
                        BLUE_ACCENT
                    } else {
                        TEXT_PRIMARY
                    }),
                    text(desc).font(FONT_REGULAR).size(12).color(TEXT_SECONDARY),
                ]
                .spacing(2)
                .width(Length::Fill),
            ]
            .spacing(12)
            .align_y(Alignment::Center)
            .width(Length::Fill),
        )
        .padding([10, 12])
        .width(Length::Fill);
        list = list.push(
            button(row_body)
                .padding(0)
                .width(Length::Fill)
                .style(|_, s| theme::row_btn_style(false, s))
                .on_press(Message::SetLyricsTranslationProvider(id.to_string())),
        );
    }
    column![dialog_header(Icon::Translate, "Translation provider"), list,]
        .spacing(8)
        .width(Length::Fill)
        .into()
}

fn view_region_picker_dialog(app: &RecordLabsApp) -> Element<'_, Message> {
    let mut list = Column::new().spacing(4).width(Length::Fill);
    for (code, label) in content_region_options() {
        let active = app.content_region.eq_ignore_ascii_case(code);
        list = list.push(menu_action_row(
            if active { Icon::Check } else { Icon::Info },
            label,
            if active { BLUE_ACCENT } else { TEXT_PRIMARY },
            Message::SetRegion(code.to_string()),
        ));
    }
    column![
        dialog_header(Icon::Info, "Country or region"),
        container(super::views_browse::vertical_drag_scrollable_ex(
            scrollable(list).height(Length::Fill),
            None,
            0.0,
        ))
        .width(Length::Fill)
        .height(Length::Fixed(420.0)),
    ]
    .spacing(6)
    .width(Length::Fill)
    .into()
}

fn view_confirm_dialog<'a>(kind: ConfirmKind) -> Element<'a, Message> {
    column![
        text(kind.title())
            .font(FONT_BOLD)
            .size(18)
            .color(TEXT_PRIMARY),
        text(kind.text())
            .font(FONT_REGULAR)
            .size(13)
            .color(TEXT_SECONDARY),
        row![
            Space::new().width(Length::Fill),
            button(
                text("Cancel")
                    .font(FONT_SEMIBOLD)
                    .size(13)
                    .color(TEXT_PRIMARY)
            )
            .padding([9, 18])
            .style(|_, s| theme::glass_pill_btn(false, None, s))
            .on_press(Message::CloseModal),
            button(
                text(kind.label())
                    .font(FONT_SEMIBOLD)
                    .size(13)
                    .color(Color::WHITE)
            )
            .padding([9, 18])
            .style(|_, s| theme::glass_pill_btn(true, Some(LIKE_RED), s))
            .on_press(Message::ConfirmAction(kind)),
        ]
        .spacing(10)
        .align_y(Alignment::Center),
    ]
    .spacing(12)
    .width(Length::Fill)
    .into()
}

fn view_open_source_licenses_dialog<'a>() -> Element<'a, Message> {
    let mut list = Column::new().spacing(2).width(Length::Fill);
    for (name, license) in OPEN_SOURCE_LICENSES {
        list = list.push(
            container(
                column![
                    text(name).font(FONT_MEDIUM).size(14).color(TEXT_PRIMARY),
                    text(license)
                        .font(FONT_REGULAR)
                        .size(12)
                        .color(TEXT_SECONDARY),
                ]
                .spacing(2),
            )
            .padding([8, 12])
            .width(Length::Fill),
        );
    }
    column![
        dialog_header(Icon::Info, "Open-source licenses"),
        container(super::views_browse::vertical_drag_scrollable_ex(
            scrollable(list).height(Length::Fill),
            None,
            0.0,
        ))
        .width(Length::Fill)
        .height(Length::Fixed(420.0)),
    ]
    .spacing(6)
    .width(Length::Fill)
    .into()
}

fn view_lastfm_login_dialog<'a>(
    api_key: &'a str,
    api_secret: &'a str,
    username: &'a str,
    password: &'a str,
    submitting: bool,
    error: Option<&'a str>,
) -> Element<'a, Message> {
    let mut col = Column::new()
        .spacing(10)
        .width(Length::Fill)
        .push(dialog_header(Icon::Link, "Connect Last.fm"))
        .push(
            text("Enter your free Last.fm API credentials and account login (last.fm/api/account/create).")
                .font(FONT_REGULAR)
                .size(12)
                .color(TEXT_SECONDARY),
        )
        .push(
            text_input("API Key", api_key)
                .font(FONT_REGULAR)
                .size(13)
                .padding(10)
                .style(theme::glass_input_style)
                .on_input(|v| Message::UpdateLastFmLoginField {
                    api_key: Some(v),
                    api_secret: None,
                    username: None,
                    password: None,
                }),
        )
        .push(
            text_input("Shared Secret", api_secret)
                .secure(true)
                .font(FONT_REGULAR)
                .size(13)
                .padding(10)
                .style(theme::glass_input_style)
                .on_input(|v| Message::UpdateLastFmLoginField {
                    api_key: None,
                    api_secret: Some(v),
                    username: None,
                    password: None,
                }),
        )
        .push(
            text_input("Last.fm username", username)
                .font(FONT_REGULAR)
                .size(13)
                .padding(10)
                .style(theme::glass_input_style)
                .on_input(|v| Message::UpdateLastFmLoginField {
                    api_key: None,
                    api_secret: None,
                    username: Some(v),
                    password: None,
                }),
        )
        .push(
            text_input("Password", password)
                .secure(true)
                .font(FONT_REGULAR)
                .size(13)
                .padding(10)
                .style(theme::glass_input_style)
                .on_input(|v| Message::UpdateLastFmLoginField {
                    api_key: None,
                    api_secret: None,
                    username: None,
                    password: Some(v),
                })
                .on_submit(Message::SubmitLastFmSignIn),
        )
        .push(
            text("Your password is only used to sign in and is not saved.")
                .font(FONT_REGULAR)
                .size(11)
                .color(TEXT_TERTIARY),
        );

    if let Some(err) = error {
        col = col.push(text(err).font(FONT_MEDIUM).size(12).color(LIKE_RED));
    }

    let can_submit = !submitting
        && !api_key.trim().is_empty()
        && !api_secret.trim().is_empty()
        && !username.trim().is_empty()
        && !password.is_empty();

    let mut cancel_btn = button(
        container(
            text("Cancel")
                .font(FONT_MEDIUM)
                .size(13)
                .color(TEXT_PRIMARY),
        )
        .width(Length::Fill)
        .align_x(Alignment::Center),
    )
    .padding([10, 16])
    .width(Length::Fill)
    .style(|_, s| theme::dialog_pill_btn(false, s));
    if !submitting {
        cancel_btn = cancel_btn.on_press(Message::CloseModal);
    }

    let mut sign_in_btn = button(
        container(
            text(if submitting {
                "Signing in…"
            } else {
                "Sign in"
            })
            .font(FONT_SEMIBOLD)
            .size(13)
            .color(if can_submit {
                Color::from_rgb(0.067, 0.067, 0.078)
            } else {
                TEXT_TERTIARY
            }),
        )
        .width(Length::Fill)
        .align_x(Alignment::Center),
    )
    .padding([10, 16])
    .width(Length::Fill)
    .style(move |_, s| theme::dialog_pill_btn(can_submit, s));
    if can_submit {
        sign_in_btn = sign_in_btn.on_press(Message::SubmitLastFmSignIn);
    }

    col.push(row![cancel_btn, sign_in_btn].spacing(10)).into()
}

fn view_discord_template_editor_dialog<'a>(
    is_details: bool,
    draft: &'a str,
) -> Element<'a, Message> {
    let title = if is_details {
        "Details line"
    } else {
        "State line"
    };
    let placeholders: &[(&str, &str)] = &[
        ("{song.name}", "Song"),
        ("{artist.name}", "Artist"),
        ("{album.name}", "Album"),
        ("{song.duration}", "Duration"),
        ("{app.name}", "App"),
    ];
    let mut chips = Row::new().spacing(6);
    for (token, label) in placeholders {
        chips = chips.push(
            button(
                text(format!("{label} {token}"))
                    .font(FONT_MEDIUM)
                    .size(11)
                    .color(TEXT_PRIMARY),
            )
            .padding([5, 9])
            .style(|_, s| theme::glass_pill_btn(false, None, s))
            .on_press(Message::InsertDiscordPlaceholder(token)),
        );
    }

    column![
        dialog_header(Icon::Tune, title),
        text("Tap a placeholder below to insert it into the template.")
            .font(FONT_REGULAR)
            .size(12)
            .color(TEXT_SECONDARY),
        text_input("Template", draft)
            .font(FONT_REGULAR)
            .size(13)
            .padding(10)
            .style(theme::glass_input_style)
            .on_input(Message::DiscordTemplateDraftChanged)
            .on_submit(Message::SaveDiscordTemplate),
        horizontal_drag_scrollable(chips),
        row![
            button(text("Reset").font(FONT_MEDIUM).size(12).color(BLUE_ACCENT),)
                .padding([8, 12])
                .style(|_, s| theme::dialog_pill_btn(false, s))
                .on_press(Message::ResetDiscordTemplate),
            Space::new().width(Length::Fill),
            button(
                text("Cancel")
                    .font(FONT_MEDIUM)
                    .size(12)
                    .color(TEXT_PRIMARY),
            )
            .padding([8, 14])
            .style(|_, s| theme::dialog_pill_btn(false, s))
            .on_press(Message::CloseModal),
            button(
                text("Save")
                    .font(FONT_SEMIBOLD)
                    .size(12)
                    .color(Color::from_rgb(0.067, 0.067, 0.078)),
            )
            .padding([8, 16])
            .style(|_, s| theme::dialog_pill_btn(true, s))
            .on_press(Message::SaveDiscordTemplate),
        ]
        .spacing(8)
        .align_y(Alignment::Center),
    ]
    .spacing(12)
    .width(Length::Fill)
    .into()
}

fn view_listen_blocked_users_dialog<'a>(app: &'a RecordLabsApp) -> Element<'a, Message> {
    let mut body = Column::new().spacing(8).width(Length::Fill);
    if app.listen_blocked_users.is_empty() {
        body = body.push(
            text("No blocked listeners.")
                .font(FONT_REGULAR)
                .size(13)
                .color(TEXT_SECONDARY),
        );
    } else {
        for user in &app.listen_blocked_users {
            body = body.push(
                container(
                    row![
                        text(user)
                            .font(FONT_MEDIUM)
                            .size(13)
                            .color(TEXT_PRIMARY)
                            .width(Length::Fill),
                        button(
                            text("Unblock")
                                .font(FONT_SEMIBOLD)
                                .size(12)
                                .color(BLUE_ACCENT),
                        )
                        .padding([6, 12])
                        .style(|_, s| theme::glass_pill_btn(false, None, s))
                        .on_press(Message::ListenUnblockUser(user.clone())),
                    ]
                    .align_y(Alignment::Center),
                )
                .padding([8, 12])
                .style(theme::card_style),
            );
        }
    }

    column![
        dialog_header(Icon::Close, "Blocked users"),
        container(super::views_browse::vertical_drag_scrollable_ex(
            scrollable(body).height(Length::Fill),
            None,
            0.0,
        ))
        .width(Length::Fill)
        .height(Length::Fixed(260.0)),
        row![
            Space::new().width(Length::Fill),
            button(
                text("Done")
                    .font(FONT_SEMIBOLD)
                    .size(13)
                    .color(Color::from_rgb(0.067, 0.067, 0.078)),
            )
            .padding([8, 18])
            .style(|_, s| theme::dialog_pill_btn(true, s))
            .on_press(Message::CloseModal),
        ],
    ]
    .spacing(12)
    .width(Length::Fill)
    .into()
}

fn view_recap_export_picker_dialog<'a>(
    app: &'a RecordLabsApp,
    target: RecapExportTarget,
    format: RecapCardFormat,
    theme_idx: usize,
) -> Element<'a, Message> {
    let compact_modal = app.window_size.width < 580.0;
    let is_square = format == RecapCardFormat::Square1x1;

    let mut targets = Vec::with_capacity(RECAP_STORY_SLIDE_COUNT + 1);
    targets.push(RecapExportTarget::CompleteSummary);
    for idx in 0..RECAP_STORY_SLIDE_COUNT {
        targets.push(RecapExportTarget::StorySlide(idx));
    }

    let cur_pos = targets.iter().position(|t| *t == target).unwrap_or(0);
    let prev_target = targets[(cur_pos + targets.len() - 1) % targets.len()];
    let next_target = targets[(cur_pos + 1) % targets.len()];

    let selected_subtitle = match target {
        RecapExportTarget::CompleteSummary => {
            "All-in-One Poster • Top Songs, Artists, Albums, Time, MBTI & Vibe".to_string()
        }
        RecapExportTarget::StorySlide(i) => {
            let idx = i.min(STORY_SLIDE_NAMES.len() - 1);
            format!(
                "Page {:02} / {} — {}",
                idx + 1,
                RECAP_STORY_SLIDE_COUNT,
                STORY_SLIDE_NAMES[idx]
            )
        }
    };

    let mut strip = Row::new().spacing(14).align_y(Alignment::Center);
    for t in targets {
        strip = strip.push(view_recap_export_preview_card(
            app,
            t,
            t == target,
            is_square,
            theme_idx,
        ));
    }

    let prev_arrow = button(
        container(icon_svg(Icon::ChevronLeft, 22.0, Color::WHITE))
            .width(Length::Fixed(34.0))
            .height(Length::Fixed(48.0))
            .align_x(Alignment::Center)
            .align_y(Alignment::Center),
    )
    .padding(0)
    .style(|_, st| theme::glass_pill_btn(false, None, st))
    .on_press(Message::SetRecapExportTarget(prev_target));

    let next_arrow = button(
        container(icon_svg(Icon::ChevronRight, 22.0, Color::WHITE))
            .width(Length::Fixed(34.0))
            .height(Length::Fixed(48.0))
            .align_x(Alignment::Center)
            .align_y(Alignment::Center),
    )
    .padding(0)
    .style(|_, st| theme::glass_pill_btn(false, None, st))
    .on_press(Message::SetRecapExportTarget(next_target));

    let carousel = row![
        prev_arrow,
        container(horizontal_drag_scrollable(strip))
            .width(Length::Fill)
            .clip(true),
        next_arrow,
    ]
    .spacing(8)
    .width(Length::Fill)
    .align_y(Alignment::Center);

    let format_row = row![
        text("Format")
            .font(FONT_SEMIBOLD)
            .size(12)
            .color(TEXT_SECONDARY)
            .width(Length::Fixed(52.0)),
        button(text("Story (9:16)").font(FONT_SEMIBOLD).size(12).color(
            if format == RecapCardFormat::Story9x16 {
                Color::from_rgb(0.06, 0.06, 0.08)
            } else {
                TEXT_PRIMARY
            }
        ),)
        .padding([6, 12])
        .style(move |_, st| theme::dialog_pill_btn(format == RecapCardFormat::Story9x16, st))
        .on_press(Message::SetRecapExportFormat(RecapCardFormat::Story9x16)),
        button(text("Square (1:1)").font(FONT_SEMIBOLD).size(12).color(
            if format == RecapCardFormat::Square1x1 {
                Color::from_rgb(0.06, 0.06, 0.08)
            } else {
                TEXT_PRIMARY
            }
        ),)
        .padding([6, 12])
        .style(move |_, st| theme::dialog_pill_btn(format == RecapCardFormat::Square1x1, st))
        .on_press(Message::SetRecapExportFormat(RecapCardFormat::Square1x1)),
    ]
    .spacing(8)
    .align_y(Alignment::Center);

    let is_poster = target == RecapExportTarget::CompleteSummary;
    let mut theme_row = Row::new().spacing(8).align_y(Alignment::Center).push(
        text(if is_poster { "Poster" } else { "Mood" })
            .font(FONT_SEMIBOLD)
            .size(12)
            .color(TEXT_SECONDARY)
            .width(Length::Fixed(52.0)),
    );
    for (idx, name) in CARD_THEME_NAMES.iter().enumerate() {
        let dot = card_theme_dot(idx);
        let active = theme_idx % CARD_THEME_NAMES.len() == idx;
        theme_row = theme_row.push(
            button(
                row![
                    container(Space::new().width(10).height(10)).style(move |_| container::Style {
                        background: Some(Background::Color(dot)),
                        border: Border {
                            radius: Radius::from(999.0),
                            ..Default::default()
                        },
                        ..Default::default()
                    }),
                    if !compact_modal {
                        Element::from(text(*name).font(FONT_MEDIUM).size(11.5).color(TEXT_PRIMARY))
                    } else {
                        Element::from(Space::new().width(0).height(0))
                    },
                ]
                .spacing(6)
                .align_y(Alignment::Center),
            )
            .padding([6, 10])
            .style(move |_, st| theme::glass_pill_btn(active, Some(dot), st))
            .on_press(Message::SetRecapExportTheme(idx)),
        );
    }
    if !is_poster && !compact_modal {
        theme_row = theme_row.push(
            text("Story slides keep their own Cosmic theme")
                .font(FONT_REGULAR)
                .size(11.0)
                .color(TEXT_TERTIARY),
        );
    }

    column![
        dialog_header(Icon::Share, "Share & Export Recap"),
        row![
            text(selected_subtitle)
                .font(FONT_SEMIBOLD)
                .size(12.5)
                .color(TEXT_PRIMARY)
                .width(Length::Fill),
            text("Drag or click a preview card")
                .font(FONT_REGULAR)
                .size(11.5)
                .color(TEXT_TERTIARY),
        ]
        .spacing(8)
        .align_y(Alignment::Center),
        carousel,
        format_row,
        theme_row.wrap(),
        row![
            Space::new().width(Length::Fill),
            button(
                text("Cancel")
                    .font(FONT_MEDIUM)
                    .size(13)
                    .color(TEXT_PRIMARY)
            )
            .padding([8, 16])
            .style(|_, st| theme::glass_pill_btn(false, None, st))
            .on_press(Message::CloseModal),
            button(
                row![
                    icon_svg(Icon::Download, 15.0, Color::from_rgb(0.06, 0.06, 0.08)),
                    text("Save PNG")
                        .font(FONT_BOLD)
                        .size(13)
                        .color(Color::from_rgb(0.06, 0.06, 0.08)),
                ]
                .spacing(6)
                .align_y(Alignment::Center),
            )
            .padding([9, 20])
            .style(|_, st| theme::dialog_pill_btn(true, st))
            .on_press(Message::ConfirmExportRecapCard),
        ]
        .spacing(10)
        .align_y(Alignment::Center),
    ]
    .spacing(12)
    .width(Length::Fill)
    .into()
}

#[cfg(test)]
mod tests {
    use super::anchored_menu_origin_with_insets;
    use iced::{Point, Size};

    #[test]
    fn track_menu_flips_upward_when_anchored_in_lower_half_of_1080p_window() {
        let win = Size::new(1920.0, 1080.0);
        let anchor = Point::new(560.0, 740.0);
        let menu_w = 228.0;
        let est_h = 460.0;
        let (x, y, ox, oy) =
            anchored_menu_origin_with_insets(anchor, win, menu_w, est_h, true, 0.0, 0.0);
        assert_eq!(ox, 0.0);
        assert_eq!(oy, 1.0, "460px TrackMenu at y=740 must flip upward");
        assert_eq!(x, 560.0);
        assert!((y - (740.0 - 460.0)).abs() < 0.01);
        assert!(y >= 10.0 && y + est_h <= 1070.0);
    }
}
