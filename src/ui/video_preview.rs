//! Expanded presentation and shared controls for the single native video player.

use egui::{Align, Align2, Color32, Frame, Layout, Rect, Sense, UiBuilder, Vec2, vec2};

use super::widgets;
use crate::app::App;
use crate::model::{Action, Content, MediaState, Message};
use crate::theme::{self, Icon, Palette};
use crate::tiktok::Load;
use crate::video::{Playback, State};

pub fn show(app: &mut App, ctx: &egui::Context) {
    let Some(target) = &app.video_preview else {
        return;
    };
    let (chat, message) = (&target.chat, &target.message);
    let Some(row) = app
        .conversations
        .get(chat)
        .and_then(|conversation| conversation.message(message))
    else {
        return;
    };
    let palette = &app.palette;
    let active = app.video.for_message(chat, message);
    let playing = active.is_some_and(Playback::is_playing);
    let mut loading = playing && active.is_some_and(|active| active.state == State::Loading);
    let mut failed = active.is_some_and(|active| active.state == State::Failed);
    // The bubble's shape is fixed by the URL. Prefer the clip's dimensions
    // until the native player can report the rotated track size.
    let (dimensions, seconds, cover) = if let Some(link) = &target.link {
        let load = app.tiktok.get(link);
        loading |= matches!(load, Some(Load::Fetching { .. }));
        failed |= matches!(load, Some(Load::Failed(_)));
        let clip = load.and_then(Load::clip);
        let dimensions = match clip {
            Some(clip) if clip.width > 0 && clip.height > 0 => {
                vec2(clip.width as f32, clip.height as f32)
            }
            _ if crate::tiktok::portrait(link) => vec2(9.0, 16.0),
            _ => vec2(16.0, 9.0),
        };
        (
            dimensions,
            clip.map(|clip| clip.seconds),
            clip.and_then(|clip| clip.cover.as_deref()),
        )
    } else if let Content::Video {
        media,
        gif: false,
        seconds,
        ..
    } = &row.content
    {
        loading |= matches!(media.state, MediaState::Downloading);
        failed |= matches!(media.state, MediaState::Failed(_));
        let dimensions = vec2(
            media.width.filter(|width| *width > 0).unwrap_or(16) as f32,
            media.height.filter(|height| *height > 0).unwrap_or(9) as f32,
        );
        (dimensions, *seconds, None)
    } else {
        return;
    };
    let mut actions = Vec::new();
    let source = active
        .and_then(Playback::display_size)
        .unwrap_or(dimensions);
    let available = (ctx.content_rect().size() - Vec2::splat(48.0)).max(Vec2::splat(1.0));
    let size = source * (available.x / source.x).min(available.y / source.y);
    let id = egui::Id::new("video-preview");
    // Position from this frame's dimensions rather than the area's last size,
    // which may belong to a different rotation, window size or UI zoom.
    let area = egui::Area::new(id)
        .kind(egui::UiKind::Modal)
        .sense(Sense::hover())
        .order(egui::Order::Foreground)
        .fixed_pos(ctx.content_rect().center() - size * 0.5)
        .default_size(size)
        .constrain(false);
    let response = egui::Modal::new(id)
        .area(area)
        .frame(Frame::NONE)
        .backdrop_color(palette.shadow)
        .show(ctx, |ui| {
            let (rect, response) = ui.allocate_exact_size(size, Sense::click());
            ui.set_clip_rect(rect);
            ui.painter().rect_filled(rect, 0.0, Color32::BLACK);
            if let Some(active) = active.filter(|active| active.texture.is_some()) {
                active.paint(ui.painter(), rect);
            } else if let Some(path) = cover {
                egui::Image::new(super::conversation::file_uri(path)).paint_at(ui, rect);
            } else if target.link.is_none() {
                super::conversation::paint_video_poster(ui, row, rect, 0.0);
            }
            if !playing || loading {
                let disc = Rect::from_center_size(rect.center(), Vec2::splat(64.0));
                ui.painter()
                    .circle_filled(disc.center(), 32.0, Color32::from_black_alpha(150));
                if loading {
                    theme::paint_spinner(ui, disc, 30.0, Color32::WHITE);
                } else {
                    theme::paint_icon(
                        ui,
                        if failed { Icon::Refresh } else { Icon::Play },
                        disc,
                        28.0,
                        Color32::WHITE,
                    );
                }
            }
            if failed {
                ui.painter().text(
                    rect.center_bottom() - vec2(0.0, 64.0),
                    Align2::CENTER_BOTTOM,
                    "Cannot play · click to retry",
                    theme::regular(13.0),
                    Color32::WHITE,
                );
            }
            if response
                .on_hover_cursor(egui::CursorIcon::PointingHand)
                .clicked()
            {
                actions.push(Action::PlayVideo {
                    chat: chat.clone(),
                    message: message.clone(),
                });
            }
            let bar = Rect::from_min_max(rect.left_bottom() - vec2(0.0, 46.0), rect.right_bottom());
            let close = Rect::from_min_size(rect.right_top() + vec2(-40.0, 8.0), Vec2::splat(32.0));
            let show_controls = !playing
                || ctx.memory(|memory| memory.focused().is_some())
                || ctx.input(|input| {
                    input.key_pressed(egui::Key::Tab)
                        || input.pointer.hover_pos().is_some_and(|pos| {
                            rect.contains(pos)
                                && (input
                                    .pointer
                                    .time_since_last_movement()
                                    .min(input.pointer.time_since_last_click())
                                    < 2.0
                                    || bar.contains(pos)
                                    || close.contains(pos)
                                    || input.pointer.any_down())
                        })
                });
            if show_controls {
                // Child UIs overlay the picture without adding to the modal's
                // measured size. No title bar, padding or surrounding panel.
                if rect.width() >= 160.0 {
                    ui.painter()
                        .rect_filled(bar, 0.0, Color32::from_black_alpha(170));
                    let mut overlay = ui.new_child(UiBuilder::new().max_rect(bar.shrink(8.0)));
                    let overlay_palette = Palette {
                        text: Color32::WHITE,
                        secondary: Color32::WHITE,
                        ..*palette
                    };
                    controls(
                        &mut overlay,
                        &overlay_palette,
                        active,
                        row,
                        seconds,
                        Action::PlayVideo {
                            chat: chat.clone(),
                            message: message.clone(),
                        },
                        bar.width() - 16.0,
                        &mut actions,
                    );
                }
                ui.painter()
                    .circle_filled(close.center(), 16.0, Color32::from_black_alpha(150));
                let mut overlay = ui.new_child(
                    UiBuilder::new()
                        .max_rect(close)
                        .layout(Layout::centered_and_justified(egui::Direction::LeftToRight)),
                );
                if theme::icon_button(
                    &mut overlay,
                    Icon::X,
                    18.0,
                    Color32::WHITE,
                    Color32::WHITE,
                    "Back to chat (Esc)",
                )
                .clicked()
                {
                    actions.push(Action::CloseVideoPreview);
                }
            }
            #[cfg(any(test, feature = "demo"))]
            ctx.data_mut(|data| {
                data.insert_temp(egui::Id::new("video-preview-canvas"), rect);
                data.insert_temp(
                    egui::Id::new("video-preview-controls-visible"),
                    show_controls,
                );
            });
        });
    #[cfg(any(test, feature = "demo"))]
    ctx.data_mut(|data| {
        data.insert_temp(
            egui::Id::new("video-preview-bounds"),
            response.response.rect,
        )
    });
    if response.should_close() {
        actions.push(Action::CloseVideoPreview);
    }
    app.actions.extend(actions);
}

/// Play/pause, timeline, time and mute under a video. `play` toggles playback;
/// `seconds` is the length shown before the player has loaded.
#[allow(clippy::too_many_arguments)]
pub(super) fn controls(
    ui: &mut egui::Ui,
    palette: &Palette,
    active: Option<&Playback>,
    message: &Message,
    seconds: Option<u32>,
    play: Action,
    width: f32,
    actions: &mut Vec<Action>,
) {
    let playing = active.is_some_and(Playback::is_playing);
    let failed = active.is_some_and(|active| active.state == State::Failed);
    let total = active.map_or_else(|| f64::from(seconds.unwrap_or(0)), |active| active.duration);
    let position = active.map_or(0.0, |active| active.position);
    let mut fraction = if total > 0.0 {
        (position / total).clamp(0.0, 1.0)
    } else {
        0.0
    };
    ui.allocate_ui_with_layout(
        vec2(width, 30.0),
        Layout::left_to_right(Align::Center),
        |ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            if theme::icon_button(
                ui,
                if playing { Icon::Pause } else { Icon::Play },
                14.0,
                palette.secondary,
                palette.text,
                if playing { "Pause video" } else { "Play video" },
            )
            .clicked()
            {
                actions.push(play);
            }
            // The played part follows the text colour, so it stays visible on
            // the dark overlay as well as in a bubble.
            let (track, _) =
                ui.allocate_exact_size(vec2((width - 102.0).max(16.0), 24.0), Sense::hover());
            let enabled = active.is_some_and(|active| active.duration > 0.0 && !failed);
            let (bar, picked) = timeline(
                ui,
                track,
                // The bubble and the expanded preview each draw one, on their own layers.
                egui::Id::new(("video-timeline", ui.layer_id(), &message.chat, &message.id)),
                fraction,
                enabled,
                palette.text,
                palette.secondary.gamma_multiply(0.3),
            );
            if enabled {
                bar.on_hover_text(format!(
                    "{} / {}",
                    crate::util::duration(position as u32),
                    crate::util::duration(total as u32)
                ));
            }
            if let Some(picked) = picked {
                fraction = picked;
                actions.push(Action::SeekVideo {
                    chat: message.chat.clone(),
                    message: message.id.clone(),
                    fraction,
                });
            }
            let label = widgets::line(
                ui,
                &crate::util::duration(if active.is_some() { position } else { total } as u32),
                theme::regular(10.5),
                palette.secondary,
                36.0,
                1,
            );
            let (time_rect, _) = ui.allocate_exact_size(vec2(36.0, label.size().y), Sense::hover());
            if ui.is_rect_visible(time_rect) {
                label.paint(ui, time_rect.min, palette.secondary);
            }
            let muted = active.is_some_and(|active| active.muted);
            ui.add_enabled_ui(
                active.is_some_and(|active| active.has_audio && !failed),
                |ui| {
                    if theme::icon_button(
                        ui,
                        if muted { Icon::VolumeX } else { Icon::Volume2 },
                        14.0,
                        palette.secondary,
                        palette.text,
                        if muted { "Unmute video" } else { "Mute video" },
                    )
                    .clicked()
                    {
                        actions.push(Action::MuteVideo {
                            chat: message.chat.clone(),
                            message: message.id.clone(),
                        });
                    }
                },
            );
        },
    );
}

/// A slim seek bar in `rect`: a rounded track and its played part, thickening
/// with a knob while hovered or dragged. Returns the bar's response and the
/// fraction a press or drag picks.
pub(super) fn timeline(
    ui: &mut egui::Ui,
    rect: Rect,
    id: egui::Id,
    fraction: f64,
    enabled: bool,
    played: Color32,
    rest: Color32,
) -> (egui::Response, Option<f64>) {
    let sense = if enabled {
        Sense::click_and_drag()
    } else {
        Sense::hover()
    };
    let response = ui.interact(rect, id, sense);
    let held = enabled && response.is_pointer_button_down_on();
    let lit = enabled && (response.hovered() || held);
    let picked = held
        .then(|| response.interact_pointer_pos())
        .flatten()
        .map(|pos| f64::from((pos.x - rect.left()) / rect.width().max(1.0)).clamp(0.0, 1.0));
    if ui.is_rect_visible(rect) {
        let thickness = if lit { 5.0 } else { 3.0 };
        let track = Rect::from_center_size(rect.center(), vec2(rect.width(), thickness));
        let x = track.left() + track.width() * picked.unwrap_or(fraction) as f32;
        let painter = ui.painter();
        painter.rect_filled(track, thickness / 2.0, rest);
        if x > track.left() {
            painter.rect_filled(
                Rect::from_min_max(track.min, egui::pos2(x, track.bottom())),
                thickness / 2.0,
                played,
            );
        }
        if lit {
            painter.circle_filled(egui::pos2(x, track.center().y), 6.0, played);
        }
    }
    let response = if enabled {
        response.on_hover_cursor(egui::CursorIcon::PointingHand)
    } else {
        response
    };
    (response, picked)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Presses at a point on the bar and returns what it picks.
    fn press(at: f32, enabled: bool) -> Option<f64> {
        let ctx = egui::Context::default();
        let rect = Rect::from_min_size(egui::pos2(100.0, 50.0), vec2(200.0, 12.0));
        let pos = egui::pos2(at, rect.center().y);
        let mut picked = None;
        for events in [
            vec![egui::Event::PointerMoved(pos)],
            vec![egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            }],
        ] {
            let mut output = ctx.run_ui(
                egui::RawInput {
                    events,
                    ..Default::default()
                },
                |ui| {
                    picked = timeline(
                        ui,
                        rect,
                        egui::Id::new("timeline"),
                        0.25,
                        enabled,
                        Color32::WHITE,
                        Color32::GRAY,
                    )
                    .1;
                },
            );
            output.textures_delta.clear();
        }
        picked
    }

    #[test]
    fn timeline_picks_the_pressed_fraction_only_when_enabled() {
        assert_eq!(press(150.0, true), Some(0.25));
        assert_eq!(press(250.0, true), Some(0.75));
        assert_eq!(press(150.0, false), None);
    }
}
