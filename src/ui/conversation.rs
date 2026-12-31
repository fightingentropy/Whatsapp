//! The open chat: its header, the messages, and the composer.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use egui::{
    Align, Align2, Color32, CornerRadius, Frame, Key, KeyboardShortcut, Layout, Margin, Modifiers,
    Rect, Sense, Stroke, Vec2, pos2, vec2,
};

use crate::animation;
use crate::app::{App, Conversation};
use crate::history::{Anchor, Window};
use crate::markup;
use crate::model::{
    Action, Chat, Content, Delivery, Dialog, LinkPreview, Media, MediaState, Message, PickerTab,
};
use crate::theme::{self, Icon, Palette};

use super::widgets;
use host::controls::{Controls, Role};

mod body;
pub(in crate::ui) mod cards;
pub mod host;
pub mod rows;

/// Maximum automatic attachment download size.
const AUTO_DOWNLOAD_LIMIT: u64 = 64 * 1024 * 1024;
/// Group-message avatar size.
const SENDER_AVATAR: f32 = 28.0;
const BODY_SIZE: f32 = 14.5;

pub fn show(app: &mut App, ui: &mut egui::Ui) {
    body(app, ui, host::Layout::default());
}

/// The host draws the conversation title, presence and search rail.
pub(super) fn embedded(app: &mut App, ui: &mut egui::Ui, layout: host::ConversationLayout) {
    body(app, ui, host::Layout(Some(layout)));
}

fn body(app: &mut App, ui: &mut egui::Ui, layout: host::Layout) {
    let Some(chat) = app.current_chat().cloned() else {
        super::standalone_header(app, ui);
        if theme::macos_chrome(ui.ctx()) {
            super::banner(app, ui);
        }
        empty(app, ui);
        return;
    };
    if layout.0.is_none() {
        header(app, ui, &chat);
    }
    if theme::macos_chrome(ui.ctx()) {
        super::banner(app, ui);
    }
    composer(app, ui, &chat, layout);
    messages(app, ui, &chat, layout);
}

fn empty(app: &mut App, ui: &mut egui::Ui) {
    let p = app.palette;
    let center = ui.max_rect().center() - vec2(0., 30.);
    theme::logo(ui, center - vec2(0., 60.), 88.);
    let flags = cards::bits([app.chats.is_empty(), app.settings.show_shortcut_hints]);
    for (role, caption) in cards::Card::new(43, flags).items() {
        let (y, font, ink) = match role {
            1 => (0., theme::bold(24.), p.text),
            2 => (30., theme::regular(14.), p.secondary),
            _ => (56., theme::regular(12.5), p.dim),
        };
        ui.painter().text(
            center + vec2(0., y),
            Align2::CENTER_CENTER,
            super::keys::label(caption),
            font,
            ink,
        );
    }
}

fn header(app: &mut App, ui: &mut egui::Ui, chat: &Chat) {
    let p = app.palette;
    let typing = app.typing_in(&chat.id);
    let seen = app.presence.get(&chat.id);
    let sidebar = super::shows_sidebar(app, ui.ctx());
    let flags = cards::bits([
        chat.is_group(),
        seen.is_some_and(|p| p.online),
        seen.is_some_and(|p| p.last_seen.is_some()),
        !app.is_saved_contact(&chat.id) && chat.phone().is_some(),
        sidebar,
        app.chat_search.chat.is_some(),
    ]);
    let plan = cards::Card::new(41, typing.len().min(2) as u32 | (flags << 2));
    let (role, hint) = plan.items().next().unwrap();
    let subtitle = match role {
        2 => format!("{} {hint}", typing[0].1),
        3 => {
            let (last, first) = typing.split_last().unwrap();
            let names = first
                .iter()
                .map(|(_, name)| name.as_str())
                .collect::<Vec<_>>()
                .join(", ");
            format!("{names} and {} {hint}", last.1)
        }
        4 => {
            let names = app.member_names(chat);
            if names.subtitle.is_empty() {
                hint.to_owned()
            } else {
                names.subtitle.clone()
            }
        }
        6 => format!(
            "{hint} {}",
            crate::util::chat_stamp(seen.unwrap().last_seen.unwrap()).to_lowercase()
        ),
        7 => crate::util::phone(chat.phone().unwrap()),
        _ => hint.to_owned(),
    };
    let title = app.chat_title(chat);
    let picture = app.avatar(&chat.id);
    let button = |ui: &mut egui::Ui, icon, label: &str| {
        theme::icon_button(ui, icon, 18., p.secondary, p.text, label)
    };
    let panel = egui::Panel::top("chat-header")
        .show_separator_line(false)
        .frame(
            Frame::new()
                .fill(p.panel)
                .inner_margin(Margin::symmetric(14, 8)),
        )
        .show(ui, |ui| {
            let mac = theme::macos_chrome(ui.ctx());
            let inset = if mac && !sidebar {
                theme::traffic_light_inset(ui.ctx())
            } else {
                0.
            };
            if mac {
                let mut drag = ui.max_rect();
                drag.min.x += inset;
                super::titlebar_drag(ui, drag);
            }
            ui.horizontal(|ui| {
                ui.set_min_height(HEADER_ROW);
                if mac && !sidebar {
                    ui.add_space((inset - 14.).max(0.));
                }
                if plan.has(10)
                    && button(ui, Icon::PanelLeft, &super::keys::label(plan.label(10))).clicked()
                {
                    app.actions.push(Action::ToggleSidebar);
                }
                // Use one hit target for the portrait, title and subtitle.
                let area = ui
                    .scope(|ui| {
                        let size = vec2((ui.available_width() - 86.).max(80.), HEADER_ROW);
                        ui.allocate_ui_with_layout(
                            size,
                            Layout::left_to_right(Align::Center),
                            |ui| {
                                widgets::avatar(ui, &p, &title, &chat.id, 40., picture.as_deref());
                                ui.add_space(4.);
                                ui.vertical(|ui| {
                                    let width = (ui.available_width() - 86.).max(80.);
                                    ui.set_max_width(width);
                                    let label = |ui: &mut egui::Ui, size| {
                                        widgets::rich_text(
                                            ui,
                                            &title,
                                            theme::semibold(size),
                                            p.text,
                                        );
                                    };
                                    if subtitle.is_empty() {
                                        ui.add_space(8.);
                                        label(ui, 17.);
                                    } else {
                                        ui.allocate_ui_with_layout(
                                            vec2(width, 40.),
                                            Layout::top_down(Align::Min),
                                            |ui| {
                                                label(ui, 15.);
                                                ui.with_layout(
                                                    Layout::bottom_up(Align::Min),
                                                    |ui| {
                                                        let color = if plan.has(9) {
                                                            p.good
                                                        } else {
                                                            p.secondary
                                                        };
                                                        widgets::rich_text(
                                                            ui,
                                                            &subtitle,
                                                            theme::regular(12.5),
                                                            color,
                                                        );
                                                    },
                                                );
                                            },
                                        );
                                    }
                                });
                            },
                        );
                    })
                    .response
                    .rect;
                if ui
                    .interact(area, ui.id().with("chat-header-info"), Sense::click())
                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                    .clicked()
                {
                    app.actions
                        .push(Action::ShowDialog(Dialog::ChatInfo(chat.id.clone())));
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let close = plan.has(12);
                    if button(ui, Icon::Search, plan.label(if close { 12 } else { 11 })).clicked() {
                        app.actions.push(if close {
                            Action::CloseChatSearch
                        } else {
                            Action::OpenChatSearch
                        });
                    }
                    let more = button(ui, Icon::Ellipsis, plan.label(13));
                    let width = widgets::menu_width(
                        ui,
                        &[
                            "Info",
                            "Pin to top",
                            "Unarchive",
                            "Copy number",
                            "Close chat",
                        ],
                        true,
                    );
                    egui::Popup::menu(&more)
                        .width(width)
                        .frame(widgets::menu_frame(&p))
                        .show(|ui| super::dialogs::header_menu(app, ui, chat));
                });
            });
        });
    let rect = panel.response.rect;
    ui.painter().hline(
        rect.x_range(),
        rect.bottom() - 0.5,
        Stroke::new(1., p.outline),
    );
}

/// Byte position of a freshly typed standalone trigger immediately before
/// the text cursor. Colons inside times and URLs, and `@` inside addresses,
/// remain ordinary text.
#[cfg(any(not(blood_text), feature = "demo", test))]
fn standalone_trigger(text: &str, cursor: usize, trigger: char) -> Option<usize> {
    let cursor = text
        .char_indices()
        .nth(cursor)
        .map_or(text.len(), |(at, _)| at);
    let (at, found) = text[..cursor].char_indices().next_back()?;
    if found != trigger {
        return None;
    }
    (at == 0
        || text[..at]
            .chars()
            .next_back()
            .is_some_and(|character| !character.is_alphanumeric()))
    .then_some(at)
}

/// Active mention query from its `@` through the current text cursor.
#[cfg(any(not(blood_text), feature = "demo", test))]
fn active_mention(text: &str, start: Option<usize>, cursor: usize) -> Option<(usize, &str)> {
    let start = start?;
    let end = text
        .char_indices()
        .nth(cursor)
        .map_or(text.len(), |(at, _)| at);
    let query = text.get(start.checked_add(1)?..end)?;
    (!query.contains(['@', '\n'])).then_some((end, query))
}

/// Active emoji query from its `:` through the current text cursor. Spaces
/// and punctuation end autocomplete without changing what the user typed.
#[cfg(any(not(blood_text), feature = "demo", test))]
fn active_emoji(text: &str, start: Option<usize>, cursor: usize) -> Option<(usize, &str)> {
    let start = start?;
    let after = start.checked_add(1)?;
    if text.get(start..after) != Some(":") {
        return None;
    }
    let end = text
        .char_indices()
        .nth(cursor)
        .map_or(text.len(), |(at, _)| at);
    let query = text.get(after..end)?;
    query
        .chars()
        .all(|character| character.is_alphanumeric() || matches!(character, '_' | '-' | '+'))
        .then_some((end, query))
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct EmojiSuggestion {
    emoji: &'static str,
    shortcode: String,
    name: &'static str,
}

#[cfg(any(not(blood_text), feature = "demo", test))]
pub(crate) fn emoji_match_score(emoji: &emojis::Emoji, query: &str) -> Option<u8> {
    let name = emoji.name();
    let shortcodes = emoji.shortcodes();
    // Treat :P as an exact match before considering shortcode prefixes like :pensive:.
    if (query == "p" && emoji.as_str() == "😛") || shortcodes.clone().any(|code| code == query) {
        Some(0)
    } else if shortcodes.clone().any(|code| code.starts_with(query)) {
        Some(1)
    } else if name == query {
        Some(2)
    } else if name.starts_with(query)
        || name
            .split([' ', '-', '_'])
            .any(|word| word.starts_with(query))
    {
        Some(3)
    } else if shortcodes.clone().any(|code| code.contains(query)) {
        Some(4)
    } else if name.contains(query) {
        Some(5)
    } else {
        None
    }
}

fn emoji_suggestion(emoji: &'static emojis::Emoji) -> EmojiSuggestion {
    let shortcode = emoji
        .shortcode()
        .map_or_else(|| emoji.name().replace([' ', '-'], "_"), str::to_owned);
    EmojiSuggestion {
        emoji: emoji.as_str(),
        shortcode: format!(":{shortcode}:"),
        name: emoji.name(),
    }
}

#[cfg(any(not(blood_text), feature = "demo", test))]
fn standalone_candidates(recent: &[String], query: &str) -> Vec<EmojiSuggestion> {
    const LIMIT: usize = 6;
    let query = query.to_lowercase();
    let mut seen = HashSet::new();
    if query.is_empty() {
        let recent = recent
            .iter()
            .filter_map(|emoji| emojis::get(emoji))
            .chain(emojis::iter().filter(|emoji| emoji.skin_tone().is_none()))
            .filter(|emoji| seen.insert(emoji.as_str()))
            .take(LIMIT)
            .map(emoji_suggestion)
            .collect();
        return recent;
    }

    let mut found: Vec<_> = emojis::iter()
        .enumerate()
        .filter(|(_, emoji)| emoji.skin_tone().is_none())
        .filter_map(|(order, emoji)| {
            emoji_match_score(emoji, &query).map(|score| (score, order, emoji))
        })
        .collect();
    found.sort_by_key(|(score, order, _)| (*score, *order));
    found
        .into_iter()
        .filter(|(_, _, emoji)| seen.insert(emoji.as_str()))
        .take(LIMIT)
        .map(|(_, _, emoji)| emoji_suggestion(emoji))
        .collect()
}

fn emoji_candidates(recent: &[String], query: &str) -> Vec<EmojiSuggestion> {
    if let Some(engine) = crate::desktop_text::current() {
        let result = crate::composer::suggestions(engine, recent, &query.to_lowercase())
            .into_iter()
            .map(emoji_suggestion)
            .collect::<Vec<_>>();
        #[cfg(feature = "demo")]
        assert!(
            result == standalone_candidates(recent, query),
            "emoji completions differed"
        );
        return result;
    }
    #[cfg(any(not(blood_text), feature = "demo", test))]
    return standalone_candidates(recent, query);
    #[cfg(all(blood_text, not(any(feature = "demo", test))))]
    unreachable!("desktop text engine not installed")
}

#[cfg(feature = "demo")]
pub(crate) fn verify_suggestions(recent: &[String], query: &str) {
    let _ = emoji_candidates(recent, query);
}

fn take_plain_key(ui: &mut egui::Ui, key: Key) -> bool {
    ui.input_mut(|input| {
        let mut taken = false;
        input.events.retain(|event| {
            if taken {
                return true;
            }
            let matches = matches!(
                event,
                egui::Event::Key {
                    key: found,
                    pressed: true,
                    modifiers,
                    ..
                } if *found == key && *modifiers == Modifiers::NONE
            );
            taken |= matches;
            !matches
        });
        taken
    })
}

/// Slack-style emoji suggestions above the composer. The composer keeps
/// focus, so ordinary typing continues refining the query.
fn emoji_suggestions(app: &mut App, ui: &mut egui::Ui, field: egui::Id, layout: host::Layout) {
    let cursor = egui::TextEdit::load_state(ui.ctx(), field)
        .and_then(|state| state.cursor.char_range())
        .map(|range| range.primary.index.0)
        .unwrap_or_else(|| app.composer.chars().count());
    let Some((end, query)) = layout.completion(&app.composer, app.emoji_start, cursor, true) else {
        app.emoji_start = None;
        return;
    };
    let start = app.emoji_start.expect("checked above");
    let candidates = emoji_candidates(&app.settings.recent_emoji, query);
    if candidates.is_empty() {
        return;
    }

    let down = take_plain_key(ui, Key::ArrowDown);
    let up = take_plain_key(ui, Key::ArrowUp);
    app.emoji_selected = layout.choice(app.emoji_selected, candidates.len(), down, up);
    let submit = take_plain_key(ui, Key::Enter) || take_plain_key(ui, Key::Tab);
    let mut picked = submit.then(|| candidates[app.emoji_selected].clone());
    let palette = app.palette;

    ui.add_space(4.0);
    Frame::new()
        .fill(palette.overlay)
        .stroke(Stroke::new(1.0, palette.outline))
        .corner_radius(CornerRadius::same(theme::RADIUS + 2))
        .inner_margin(Margin::same(4))
        .show(ui, |ui| {
            let row_height = 36.0;
            ui.spacing_mut().item_spacing.y = 0.0;
            for (index, candidate) in candidates.iter().enumerate() {
                let (rect, response) =
                    ui.allocate_exact_size(vec2(ui.available_width(), row_height), Sense::click());
                if index == app.emoji_selected {
                    ui.painter()
                        .rect_filled(rect, 6.0, palette.accent.gamma_multiply(0.18));
                    ui.painter().rect_stroke(
                        rect,
                        6.0,
                        Stroke::new(1.0, palette.accent),
                        egui::StrokeKind::Inside,
                    );
                } else if response.hovered() {
                    ui.painter().rect_filled(rect, 6.0, palette.surface_hover);
                }

                let emoji = widgets::line(
                    ui,
                    candidate.emoji,
                    theme::regular(22.0),
                    palette.text,
                    30.0,
                    1,
                );
                emoji.paint(
                    ui,
                    pos2(rect.left() + 6.0, rect.center().y - emoji.size().y / 2.0),
                    palette.text,
                );
                let shortcode = widgets::line(
                    ui,
                    &candidate.shortcode,
                    theme::medium(13.0),
                    palette.text,
                    (rect.width() * 0.4).max(100.0),
                    1,
                );
                let text_x = rect.left() + 42.0;
                shortcode.paint(
                    ui,
                    pos2(text_x, rect.center().y - shortcode.size().y / 2.0),
                    palette.text,
                );
                let name_x = text_x + shortcode.size().x + 12.0;
                let name = widgets::line(
                    ui,
                    candidate.name,
                    theme::regular(12.5),
                    palette.secondary,
                    (rect.right() - name_x - 8.0).max(0.0),
                    1,
                );
                name.paint(
                    ui,
                    pos2(name_x, rect.center().y - name.size().y / 2.0),
                    palette.secondary,
                );
                if response
                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                    .clicked()
                {
                    app.emoji_selected = index;
                    picked = Some(candidate.clone());
                }
            }
        });
    if let Some(candidate) = picked {
        app.actions.push(Action::InsertEmojiCompletion {
            emoji: candidate.emoji.to_owned(),
            start,
            end,
        });
    }
}

/// Group-member suggestions above the composer.
fn mention_picker(
    app: &mut App,
    ui: &mut egui::Ui,
    chat: &Chat,
    field: egui::Id,
    layout: host::Layout,
) {
    let cursor = egui::TextEdit::load_state(ui.ctx(), field)
        .and_then(|state| state.cursor.char_range())
        .map(|range| range.primary.index.0)
        .unwrap_or_else(|| app.composer.chars().count());
    let Some((end, query)) = layout.completion(&app.composer, app.mention_start, cursor, false)
    else {
        app.mention_start = None;
        return;
    };
    let start = app.mention_start.expect("checked above");
    // The query borrows the composer; candidates come from App's name cache.
    let query = query.to_owned();
    let candidates = app.mention_candidates(chat, &query);
    if candidates.is_empty() {
        return;
    }
    let down = take_plain_key(ui, Key::ArrowDown);
    let up = take_plain_key(ui, Key::ArrowUp);
    app.mention_selected = layout.choice(app.mention_selected, candidates.len(), down, up);
    let submit = take_plain_key(ui, Key::Enter) || take_plain_key(ui, Key::Tab);
    let mut picked = submit.then(|| candidates[app.mention_selected].clone());
    let palette = app.palette;

    ui.add_space(4.0);
    Frame::new()
        .fill(palette.overlay)
        .stroke(Stroke::new(1.0, palette.outline))
        .corner_radius(CornerRadius::same(theme::RADIUS + 2))
        .inner_margin(Margin::same(4))
        .show(ui, |ui| {
            let row_height = 38.0;
            egui::ScrollArea::vertical()
                .id_salt("mention-members")
                .max_height(row_height * candidates.len().min(5) as f32)
                .auto_shrink([false, true])
                .show_rows(ui, row_height, candidates.len(), |ui, range| {
                    ui.spacing_mut().item_spacing.y = 0.0;
                    for index in range {
                        let (id, label) = &candidates[index];
                        let (rect, response) = ui.allocate_exact_size(
                            vec2(ui.available_width(), row_height),
                            Sense::click(),
                        );
                        if index == app.mention_selected || response.hovered() {
                            ui.painter().rect_filled(rect, 6.0, palette.surface_hover);
                        }
                        let avatar = Rect::from_center_size(
                            pos2(rect.left() + 19.0, rect.center().y),
                            Vec2::splat(28.0),
                        );
                        let picture = app.avatar(id);
                        widgets::paint_avatar(
                            ui,
                            &palette,
                            avatar,
                            label.trim_start_matches('~'),
                            id,
                            picture.as_deref(),
                        );
                        let detail = crate::model::phone_of(id)
                            .map(crate::util::phone)
                            .unwrap_or_default();
                        let detail = widgets::line(
                            ui,
                            &detail,
                            theme::regular(11.5),
                            palette.secondary,
                            (rect.width() * 0.36).min(150.0),
                            1,
                        );
                        let name = widgets::line(
                            ui,
                            label,
                            theme::medium(13.5),
                            palette.text,
                            rect.width() - detail.size().x - 62.0,
                            1,
                        );
                        name.paint(
                            ui,
                            pos2(rect.left() + 40.0, rect.center().y - name.size().y / 2.0),
                            palette.text,
                        );
                        detail.paint(
                            ui,
                            pos2(
                                rect.right() - detail.size().x - 8.0,
                                rect.center().y - detail.size().y / 2.0,
                            ),
                            palette.secondary,
                        );
                        if response.hovered() {
                            app.mention_selected = index;
                        }
                        if (down || up) && index == app.mention_selected {
                            response.scroll_to_me(Some(Align::Center));
                        }
                        if response
                            .on_hover_cursor(egui::CursorIcon::PointingHand)
                            .clicked()
                        {
                            picked = Some((id.clone(), label.clone()));
                        }
                    }
                });
        });
    if let Some((id, name)) = picked {
        app.actions.push(Action::InsertMention {
            id,
            name,
            start,
            end,
        });
    }
}

fn composer(app: &mut App, ui: &mut egui::Ui, chat: &Chat, layout: host::Layout) {
    let palette = app.palette;
    egui::Panel::bottom("composer")
        .show_separator_line(false)
        .frame(
            Frame::new()
                .fill(palette.panel)
                .inner_margin(Margin::symmetric(12, 8)),
        )
        .show(ui, |ui| {
            let flags = u32::from(chat.read_only)
                | (u32::from(app.editing.is_some()) << 1)
                | (u32::from(app.reply_to.is_some()) << 2)
                | (u32::from(!app.pending.is_empty()) << 3)
                | (u32::from(app.recording.is_some()) << 4)
                | (u32::from(app.picker.is_some()) << 5);
            let blocks = layout.blocks(flags);
            if chat.read_only {
                ui.vertical_centered(|ui| {
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        ui.add_space((ui.available_width() - 230.).max(0.0) / 2.);
                        for (role, label) in blocks.iter() {
                            if role == Role::Emphasis {
                                theme::text(ui, label, theme::semibold(13.5), palette.accent);
                            } else {
                                theme::text(ui, label, theme::regular(13.5), palette.secondary);
                            }
                        }
                    });
                    ui.add_space(8.0);
                });
                return;
            }
            let id = app.composer_id();
            // TextEdit consumes input and collapses unfocused selections during
            // show(). Hand off focus before the first frame of the new draft.
            if app.focus_composer
                && app.image_preview.is_none()
                && app.video_preview.is_none()
                && app.dialog.is_none()
                && app.picker.is_none()
                && !app.focus_search
            {
                ui.memory_mut(|memory| memory.request_focus(id));
            }
            let has_focus = ui.memory(|memory| memory.has_focus(id));
            let enter_sends = app.settings.enter_sends;
            let (typed_colon, typed_at) = ui.input(|input| {
                let typed = |needle: &str| {
                    input
                        .events
                        .iter()
                        .any(|event| matches!(event, egui::Event::Text(text) if text == needle))
                };
                (has_focus && typed(":"), has_focus && typed("@"))
            });
            for (role, caption) in blocks.iter() {
                match role {
                    Role::Editing => edit_strip(
                        app,
                        ui,
                        caption,
                        blocks.label(Role::StopEditing).unwrap_or_default(),
                    ),
                    Role::Replying => {
                        let quoted = app
                            .reply_to
                            .as_ref()
                            .and_then(|id| app.conversations.get(&chat.id)?.message(id))
                            .cloned();
                        if let Some(quoted) = quoted {
                            reply_strip(
                                app,
                                ui,
                                &quoted,
                                caption,
                                blocks.label(Role::StopReply).unwrap_or_default(),
                            );
                        } else {
                            app.reply_to = None;
                        }
                    }
                    Role::Attachments => pending_strip(app, ui, caption),
                    Role::Waveform => recording_strip(app, ui, &blocks),
                    Role::EmojiList => emoji_suggestions(app, ui, id, layout),
                    Role::Members => mention_picker(app, ui, chat, id, layout),
                    _ => {}
                }
            }
            let Some(hint) = blocks.label(Role::Field) else {
                return;
            };
            // `consume_key(NONE, Enter)` also matches Shift+Enter. Check the
            // event modifiers directly. An active suggestion list consumes
            // plain Enter first when it has a selection.
            let send_key = has_focus
                && ui.input_mut(|input| {
                    let mut sent = false;
                    input.events.retain(|event| {
                        if sent {
                            return true;
                        }
                        let is_send = matches!(
                            event,
                            egui::Event::Key {
                                key: Key::Enter,
                                pressed: true,
                                modifiers,
                                ..
                            } if layout.send_key(enter_sends,*modifiers)
                        );
                        sent |= is_send;
                        !is_send
                    });
                    sent
                });
            let mut send_click = false;
            let line_height = ui
                .painter()
                .layout_no_wrap("x".to_owned(), theme::regular(BODY_SIZE), palette.text)
                .size()
                .y;
            // Match the button to a one-line field. The field grows to six
            // lines while the row stays bottom-aligned.
            let previous = ui
                .ctx()
                .read_response(id)
                .map_or(line_height, |r| r.rect.height());
            let gap = ui.spacing().item_spacing.x;
            let [_, row_height, _, cap] =
                layout.field(ui.available_width(), line_height, previous, gap);
            ui.allocate_ui_with_layout(
                vec2(ui.available_width(), row_height),
                Layout::left_to_right(Align::Max),
                |ui| {
                    for (role, caption) in blocks.iter() {
                        match role {
                            Role::Attach => {
                                if theme::icon_button(
                                    ui,
                                    Icon::Paperclip,
                                    20.,
                                    palette.secondary,
                                    palette.text,
                                    caption,
                                )
                                .clicked()
                                {
                                    app.actions.push(Action::Attach);
                                }
                            }
                            Role::Faces | Role::FacesActive => {
                                let color = if role == Role::FacesActive {
                                    palette.accent
                                } else {
                                    palette.secondary
                                };
                                let smile = theme::icon_button(
                                    ui,
                                    Icon::Smile,
                                    20.,
                                    color,
                                    palette.text,
                                    caption,
                                );
                                app.picker_anchor = Some(smile.rect);
                                if smile.clicked() {
                                    app.actions.push(Action::TogglePicker(PickerTab::Emoji));
                                }
                            }
                            _ => {}
                        }
                    }
                    let [button_width, _, field_width, _] =
                        layout.field(ui.available_width(), line_height, previous, gap);
                    Frame::new()
                        .fill(palette.surface)
                        .corner_radius(CornerRadius::same(theme::RADIUS + 4))
                        .inner_margin(Margin::symmetric(12, 7))
                        .show(ui, |ui| {
                            ui.set_width(field_width - 24.0);
                            // Grow from one to six lines, then scroll.
                            egui::ScrollArea::vertical()
                                .id_salt(("composer-scroll", id))
                                .max_height(cap)
                                .min_scrolled_height(0.0)
                                .auto_shrink([false, true])
                                .show(ui, |ui| {
                                    // Replace emoji with placeholders in the galley, then
                                    // paint their color bitmaps over the field.
                                    let mut clusters: Vec<(usize, usize, String)> = Vec::new();
                                    let format = egui::TextFormat::simple(
                                        theme::regular(BODY_SIZE),
                                        palette.text,
                                    );
                                    let mut layouter =
                                        |ui: &egui::Ui, text: &dyn egui::TextBuffer, wrap: f32| {
                                            let (mut job, found) =
                                                crate::emoji::editor_job(text.as_str(), &format);
                                            job.wrap.max_width = wrap;
                                            clusters = found;
                                            ui.fonts_mut(|fonts| fonts.layout_job(job))
                                        };
                                    let output = egui::TextEdit::multiline(&mut app.composer)
                                        .id(id)
                                        .frame(Frame::NONE)
                                        .margin(Margin::ZERO)
                                        .hint_text(
                                            egui::RichText::new(hint)
                                                .color(palette.dim)
                                                .font(theme::regular(BODY_SIZE)),
                                        )
                                        .font(theme::regular(BODY_SIZE))
                                        .text_color(palette.text)
                                        .desired_rows(1)
                                        .desired_width(f32::INFINITY)
                                        .return_key(if enter_sends {
                                            Some(KeyboardShortcut::new(
                                                Modifiers::SHIFT,
                                                Key::Enter,
                                            ))
                                        } else {
                                            Some(KeyboardShortcut::new(Modifiers::NONE, Key::Enter))
                                        })
                                        .layouter(&mut layouter)
                                        .show(ui);
                                    for (start, length, cluster) in &clusters {
                                        let left = output
                                            .galley
                                            .pos_from_cursor(egui::text::CCursor::new(*start));
                                        let right = output.galley.pos_from_cursor(
                                            egui::text::CCursor::new(start + length),
                                        );
                                        // Skip emoji clusters split across rows.
                                        if (left.top() - right.top()).abs() > 1.0 {
                                            continue;
                                        }
                                        let rect = Rect::from_min_max(
                                            left.left_top(),
                                            egui::pos2(right.left(), left.bottom()),
                                        )
                                        .translate(output.galley_pos.to_vec2());
                                        crate::emoji::paint_cluster(ui, cluster, rect);
                                    }
                                    let response = &output.response.response;
                                    if response.changed() {
                                        app.actions.push(Action::Composing {
                                            chat: chat.id.clone(),
                                            composing: true,
                                        });
                                    }
                                    let cursor = output
                                        .cursor_range
                                        .map(|range| range.primary.index.0)
                                        .unwrap_or_else(|| app.composer.chars().count());
                                    if layout.edited(
                                        app,
                                        chat,
                                        cursor,
                                        response.changed(),
                                        (typed_colon, typed_at),
                                    ) {
                                        response.request_focus();
                                    }
                                });
                        });
                    let buttons = layout.buttons(
                        app.editing.is_some(),
                        !app.pending.is_empty(),
                        !app.composer.trim().is_empty(),
                    );
                    for (role, caption) in buttons.iter() {
                        match role {
                            Role::Record => {
                                if theme::circle_button(
                                    ui,
                                    Icon::Mic,
                                    button_width,
                                    palette.surface,
                                    palette.surface_hover,
                                    palette.secondary,
                                    caption,
                                )
                                .clicked()
                                {
                                    app.actions.push(Action::StartRecording);
                                }
                            }
                            Role::Confirm | Role::Disabled | Role::Send => {
                                let (fill, hover, icon) = if role == Role::Disabled {
                                    (palette.surface, palette.surface_hover, palette.dim)
                                } else {
                                    (palette.accent, palette.accent_hover, palette.on_accent)
                                };
                                let glyph = if role == Role::Send {
                                    Icon::Send
                                } else {
                                    Icon::Check
                                };
                                if theme::circle_button(
                                    ui,
                                    glyph,
                                    button_width,
                                    fill,
                                    hover,
                                    icon,
                                    caption,
                                )
                                .clicked()
                                {
                                    send_click = role != Role::Disabled;
                                }
                            }
                            Role::Keyboard => {
                                let shortcut = super::keys::label("Ctrl+/");
                                let hint = format!("{caption} ({shortcut})");
                                if theme::icon_button(
                                    ui,
                                    Icon::Keyboard,
                                    20.,
                                    palette.secondary,
                                    palette.text,
                                    &hint,
                                )
                                .clicked()
                                {
                                    app.actions.push(Action::ShowDialog(Dialog::Shortcuts));
                                }
                            }
                            _ => {}
                        }
                    }
                },
            );
            // Keep the action tied to this chat, this input and this frame.
            if send_key || send_click {
                let files = !app.pending.is_empty();
                let editing = app.editing.is_some();
                let text = !app.composer.trim().is_empty();
                match layout.submit(true, text, files, editing) {
                    1 if (text || files) && (!files || editing) => {
                        app.actions.push(Action::SendText {
                            chat: chat.id.clone(),
                            text: std::mem::take(&mut app.composer),
                            quoting: app.reply_to.clone(),
                        });
                    }
                    2 if files && !editing => {
                        app.actions.push(Action::SendPending {
                            chat: chat.id.clone(),
                            caption: std::mem::take(&mut app.composer),
                        });
                    }
                    _ => return,
                }
                app.focus_composer = true;
            }
        });
}

fn edit_strip(app: &mut App, ui: &mut egui::Ui, title: &str, cancel: &str) {
    let palette = app.palette;
    Frame::new()
        .fill(palette.surface)
        .corner_radius(CornerRadius::same(theme::RADIUS))
        .inner_margin(Margin::symmetric(10, 6))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                theme::icon(ui, Icon::Pencil, 16.0, palette.accent);
                theme::text(ui, title, theme::semibold(12.5), palette.accent);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if theme::icon_button(
                        ui,
                        Icon::X,
                        16.0,
                        palette.secondary,
                        palette.text,
                        cancel,
                    )
                    .clicked()
                    {
                        app.actions.push(Action::CancelEdit);
                    }
                });
            });
        });
    ui.add_space(6.0);
}

fn reply_strip(app: &mut App, ui: &mut egui::Ui, quoted: &Message, title: &str, cancel: &str) {
    let palette = app.palette;
    let who = if quoted.from_me {
        "You".to_owned()
    } else {
        app.display_name_or(&quoted.sender, quoted.sender_name.as_deref())
    };
    let summary = markup::plain(&quoted.summary(), &app.mention_list(quoted));
    Frame::new()
        .fill(palette.surface)
        .corner_radius(CornerRadius::same(theme::RADIUS))
        .inner_margin(Margin::symmetric(10, 6))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                let (bar, _) = ui.allocate_exact_size(vec2(3.0, 34.0), Sense::hover());
                ui.painter().rect_filled(bar, 2.0, palette.accent);
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 1.0;
                    ui.set_max_width(ui.available_width() - 40.0);
                    widgets::rich_text(
                        ui,
                        &format!("{title} {who}"),
                        theme::semibold(12.5),
                        palette.accent,
                    );
                    widgets::rich_text(ui, &summary, theme::regular(12.5), palette.secondary);
                });
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if theme::icon_button(
                        ui,
                        Icon::X,
                        16.0,
                        palette.secondary,
                        palette.text,
                        cancel,
                    )
                    .clicked()
                    {
                        app.actions.push(Action::CancelReply);
                    }
                });
            });
        });
    ui.add_space(6.0);
}

/// App data needed while drawing a checked-out conversation.
struct View<'a> {
    layout: host::Layout,
    palette: Palette,
    chat: &'a Chat,
    me: Option<&'a str>,
    auto_download: bool,
    /// Show avatars for all incoming messages, not only groups.
    pictures: bool,
    anchor: Option<&'a str>,
    /// Resolves a name with the message's stored name as fallback.
    names_or: &'a dyn Fn(&str, Option<&str>) -> String,
    /// Resolves mention names without replacing our name with "You".
    mention_names: &'a dyn Fn(&str) -> String,
    avatars: &'a HashMap<String, Option<PathBuf>>,
    now: i64,
    player: &'a crate::audio::Player,
    video: &'a crate::video::Player,
    video_visible: &'a std::cell::Cell<bool>,
    /// Sites whose video links play in place; other links stay links.
    inline_sites: crate::tiktok::Sites,
    tiktok: &'a HashMap<String, crate::tiktok::Load>,
    copy_rows: &'a Mutex<Vec<Arc<crate::transcript::Row>>>,
    layout_pending: &'a std::cell::Cell<bool>,
    capture_selection: &'a std::cell::Cell<bool>,
    selection: &'a std::cell::RefCell<Option<rows::Selection>>,
}

fn messages(app: &mut App, ui: &mut egui::Ui, chat: &Chat, layout: host::Layout) {
    let palette = app.palette;
    // Check out the conversation while drawing rows and collecting actions.
    let mut conversation = app.conversations.remove(&chat.id).unwrap_or_default();
    let typing = app.typing_in(&chat.id);
    let mut avatars = HashMap::new();
    if chat.is_group() || app.settings.show_sender_pictures {
        // Borrow the ids: only one String per distinct sender is allocated.
        let mut senders: HashSet<&str> = conversation
            .messages
            .iter()
            .filter(|message| !message.from_me)
            .map(|message| message.sender.as_str())
            .collect();
        // A typing participant may not have a visible message.
        senders.extend(typing.iter().map(|(id, _)| id.as_str()));
        for sender in senders {
            let picture = app.avatar(sender);
            avatars.insert(sender.to_owned(), picture);
        }
    }
    let layout_pending = std::cell::Cell::new(false);
    let capture_selection = std::cell::Cell::new(false);
    let selection = std::cell::RefCell::new(None);
    let video_visible = std::cell::Cell::new(false);
    let names_or = |id: &str, hint: Option<&str>| app.display_name_or(id, hint);
    let mention_names = |id: &str| app.mention_name(id);
    let view = View {
        layout,
        palette,
        chat,
        me: app.me.as_deref(),
        auto_download: app.settings.auto_download,
        pictures: app.settings.show_sender_pictures,
        anchor: if conversation.loading_older || conversation.fetching_phone {
            None
        } else {
            app.scroll_anchor.as_deref()
        },
        names_or: &names_or,
        mention_names: &mention_names,
        avatars: &avatars,
        now: crate::util::now(),
        player: &app.player,
        video: &app.video,
        video_visible: &video_visible,
        inline_sites: app.settings.inline_sites(),
        tiktok: &app.tiktok,
        copy_rows: app.copy_rows.as_ref(),
        layout_pending: &layout_pending,
        capture_selection: &capture_selection,
        selection: &selection,
    };
    let mut actions = Vec::new();
    let mut anchored = false;
    let scroll_to_bottom = app.scroll_to_bottom;
    #[cfg(feature = "demo")]
    let benchmark_scroll = ui
        .ctx()
        .data(|data| data.get_temp::<bool>(egui::Id::new("benchmark-scroll")))
        .unwrap_or(false);
    #[cfg(feature = "demo")]
    let scroll_to_bottom = scroll_to_bottom && !benchmark_scroll;
    let app_pictures = app.settings.show_sender_pictures;
    // egui drops cross-widget selections when either endpoint is absent.
    // Keep all text registered throughout a drag and until selection is cleared.
    let selecting = ui
        .ctx()
        .plugin::<egui::text_selection::LabelSelectionState>()
        .lock()
        .has_selection();
    #[cfg(any(test, feature = "demo"))]
    let full_layout = ui.ctx().data(|data| {
        data.get_temp::<bool>(egui::Id::new("full-message-layout"))
            .unwrap_or(false)
    });
    #[cfg(not(any(test, feature = "demo")))]
    let full_layout = false;
    let direct_input =
        ui.input(|input| input.pointer.any_down() || input.smooth_scroll_delta.y != 0.);
    let frame_flags = u32::from(scroll_to_bottom)
        | (u32::from(app.at_bottom) << 1)
        | (u32::from(view.anchor.is_some()) << 2)
        | (u32::from(direct_input) << 3)
        | (u32::from(full_layout) << 5);
    let contact_names = app.settings.names_from_contacts;
    let inline_sites = app.settings.inline_sites();
    // Do not animate programmatic scrolling. Pending animations can delay a
    // later request to reach the end.
    let mut edge_scrolled_up = false;
    let scroll_salt = ("messages", &chat.id);
    let scroll_id = ui.make_persistent_id(egui::IdSalt::new(scroll_salt));
    let previous_offset =
        egui::scroll_area::State::load(ui.ctx(), scroll_id).map_or(0.0, |state| state.offset.y);
    let mut output = egui::ScrollArea::vertical()
        .id_salt(scroll_salt)
        .auto_shrink([false, false])
        .stick_to_bottom(true)
        .animated(false)
        .show(ui, |ui| {
            // Scroll while selecting near an edge. `scroll_with_delta` also
            // releases stick-to-bottom; setting the offset directly does not.
            let viewport = ui.clip_rect();
            #[cfg(feature = "demo")]
            if benchmark_scroll {
                ui.scroll_with_delta_animation(
                    vec2(0.0, 80.0),
                    egui::style::ScrollAnimation::none(),
                );
            }
            *app.selection_view.lock().unwrap_or_else(|p| p.into_inner()) = Some(viewport);
            let held_inside = ui.input(|input| {
                input.pointer.primary_down()
                    && input.pointer.press_origin().is_some_and(|origin| {
                        let mut point=origin;
                        crate::desktop_text::selection(viewport,1,&mut point)&1!=0
                    })
            });
            let selecting = selecting || held_inside;
            if held_inside && let Some(pointer) = ui.input(|input| input.pointer.latest_pos()) {
                let dt = ui.input(|input| input.stable_dt);
                let delta = layout.edge(pointer.y,viewport,dt);
                if delta != 0.0 {
                    if delta < 0.0 {
                        edge_scrolled_up = true;
                    }
                    ui.scroll_with_delta_animation(
                        vec2(0.0, -delta),
                        egui::style::ScrollAnimation::none(),
                    );
                    ui.ctx().request_repaint();
                }
            }
            Frame::new()
                .inner_margin(Margin::symmetric(18, 10))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.spacing_mut().item_spacing.y = 3.0;
                    top_of_history(ui, &palette, &conversation, chat, &mut actions);
                    let heights = &mut conversation.row_heights;
                    heights.prepare(
                        ui.available_width(),
                        ui.ctx().pixels_per_point(),
                        chat.is_group() || app_pictures,
                        contact_names,
                        inline_sites,
                    );
                    let old_anchor = heights.anchor.clone();
                    let mut pass=Window::new(viewport,old_anchor.as_ref().map_or(0.,|(_,y)|*y),
                        frame_flags|(u32::from(selecting)<<4));
                    let mut previous: Option<&Message> = None;
                    let mut laid_out = 0usize;
                    for (index,message) in conversation.messages.iter().enumerate() {
                        let previous_id = previous.map(|row| row.id.as_str());
                        let top = ui.cursor().top();
                        let origin = pos2(ui.max_rect().left(), top);
                        layout_pending.set(false);
                        let (stored,height,bytes)=heights.probe(&message.id,previous_id);
                        let flags=stored
                            |(u32::from(old_anchor.as_ref().is_some_and(|(id,_)|id==&message.id))<<5)
                            |(u32::from(view.anchor==Some(message.id.as_str()))<<6)
                            |(u32::from(matches!(&message.content,Content::Image{media,..} if media.path.is_some()))<<7);
                        let plan=pass.row(top,height,bytes,flags);
                        if !plan.draw() {
                            if plan.forget() {
                                heights.mark_skipped(&message.id);
                                ui.ctx().data_mut(|data| {
                                    let id = bubble_id(&chat.id, &message.id);
                                    data.remove::<Rect>(id.with("rect"));
                                    #[cfg(any(test, feature = "demo"))]
                                    data.remove::<Rect>(id.with("body"));
                                });
                            }
                            if plan.replay() && let Some(selection) = heights.selection(&message.id) {
                                selection.register(ui, origin);
                                view.copy_rows
                                    .lock()
                                    .unwrap_or_else(|p| p.into_inner())
                                    .push(Arc::clone(&selection.transcript));
                            }
                            ui.add_space(height);
                        } else {
                            capture_selection.set(plan.capture());
                            selection.replace(None);
                            // Explicit IDs keep selection endpoints stable even if
                            // earlier history is inserted during a selection.
                            ui.scope_builder(
                                egui::UiBuilder::new()
                                    .id(bubble_id(&chat.id, &message.id).with("row")),
                                |ui| {
                                    laid_out += 1;
                                    let new_day = previous.is_none_or(|previous| {
                                        crate::util::day_key(previous.timestamp)
                                            != crate::util::day_key(message.timestamp)
                                    });
                                    if new_day {
                                        ui.add_space(8.0);
                                        ui.vertical_centered(|ui| {
                                            widgets::chip(
                                                ui,
                                                &palette,
                                                &crate::util::day_label(message.timestamp),
                                            );
                                        });
                                        ui.add_space(4.0);
                                    }
                                    let parts=layout.bubble(ui.available_width(),chat.is_group(),app_pictures,new_day,message,previous);
                                    if let Some(response) =
                                        bubble(ui, &view, message, parts, &mut actions)
                                        && view.anchor == Some(message.id.as_str())
                                    {
                                        response.scroll_to_me(Some(Align::Center));
                                        anchored = true;
                                    }
                                },
                            );
                        }
                        let bottom = ui.cursor().top();
                        if plan.draw() {
                            if layout_pending.get() {
                                heights.invalidate(&message.id);
                            } else {
                                heights.set(&message.id, previous_id, bottom - top);
                                if let Some(selection) = selection.take() {
                                    heights
                                        .set_selection(&message.id, selection.relative_to(origin));
                                }
                            }
                        }
                        pass.observe(index,bottom);
                        previous = Some(message);
                    }
                    heights.anchor=match pass.anchor(){
                        Anchor::Correct(delta)=>{
                            ui.scroll_with_delta_animation(vec2(0.,delta),egui::style::ScrollAnimation::none());
                            ui.ctx().request_repaint();
                            old_anchor
                        }
                        Anchor::Visible(index,y)=>Some((conversation.messages[index].id.clone(),y)),
                        Anchor::Empty=>None,
                    };
                    heights.changed = false;
                    // Offline performance/regression probes use a count, never message text.
                    #[cfg(any(test, feature = "demo"))]
                    ui.ctx().data_mut(|data| {
                        data.insert_temp(egui::Id::new("message-layout-count"), laid_out)
                    });
                    #[cfg(not(any(test, feature = "demo")))]
                    let _ = laid_out;
                    if !typing.is_empty() {
                        typing_bubble(ui, &view, &typing);
                    }
                    ui.add_space(4.0);
                });
        });
    // Keep the view at the end while initial content expands, until the user
    // scrolls with the wheel, trackpad, or scrollbar.
    let bar = Rect::from_min_max(
        pos2(output.inner_rect.right() - 16.0, output.inner_rect.top()),
        output.inner_rect.right_bottom(),
    );
    let reader_scrolled = ui.input(|input| {
        input.smooth_scroll_delta.y != 0.0
            || input
                .raw
                .events
                .iter()
                .any(|event| matches!(event, egui::Event::MouseWheel { .. }))
            || (input.pointer.primary_down()
                && input
                    .pointer
                    .interact_pos()
                    .is_some_and(|pos| bar.contains(pos)))
    });
    let anchor = app.scroll_anchor.as_deref();
    let oldest = anchor.is_some_and(|id| {
        conversation
            .messages
            .first()
            .is_some_and(|first| first.id == id)
    });
    let moved = anchor.is_some_and(|id| {
        conversation
            .row_heights
            .anchor
            .as_ref()
            .is_some_and(|(row, _)| row != id)
    });
    let present = anchor.is_some_and(|id| conversation.message(id).is_some());
    let flags = u32::from(conversation.complete)
        | (u32::from(conversation.loading_older) << 1)
        | (u32::from(conversation.fetching_phone) << 2)
        | (u32::from(conversation.phone_exhausted) << 3)
        | (u32::from(scroll_to_bottom) << 4)
        | (u32::from(reader_scrolled) << 5)
        | (u32::from(edge_scrolled_up) << 6)
        | (u32::from(anchored) << 7)
        | (u32::from(anchor.is_some()) << 8)
        | (u32::from(oldest) << 9)
        | (u32::from(moved) << 10)
        | (u32::from(present) << 11)
        | (u32::from(!conversation.messages.is_empty()) << 12);
    let decision = Window::scroll(
        flags,
        previous_offset,
        output.state.offset.y,
        output.inner_rect.height(),
        output.content_size.y,
    );
    if let Some(offset) = decision.offset {
        output.state.offset.y = offset;
        output.state.store(ui.ctx(), output.id);
        ui.ctx().request_repaint();
    }
    #[cfg(feature = "demo")]
    ui.ctx().data_mut(|data| {
        data.insert_temp(
            egui::Id::new("message-scroll-offset"),
            output.state.offset.y,
        )
    });
    // Drawing can add selection geometry to the conversation's memory budget.
    conversation.cached_bytes = None;
    app.conversations.insert(chat.id.clone(), conversation);
    app.at_bottom = decision.at_bottom;
    if decision.release_bottom {
        app.scroll_to_bottom = false;
    }
    if decision.clear_jump {
        app.scroll_anchor = None;
    }
    if decision.load_older {
        actions.push(Action::LoadOlder(chat.id.clone()));
    }
    if !video_visible.get()
        && app.video_preview.is_none()
        && let Some(active) = app.video.active().filter(|active| active.is_playing())
    {
        actions.push(Action::PauseVideo {
            chat: active.chat.clone(),
            message: active.message.clone(),
        });
    }
    app.actions.extend(actions);
    // Show a return-to-bottom button while reading older messages.
    if !decision.at_bottom {
        let rect = output.inner_rect;
        let center = pos2(rect.right() - 34.0, rect.bottom() - 34.0);
        let button = Rect::from_center_size(center, Vec2::splat(40.0));
        let mut child = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(button)
                .layout(Layout::centered_and_justified(egui::Direction::LeftToRight)),
        );
        let unread = app.chat(&chat.id).map_or(0, |chat| chat.unread);
        if theme::circle_button(
            &mut child,
            Icon::ArrowDown,
            40.0,
            palette.overlay,
            palette.surface_hover,
            palette.text,
            "Newest message",
        )
        .clicked()
        {
            app.actions.push(Action::ScrollToBottom);
        }
        if unread > 0 {
            widgets::badge(
                ui,
                &palette,
                pos2(center.x + 14.0, center.y - 16.0),
                unread,
                false,
            );
        }
    }
}

/// Loading state above the oldest visible message.
fn top_of_history(
    ui: &mut egui::Ui,
    palette: &Palette,
    conversation: &Conversation,
    _chat: &Chat,
    _actions: &mut [Action],
) {
    ui.vertical_centered(|ui| {
        if !conversation.complete {
            if conversation.loading_older {
                theme::spinner(ui, 18.0, palette.accent);
            } else {
                ui.add_space(18.0);
            }
        } else if conversation.fetching_phone {
            ui.horizontal(|ui| {
                let width = 260.0;
                ui.add_space((ui.available_width() - width).max(0.0) / 2.0);
                theme::spinner(ui, 16.0, palette.accent);
                theme::text(
                    ui,
                    "Loading older messages from your phone…",
                    theme::regular(12.5),
                    palette.secondary,
                );
            });
        } else if conversation.messages.is_empty() {
            ui.add_space(24.0);
            if conversation.fetching_phone {
                widgets::chip(ui, palette, "Loading messages from your phone…");
            } else {
                widgets::chip(ui, palette, "No messages here yet");
            }
        } else {
            ui.add_space(6.0);
        }
    });
}

/// Typing indicator with stacked avatars and animated dots.
fn typing_bubble(ui: &mut egui::Ui, view: &View<'_>, typers: &[(String, String)]) {
    let palette = view.palette;
    ui.horizontal(|ui| {
        if view.chat.is_group() || view.pictures {
            let count = typers.len().min(3);
            let step = SENDER_AVATAR * 0.6;
            let width = SENDER_AVATAR + step * (count.saturating_sub(1)) as f32;
            let (rect, _) = ui.allocate_exact_size(vec2(width, SENDER_AVATAR), Sense::hover());
            if ui.is_rect_visible(rect) {
                for (index, (id, name)) in typers.iter().take(count).enumerate() {
                    let avatar = Rect::from_min_size(
                        rect.min + vec2(step * index as f32, 0.0),
                        Vec2::splat(SENDER_AVATAR),
                    );
                    if index > 0 {
                        // Outline overlapping avatars with the chat background.
                        ui.painter().circle_filled(
                            avatar.center(),
                            SENDER_AVATAR / 2.0 + 1.5,
                            palette.chat,
                        );
                    }
                    widgets::paint_avatar(
                        ui,
                        &palette,
                        avatar,
                        name.trim_start_matches('~'),
                        id,
                        view.avatars.get(id).and_then(|picture| picture.as_deref()),
                    );
                }
            }
            ui.add_space(2.0);
        }
        Frame::new()
            .fill(palette.bubble_in)
            .corner_radius(CornerRadius::same(10))
            .inner_margin(Margin::symmetric(12, 9))
            .show(ui, |ui| typing_dots(ui, &palette));
    });
}

fn typing_dots(ui: &mut egui::Ui, palette: &Palette) {
    let radius = 3.0;
    let gap = 5.0;
    let lift = 3.0;
    let (rect, _) = ui.allocate_exact_size(
        vec2(radius * 6.0 + gap * 2.0, radius * 2.0 + lift),
        Sense::hover(),
    );
    if !ui.is_rect_visible(rect) {
        return;
    }
    animation::keep_moving(ui.ctx());
    let time = ui.input(|input| input.time);
    for index in 0..3 {
        let wave = ((time * std::f64::consts::TAU / 1.2) - f64::from(index) * 0.9).sin() as f32;
        let rise = wave.max(0.0);
        let center = pos2(
            rect.left() + radius + (radius * 2.0 + gap) * index as f32,
            rect.bottom() - radius - rise * lift,
        );
        ui.painter().circle_filled(
            center,
            radius,
            palette.secondary.gamma_multiply(0.45 + 0.55 * rise),
        );
    }
}

/// Draws a message row and returns its bubble response for scrolling.
fn bubble(
    ui: &mut egui::Ui,
    view: &View<'_>,
    message: &Message,
    parts: host::Bubble,
    actions: &mut Vec<Action>,
) -> Option<egui::Response> {
    let own = message.from_me;
    let with_avatar = parts.avatar;
    let show_sender = parts.sender;
    let max_width = parts.width;
    let mut response = None;
    ui.with_layout(
        Layout::top_down(if own { Align::Max } else { Align::Min }),
        |ui| {
            if with_avatar {
                ui.horizontal_top(|ui| {
                    let (rect, avatar) =
                        ui.allocate_exact_size(Vec2::splat(SENDER_AVATAR), Sense::click());
                    if show_sender
                        && avatar
                            .on_hover_cursor(egui::CursorIcon::PointingHand)
                            .clicked()
                    {
                        actions.push(Action::ShowDialog(Dialog::ChatInfo(message.sender.clone())));
                    }
                    if show_sender && ui.is_rect_visible(rect) {
                        let name = (view.names_or)(&message.sender, message.sender_name.as_deref());
                        widgets::paint_avatar(
                            ui,
                            &view.palette,
                            rect,
                            name.trim_start_matches('~'),
                            &message.sender,
                            view.avatars
                                .get(&message.sender)
                                .and_then(|picture| picture.as_deref()),
                        );
                    }
                    // Keep bubble content vertically laid out inside the row.
                    ui.vertical(|ui| {
                        response = Some(bubble_frame(
                            ui,
                            view,
                            message,
                            parts.label,
                            max_width,
                            actions,
                        ));
                    });
                });
            } else {
                response = Some(bubble_frame(
                    ui,
                    view,
                    message,
                    parts.label,
                    max_width,
                    actions,
                ));
            }
            if !message.reactions.is_empty() {
                ui.add_space(-7.0);
                ui.horizontal(|ui| {
                    if with_avatar {
                        ui.add_space(SENDER_AVATAR + 8.0);
                    }
                    reactions(ui, view, message, actions);
                });
                ui.add_space(2.0);
            }
        },
    );
    response
}

/// Clamps message-selection drags to the view while the pointer is outside it.
/// This keeps a row under the pointer during edge scrolling. The input hook
/// adjusts positions before egui processes them, using the previous frame's
/// view rectangle.
pub struct SelectionLeash {
    pub view: std::sync::Arc<std::sync::Mutex<Option<Rect>>>,
    holding: bool,
}

impl SelectionLeash {
    pub fn new(view: std::sync::Arc<std::sync::Mutex<Option<Rect>>>) -> Self {
        Self {
            view,
            holding: false,
        }
    }
}

impl egui::plugin::Plugin for SelectionLeash {
    fn debug_name(&self) -> &'static str {
        "whatsapp-selection-leash"
    }

    fn input_hook(&mut self, _ctx: &egui::Context, input: &mut egui::RawInput) {
        let Some(view) = *self.view.lock().unwrap_or_else(|p| p.into_inner()) else {
            self.holding = false;
            return;
        };
        input.events.retain_mut(|event| {
            let mut gone = egui::Pos2::ZERO;
            let (kind, pos) = match event {
                egui::Event::PointerMoved(pos) => (0, pos),
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    ..
                } => (if *pressed { 1 } else { 2 }, pos),
                egui::Event::PointerGone => (3, &mut gone),
                _ => return true,
            };
            let plan =
                crate::desktop_text::selection(view, kind | (u32::from(self.holding) << 2), pos);
            self.holding = plan & 1 != 0;
            plan & 2 == 0
        });
    }
}

/// Builds the transcript row used when copying across messages.
fn transcript_row(
    view: &View<'_>,
    message: &Message,
    body: String,
    placements: Vec<String>,
) -> crate::transcript::Row {
    let who = if message.from_me {
        (view.mention_names)(&message.sender)
    } else {
        (view.names_or)(&message.sender, message.sender_name.as_deref())
    };
    let marker = match &message.content {
        Content::Image { .. } => Some("[photo]".to_owned()),
        Content::Video { gif: true, .. } => Some("[GIF]".to_owned()),
        Content::Video { .. } => Some("[video]".to_owned()),
        Content::Audio {
            voice_note: true,
            seconds,
            ..
        } => Some(match seconds {
            Some(seconds) => format!("[voice message, {}]", crate::util::duration(*seconds)),
            None => "[voice message]".to_owned(),
        }),
        Content::Audio { .. } => Some("[audio]".to_owned()),
        Content::Document { file_name, .. } => Some(format!("[document: {file_name}]")),
        Content::Sticker { .. } => Some("[sticker]".to_owned()),
        Content::Location { .. } => Some("[location]".to_owned()),
        Content::Contact { display_name, .. } => Some(format!("[contact: {display_name}]")),
        Content::Poll { question, .. } => Some(format!("[poll: {question}]")),
        Content::ViewOnce { what, .. } => Some(format!("[{}]", what.label().to_lowercase())),
        _ => None,
    };
    let reactions = if message.reactions.is_empty() {
        String::new()
    } else {
        let listed: Vec<String> = message
            .reactions
            .iter()
            .map(|reaction| {
                format!(
                    "{} {}",
                    reaction.emoji,
                    (view.names_or)(&reaction.sender, None)
                )
            })
            .collect();
        format!(" ({})", listed.join(", "))
    };
    let quote = message.quoted.as_ref().map(|quoted| {
        let name = quoted
            .sender_name
            .clone()
            .unwrap_or_else(|| (view.names_or)(&quoted.sender, None));
        let summary = quoted.summary.clone();
        let short: String = summary.chars().take(48).collect();
        let cut = if summary.chars().count() > 48 {
            "…"
        } else {
            ""
        };
        format!("(replying to {name}: \"{short}{cut}\")")
    });
    crate::transcript::Row {
        header: format!("[{}] {}: ", crate::util::copy_stamp(message.timestamp), who),
        body,
        placements,
        marker,
        reactions,
        quote,
    }
}

/// Selection-scroll distance based on pointer proximity to the view edge.
pub fn edge_scroll(pointer: f32, top: f32, bottom: f32) -> f32 {
    const EDGE: f32 = 36.0;
    const PACE: f32 = 0.3;
    if pointer < top + EDGE {
        -(top + EDGE - pointer).min(EDGE * 1.5) * PACE
    } else if pointer > bottom - EDGE {
        (pointer - (bottom - EDGE)).min(EDGE * 1.5) * PACE
    } else {
        0.0
    }
}

/// [`edge_scroll`] scaled by the frame time, so the selection scrolls at the
/// same speed whatever the frame rate (repaints are not vsync-limited).
pub fn edge_scroll_step(pointer: f32, top: f32, bottom: f32, dt: f32) -> f32 {
    // `edge_scroll` is the step for one 60 fps frame; a stall moves at most three.
    edge_scroll(pointer, top, bottom) * dt.clamp(0.0, 0.05) * 60.0
}

/// Stable message-bubble id used by interaction tests.
pub fn bubble_id(chat: &str, message: &str) -> egui::Id {
    egui::Id::new(("bubble", chat, message))
}

/// Draws a message bubble and its menu.
fn bubble_frame(
    ui: &mut egui::Ui,
    view: &View<'_>,
    message: &Message,
    show_sender: bool,
    max_width: f32,
    actions: &mut Vec<Action>,
) -> egui::Response {
    let palette = view.palette;
    let own = message.from_me;
    let body = body::Body::new(view, message);
    let fill = if body.plan.has(22) {
        Color32::TRANSPARENT
    } else if own {
        palette.bubble_out
    } else {
        palette.bubble_in
    };
    // Register the bubble from its previous rect before its contents so inner
    // links, quotes, and attachments win clicks. The bubble handles right-click.
    let bubble_id = bubble_id(&view.chat.id, &message.id);
    // Store the final rect separately. Reusing the early response would keep
    // the first frame's rect.
    let rect_id = bubble_id.with("rect");
    let previous = ui.ctx().data(|data| data.get_temp::<Rect>(rect_id));
    let early = previous.map(|rect| ui.interact(rect, bubble_id, Sense::click()));
    let inner = Frame::new()
        .fill(fill)
        .corner_radius(CornerRadius::same(10))
        .inner_margin(Margin {
            left: 10,
            right: 10,
            top: 6,
            bottom: 5,
        })
        .show(ui, |ui| {
            ui.set_max_width(max_width);
            ui.spacing_mut().item_spacing.y = 4.0;
            if show_sender {
                let name = (view.names_or)(&message.sender, message.sender_name.as_deref());
                let response = widgets::rich_text(
                    ui,
                    &name,
                    theme::semibold(13.0),
                    palette.sender(crate::util::hue(&message.sender)),
                );
                let response = ui
                    .interact(
                        response.rect,
                        ui.id().with(("sender", &message.id)),
                        Sense::click(),
                    )
                    .on_hover_cursor(egui::CursorIcon::PointingHand);
                if response.clicked() {
                    actions.push(Action::ShowDialog(Dialog::ChatInfo(message.sender.clone())));
                }
            }
            if body.plan.has(21) {
                mirrored_row(
                    ui,
                    own,
                    |ui| {
                        theme::icon(ui, Icon::Forward, 14.0, palette.dim);
                    },
                    |ui| {
                        ui.add(
                            egui::Label::new(
                                egui::RichText::new(body.plan.label(21))
                                    .font(theme::regular(12.5))
                                    .italics()
                                    .color(palette.dim),
                            )
                            .selectable(false),
                        );
                    },
                );
            }
            // Cards share the bubble's settled width: at least CARD_WIDTH and
            // no more than the cap. Text spans that width and stays left-aligned.
            // Bubbles without cards use the natural text width.
            let cap = (max_width - 20.0).min(ui.available_width());
            let footer = Footer::measure(ui, view, message);
            let slot = body.draw(ui, view, message, cap, footer.width, actions);
            footer.paint(ui, &palette, message, slot);
        });
    ui.ctx()
        .data_mut(|data| data.insert_temp(rect_id, inner.response.rect));
    let bubble =
        early.unwrap_or_else(|| ui.interact(inner.response.rect, bubble_id, Sense::click()));
    // Read right-click from input because inner widgets own their responses.
    // Open only when no floating layer covers the chat panel.
    let right_clicked = ui.input(|input| {
        input.pointer.secondary_clicked()
            && input
                .pointer
                .interact_pos()
                .is_some_and(|pos| bubble.rect.contains(pos))
    }) && ui
        .input(|input| input.pointer.interact_pos())
        .is_some_and(|pos| {
            ui.ctx()
                .layer_id_at(pos)
                .is_none_or(|layer| layer == bubble.layer_id)
        });
    // Lay out the popup and resolve its labels only while it is visible.
    // Measuring every unopened menu was especially wasteful during scrolling.
    let popup = egui::Popup::menu(&bubble);
    if right_clicked || popup.is_open() {
        let menu = message_menu(view, message);
        let mut quick = menu
            .iter()
            .filter_map(|(role, text)| (role == Role::Reaction).then_some(text))
            .collect::<Vec<_>>();
        if menu.label(Role::Existing).is_some()
            && let Some(mine) = own_reaction(message)
            && !quick.contains(&mine)
        {
            quick.push(mine);
        }
        #[cfg(feature = "demo")]
        assert_eq!(quick, quick_reactions(message));
        let width = widgets::menu_width(
            ui,
            &[
                "Delete for everyone",
                "Show in folder",
                "Delivered Yesterday at 20:45",
            ],
            true,
        )
        .max(quick.len() as f32 * 36. + 12.);
        popup
            .open_memory(if right_clicked {
                Some(egui::SetOpenCommand::Bool(true))
            } else if bubble.clicked() {
                Some(egui::SetOpenCommand::Bool(false))
            } else {
                None
            })
            .at_pointer_fixed()
            .width(width)
            .frame(widgets::menu_frame(&palette))
            .show(|ui| {
                context_menu(ui, view, message, actions, &menu, &quick);
            });
    }
    // Store this frame's final rect for later scrolling.
    inner.response
}

/// Minimum shared width for cards inside message bubbles.
const CARD_WIDTH: f32 = 320.0;

fn quote_block(
    ui: &mut egui::Ui,
    view: &View<'_>,
    message: &Message,
    quoted: &crate::model::Quoted,
    width: f32,
    actions: &mut Vec<Action>,
) {
    let palette = view.palette;
    let who = if view.me == Some(quoted.sender.as_str()) {
        "You".to_owned()
    } else {
        (view.names_or)(&quoted.sender, quoted.sender_name.as_deref())
    };
    let summary = markup::plain(&quoted.summary, &mentions_of(view, &quoted.mentions));
    let response = Frame::new()
        .fill(palette.window.gamma_multiply(0.35))
        .corner_radius(CornerRadius::same(6))
        .inner_margin(Margin {
            left: 8,
            right: 10,
            top: 5,
            bottom: 5,
        })
        .show(ui, |ui| {
            // Include frame margins in the settled width. Use a bounded,
            // left-aligned layout because own bubbles inherit right-to-left flow.
            ui.allocate_ui_with_layout(
                vec2(width - 18.0, 0.0),
                Layout::top_down(Align::Min),
                |ui| {
                    ui.set_width(width - 18.0);
                    ui.horizontal(|ui| {
                        let (bar, _) = ui.allocate_exact_size(vec2(3.0, 30.0), Sense::hover());
                        ui.painter().rect_filled(bar, 2.0, palette.accent);
                        ui.vertical(|ui| {
                            ui.spacing_mut().item_spacing.y = 1.0;
                            // Use the space beside the quote bar and gap.
                            ui.set_width(width - 29.0);
                            widgets::rich_text(ui, &who, theme::semibold(12.5), palette.accent);
                            widgets::rich_text(
                                ui,
                                &summary,
                                theme::regular(12.5),
                                palette.secondary,
                            );
                        });
                    });
                },
            );
        })
        .response;
    let response = ui
        .interact(
            response.rect,
            ui.id().with(("quote", &message.id, &quoted.id)),
            Sense::click(),
        )
        .on_hover_cursor(egui::CursorIcon::PointingHand);
    if response.clicked() {
        actions.push(Action::ScrollTo(quoted.id.clone()));
    }
}

/// Keeps row contents left-to-right inside right-aligned own bubbles.
fn mirrored_row(
    ui: &mut egui::Ui,
    own: bool,
    first: impl FnOnce(&mut egui::Ui),
    second: impl FnOnce(&mut egui::Ui),
) {
    ui.horizontal(|ui| {
        if own {
            second(ui);
            first(ui);
        } else {
            first(ui);
            second(ui);
        }
    });
}

/// Shape the footer once. Its exact widths are shared by the card, the
/// message body and the final timestamp. No second pass formats the time.
struct Footer {
    time: Arc<egui::Galley>,
    edited: Option<Arc<egui::Galley>>,
    width: f32,
    tick_width: f32,
    edit_width: f32,
}
impl Footer {
    fn measure(ui: &egui::Ui, view: &View<'_>, message: &Message) -> Self {
        let font = theme::regular(11.);
        let time = ui.painter().layout_no_wrap(
            crate::util::clock(message.timestamp),
            font.clone(),
            view.palette.secondary,
        );
        let edited = message.edited.then(|| {
            ui.painter()
                .layout_no_wrap("edited".to_owned(), font, view.palette.dim)
        });
        let [width, tick_width, edit_width] = view.layout.footer(
            time.size().x,
            edited.as_ref().map(|g| g.size().x),
            message.from_me,
        );
        Self {
            time,
            edited,
            width,
            tick_width,
            edit_width,
        }
    }
    fn paint(self, ui: &mut egui::Ui, palette: &Palette, message: &Message, slot: Option<Rect>) {
        let Self {
            time,
            edited,
            width,
            tick_width,
            edit_width,
        } = self;
        let rect = match slot {
            Some(slot) => slot,
            None => {
                let row_width = ui.min_rect().width().max(width);
                let (rect, _) = ui.allocate_exact_size(vec2(row_width, 15.0), Sense::hover());
                rect
            }
        };
        let mut x = rect.right();
        if message.from_me {
            let ticks = Rect::from_center_size(pos2(x - 7.5, rect.center().y), Vec2::splat(15.0));
            widgets::ticks(ui, palette, ticks, message.status);
            x -= tick_width;
        }
        x -= time.size().x;
        ui.painter().galley(
            pos2(x, rect.center().y - time.size().y / 2.0),
            time,
            palette.secondary,
        );
        if let Some(edited) = edited {
            x -= edit_width;
            ui.painter().galley(
                pos2(x, rect.center().y - edited.size().y / 2.0),
                edited,
                palette.dim,
            );
        }
    }
}

fn reactions(ui: &mut egui::Ui, view: &View<'_>, message: &Message, actions: &mut Vec<Action>) {
    let palette = view.palette;
    let groups = view.layout.reactions(&message.reactions);
    ui.spacing_mut().item_spacing.x = 3.;
    for (reaction, group) in message.reactions.iter().zip(groups) {
        if group == 0 {
            continue;
        }
        let count = group >> 1;
        let mine = group & 1 != 0;
        let emoji = &reaction.emoji;
        let label = if count > 1 {
            format!("{emoji} {count}")
        } else {
            emoji.clone()
        };
        let line = widgets::line(ui, &label, theme::regular(13.0), palette.text, 200.0, 1);
        let size = line.size() + vec2(12.0, 6.0);
        let (rect, response) = ui.allocate_exact_size(size, Sense::click());
        if ui.is_rect_visible(rect) {
            ui.painter()
                .rect_filled(rect, rect.height() / 2.0, palette.overlay);
            line.paint(ui, rect.center() - line.size() / 2.0, palette.text);
        }
        let response = response
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .on_hover_ui(|ui| {
                let names = message
                    .reactions
                    .iter()
                    .filter(|r| r.emoji == *emoji)
                    .map(|r| {
                        if r.from_me {
                            "You".to_owned()
                        } else {
                            (view.names_or)(&r.sender, None)
                        }
                    })
                    .collect::<Vec<_>>();
                ui.label(names.join(", "));
            });
        if response.clicked() {
            // Clicking our reaction removes it; clicking another adds it.
            actions.push(Action::React {
                chat: view.chat.id.clone(),
                message: message.id.clone(),
                emoji: if mine { String::new() } else { emoji.clone() },
            });
        }
    }
}

const QUICK_REACTIONS: [&str; 6] = ["👍", "❤️", "😂", "😮", "😢", "🙏"];

/// Our existing reaction to a message.
fn own_reaction(message: &Message) -> Option<&str> {
    message
        .reactions
        .iter()
        .find(|reaction| reaction.from_me)
        .map(|reaction| reaction.emoji.as_str())
}

/// Quick reactions plus our current reaction when needed.
#[cfg(any(feature = "demo", test))]
fn quick_reactions(message: &Message) -> Vec<&str> {
    let mut list = QUICK_REACTIONS.to_vec();
    if let Some(mine) = own_reaction(message)
        && !list.contains(&mine)
    {
        list.push(mine);
    }
    list
}

fn message_menu(view: &View<'_>, message: &Message) -> Controls {
    let age = view.now.saturating_sub(message.timestamp);
    let media = message.content.media();
    let path = media.and_then(|media| media.path.as_deref());
    let copy = matches!(
        &message.content,
        Content::Text { .. }
            | Content::Location { .. }
            | Content::Contact { .. }
            | Content::Image {
                caption: Some(_),
                ..
            }
            | Content::Video {
                caption: Some(_),
                ..
            }
            | Content::Document {
                caption: Some(_),
                ..
            }
    );
    let flags = u32::from(matches!(message.content, Content::Revoked))
        | (u32::from(matches!(message.content, Content::ViewOnce { .. })) << 1)
        | (u32::from(matches!(message.content, Content::Unsupported { .. })) << 2)
        | (u32::from(matches!(message.content, Content::Text { .. })) << 3)
        | (u32::from(copy) << 4)
        | (u32::from(path.is_some()) << 5)
        | (u32::from(matches!(message.content, Content::Image { .. })) << 6)
        | (u32::from(matches!(message.content, Content::Sticker { .. })) << 7)
        | (u32::from(path.and_then(Path::parent).is_some()) << 8)
        | (u32::from(media.is_some()) << 9)
        | (u32::from(message.from_me) << 10)
        | (u32::from(age <= crate::app::EDIT_WINDOW.as_secs() as i64) << 11)
        | (u32::from(age <= crate::app::REVOKE_WINDOW.as_secs() as i64) << 12)
        | (u32::from(message.delivered_at.is_some() || message.status == Delivery::Delivered)
            << 13)
        | (u32::from(message.status == Delivery::Read) << 14)
        | (u32::from(message.status == Delivery::Played) << 15);
    view.layout.menu(flags)
}

fn context_menu(
    ui: &mut egui::Ui,
    view: &View<'_>,
    message: &Message,
    actions: &mut Vec<Action>,
    menu: &Controls,
    quick: &[&str],
) {
    let palette = view.palette;
    let chat = &view.chat.id;
    let mine = own_reaction(message);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 2.0;
        for &emoji in quick {
            let chosen = mine == Some(emoji);
            let line = widgets::line(ui, emoji, theme::regular(20.0), palette.text, 40.0, 1);
            let (rect, response) = ui.allocate_exact_size(Vec2::splat(34.0), Sense::click());
            if chosen {
                ui.painter()
                    .circle_filled(rect.center(), 17.0, palette.surface_active);
                ui.painter()
                    .circle_stroke(rect.center(), 16.0, Stroke::new(1.5, palette.accent));
            } else if response.hovered() {
                ui.painter()
                    .circle_filled(rect.center(), 17.0, palette.surface_hover);
            }
            line.paint(ui, rect.center() - line.size() / 2.0, palette.text);
            let response = response.on_hover_cursor(egui::CursorIcon::PointingHand);
            let response = if chosen {
                response.on_hover_text("Remove your reaction")
            } else {
                response
            };
            if response.clicked() {
                // Selecting our current reaction removes it.
                actions.push(Action::React {
                    chat: chat.clone(),
                    message: message.id.clone(),
                    emoji: if chosen {
                        String::new()
                    } else {
                        emoji.to_owned()
                    },
                });
                ui.close();
            }
        }
    });
    let path = message
        .content
        .media()
        .and_then(|media| media.path.as_deref());
    for (role, caption) in menu.iter() {
        let icon = match role {
            Role::Separator => {
                widgets::menu_separator(ui, &palette);
                continue;
            }
            Role::Reply => Icon::Reply,
            Role::Forward => Icon::Forward,
            Role::CopyText | Role::CopyImage => Icon::Copy,
            Role::Edit => Icon::Pencil,
            Role::Revoke => Icon::Trash,
            Role::Delete => Icon::EyeOff,
            Role::SaveSticker => Icon::Sticker,
            Role::OpenFile => Icon::ExternalLink,
            Role::Folder => Icon::FileText,
            Role::Download => Icon::Download,
            Role::Sent => Icon::Check,
            Role::Delivered | Role::Read | Role::Played => Icon::CheckCheck,
            _ => continue,
        };
        let when = match role {
            Role::Sent => Some(message.timestamp),
            Role::Delivered => message.delivered_at,
            Role::Read | Role::Played => message.read_at,
            _ => None,
        };
        let stamp = when.map(|t| format!("{caption} {}", crate::util::moment_stamp(t)));
        if !widgets::menu_item(
            ui,
            &palette,
            Some(icon),
            stamp.as_deref().unwrap_or(caption),
        ) {
            continue;
        }
        // Resolve identifiers, private paths and untrusted contents only on
        // a local click. Controls cannot provide their own payload or target.
        let action = match role {
            Role::Reply => Action::Reply(message.id.clone()),
            Role::Forward => Action::ShowDialog(Dialog::Forward {
                chat: chat.clone(),
                message: message.id.clone(),
            }),
            Role::CopyText => {
                let text = match &message.content {
                    Content::Text { text, .. } => text.clone(),
                    Content::Image {
                        caption: Some(text),
                        ..
                    }
                    | Content::Video {
                        caption: Some(text),
                        ..
                    }
                    | Content::Document {
                        caption: Some(text),
                        ..
                    } => text.clone(),
                    Content::Location {
                        latitude,
                        longitude,
                        ..
                    } => format!("{latitude},{longitude}"),
                    Content::Contact { vcard, .. } => vcard.clone(),
                    _ => continue,
                };
                Action::CopyText(markup::plain(&text, &mentions_of(view, &message.mentions)))
            }
            Role::Edit if message.from_me => Action::Edit(message.id.clone()),
            Role::Revoke if message.from_me => Action::DeleteForEveryone(message.id.clone()),
            Role::Delete => Action::DeleteForMe(message.id.clone()),
            Role::SaveSticker | Role::CopyImage | Role::OpenFile | Role::Folder => {
                let Some(path) = path else { continue };
                match role {
                    Role::SaveSticker => Action::SaveSticker(path.to_path_buf()),
                    Role::CopyImage => Action::CopyImage(path.to_path_buf()),
                    Role::OpenFile => Action::OpenFile(path.to_path_buf()),
                    _ => {
                        let Some(folder) = path.parent() else {
                            continue;
                        };
                        Action::OpenFile(folder.to_path_buf())
                    }
                }
            }
            Role::Download => Action::Download {
                chat: chat.clone(),
                message: message.id.clone(),
            },
            Role::Sent => Action::CopyText(message.id.clone()),
            _ => continue,
        };
        actions.push(action);
    }
}

fn mentions_of(view: &View<'_>, mentions: &[crate::model::MentionRef]) -> Vec<markup::Mention> {
    mentions
        .iter()
        .map(|m| markup::Mention {
            user: m.user.clone(),
            name: (view.mention_names)(&m.id),
        })
        .collect()
}

fn shape(
    ui: &egui::Ui,
    view: &View<'_>,
    message: &Message,
    text: &str,
    width: f32,
) -> markup::Text {
    let p = view.palette;
    let style = markup::Style {
        size: BODY_SIZE,
        color: p.text,
        secondary: p.secondary,
        link: p.link,
        mention: p.accent,
    };
    markup::layout(
        ui,
        text,
        &mentions_of(view, &message.mentions),
        &style,
        width,
    )
}

/// Draws formatted message text. `reserve` leaves footer space on the last
/// line. `span` sets a minimum left-aligned row width for text below cards.
#[allow(clippy::too_many_arguments)]
fn rich_body(
    ui: &mut egui::Ui,
    view: &View<'_>,
    message: &Message,
    text: &str,
    width: f32,
    reserve: Option<f32>,
    span: Option<f32>,
    actions: &mut Vec<Action>,
) -> Option<Rect> {
    let palette = view.palette;
    let laid = shape(ui, view, message, text, width);
    let size = laid.galley.size();
    let last_row = laid.galley.rows.last().map_or(0.0, |row| row.row.size.x);
    let (width, inline) = view.layout.body(size.x, last_row, width, reserve, span);
    let allocation = vec2(width, size.y);
    // Register the body for transcript formatting when copying across messages.
    let row = Arc::new(transcript_row(
        view,
        message,
        laid.galley.text().to_owned(),
        laid.placements().to_vec(),
    ));
    view.copy_rows
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .push(Arc::clone(&row));
    // Click links and drag to select text.
    let (rect, response) = ui.allocate_exact_size(allocation, Sense::click_and_drag());
    if view.capture_selection.get() {
        view.selection
            .replace(Some(rows::Selection::new(row).with_body(
                response.id,
                rect,
                markup::selection_galley(ui, &laid, rect.min),
            )));
    }
    // Body geometry is used only by selection tests and the demo probe.
    #[cfg(any(test, feature = "demo"))]
    ui.ctx().data_mut(|data| {
        data.insert_temp(bubble_id(&view.chat.id, &message.id).with("body"), rect);
    });
    // Keep off-screen selected bodies registered so scrolling does not lose
    // the selection anchor or omit copied text.
    let visible = ui.is_rect_visible(rect);
    let selection_alive = ui.input(|input| input.pointer.primary_down())
        || ui
            .ctx()
            .plugin_opt::<egui::text_selection::LabelSelectionState>()
            .is_some_and(|plugin| plugin.lock().has_selection());
    if visible || selection_alive {
        markup::paint_selectable(ui, &laid, &response, rect.min, palette.text, visible);
    }
    if !laid.links.is_empty()
        && let Some(pos) = response.hover_pos()
    {
        let cursor = laid.galley.cursor_from_pos(pos - rect.min);
        if let Some(url) = laid.link_at(cursor.index.0) {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
            if response.clicked() {
                actions.push(Action::OpenUrl(url.to_owned()));
            }
        }
    }
    inline.map(|reserve| {
        Rect::from_min_max(
            pos2(rect.right() - reserve, rect.bottom() - 15.0),
            rect.right_bottom(),
        )
    })
}

/// Link preview with image, title, and description.
fn preview_card(
    ui: &mut egui::Ui,
    view: &View<'_>,
    message: &Message,
    preview: &LinkPreview,
    width: f32,
    actions: &mut Vec<Action>,
) {
    let palette = view.palette;
    let thumbnail = message
        .thumbnail
        .as_deref()
        .map(|bytes| thumbnail_uri(ui.ctx(), &message.chat, &message.id, bytes));
    let domain = preview
        .url
        .split("://")
        .nth(1)
        .unwrap_or(&preview.url)
        .split('/')
        .next()
        .unwrap_or_default()
        .to_owned();
    let response = Frame::new()
        .fill(palette.window.gamma_multiply(0.35))
        .corner_radius(CornerRadius::same(6))
        .inner_margin(Margin::same(8))
        .show(ui, |ui| {
            // Include margins in the settled card width.
            ui.set_width(width - 16.0);
            // Limit text to the space beside the thumbnail and keep it
            // left-aligned in own bubbles.
            let column = width - 16.0 - if thumbnail.is_some() { 72.0 } else { 0.0 };
            ui.allocate_ui_with_layout(
                vec2(width - 16.0, 0.0),
                Layout::top_down(Align::Min),
                |ui| {
                    ui.set_width(width - 16.0);
                    ui.horizontal(|ui| {
                        if let Some(uri) = &thumbnail {
                            ui.add(
                                egui::Image::new(uri)
                                    .fit_to_exact_size(Vec2::splat(64.0))
                                    .corner_radius(4.0),
                            );
                        }
                        ui.vertical(|ui| {
                            ui.spacing_mut().item_spacing.y = 2.0;
                            ui.set_width(column);
                            if let Some(title) = &preview.title {
                                widgets::rich_text(ui, title, theme::semibold(13.5), palette.text);
                            }
                            if let Some(description) = &preview.description {
                                let line = widgets::line(
                                    ui,
                                    description,
                                    theme::regular(12.5),
                                    palette.secondary,
                                    ui.available_width(),
                                    2,
                                );
                                let (rect, _) = ui.allocate_exact_size(line.size(), Sense::hover());
                                line.paint(ui, rect.min, palette.secondary);
                            }
                            theme::text(ui, &domain, theme::regular(12.0), palette.dim);
                        });
                    });
                },
            );
        })
        .response;
    let response = ui
        .interact(
            response.rect,
            ui.id().with(("preview", &message.id)),
            Sense::click(),
        )
        .on_hover_cursor(egui::CursorIcon::PointingHand);
    // Archived previews from older versions are checked here too.
    if response.clicked() && crate::model::LinkPreview::is_web_url(&preview.url) {
        actions.push(Action::OpenUrl(preview.url.clone()));
    }
}

/// Thumbnails registered in each egui context.
#[derive(Clone, Default)]
struct Thumbnails(Arc<Mutex<HashSet<String>>>);

fn thumbnail_key(chat: &str, id: &str) -> String {
    format!(
        "bytes://thumb-{}-{}",
        chat.chars()
            .filter(char::is_ascii_alphanumeric)
            .collect::<String>(),
        id
    )
}

/// Release row hit regions and image-loader allocations when history leaves RAM.
/// Downloaded files remain on disk and are loaded again when the chat opens.
pub(crate) fn forget_cached_messages(
    ctx: &egui::Context,
    chat: &str,
    messages: &[Message],
    retained_paths: &HashSet<&Path>,
) {
    let known = ctx.data(|data| data.get_temp::<Thumbnails>(egui::Id::new("thumbnails")));
    for message in messages {
        let id = bubble_id(chat, &message.id);
        ctx.data_mut(|data| {
            data.remove::<Rect>(id.with("rect"));
            #[cfg(any(test, feature = "demo"))]
            data.remove::<Rect>(id.with("body"));
        });
        let uri = thumbnail_key(chat, &message.id);
        if known.as_ref().is_some_and(|known| {
            known
                .0
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .remove(&uri)
        }) {
            ctx.forget_image(&uri);
        }
        if let Some(path) = message
            .content
            .media()
            .and_then(|media| media.path.as_deref())
            && !retained_paths.contains(path)
        {
            let uri = file_uri(path);
            ctx.forget_image(&uri);
            crate::photo_memory::forgotten(ctx, &uri);
            ctx.forget_image(&crate::video_poster::uri(path));
            ctx.forget_image(&crate::sticker_still::uri(path));
            ctx.data_mut(|data| data.remove::<Vec2>(decoded_size_id(path)));
        }
    }
}

pub(super) fn thumbnail_uri(ctx: &egui::Context, chat: &str, id: &str, bytes: &[u8]) -> String {
    let uri = thumbnail_key(chat, id);
    let known: Thumbnails = ctx.data_mut(|data| {
        data.get_temp_mut_or_default::<Thumbnails>(egui::Id::new("thumbnails"))
            .clone()
    });
    let fresh = known
        .0
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .insert(uri.clone());
    if fresh {
        ctx.include_bytes(uri.clone(), bytes.to_vec());
    }
    uri
}

/// Prefer a local high-quality frame once downloaded; keep the transmitted
/// thumbnail visible while the serial poster worker prepares it.
pub(super) fn paint_video_poster(ui: &egui::Ui, message: &Message, rect: Rect, radius: f32) {
    if let Some(path) = message
        .content
        .media()
        .and_then(|media| media.path.as_deref())
    {
        let image = egui::Image::new(crate::video_poster::uri(path))
            .fit_to_exact_size(rect.size())
            .corner_radius(radius);
        if image
            .load_for_size(ui.ctx(), rect.size())
            .is_ok_and(|poll| poll.is_ready())
        {
            image.paint_at(ui, rect);
            return;
        }
    }
    if let Some(thumbnail) = message.thumbnail.as_deref() {
        egui::Image::new(thumbnail_uri(
            ui.ctx(),
            &message.chat,
            &message.id,
            thumbnail,
        ))
        .fit_to_exact_size(rect.size())
        .corner_radius(radius)
        .paint_at(ui, rect);
    }
}

/// Default image bounds based on [`CARD_WIDTH`].
const PICTURE_WIDTH: f32 = CARD_WIDTH;
const PICTURE_HEIGHT: f32 = 440.0;
const STICKER_SIDE: f32 = 180.0;
/// Width of an image plus bubble padding.
const HEADER_ROW: f32 = 44.0;

/// Fits an image within bounds without upscaling and with a readable minimum.
fn fit_picture(width: f32, height: f32, max_width: f32, max_height: f32) -> Vec2 {
    let (width, height) = if width > 0.0 && height > 0.0 {
        (width, height)
    } else {
        (4.0, 3.0)
    };
    let scale = (max_width / width).min(max_height / height).min(1.0);
    let scale = if width * scale < 120.0 {
        (120.0 / width).min(max_width / width)
    } else {
        scale
    };
    vec2(width * scale, (height * scale).max(90.0))
}

/// Fits a sticker to the standard square size.
fn fit_sticker(width: f32, height: f32) -> Vec2 {
    let (width, height) = if width > 0.0 && height > 0.0 {
        (width, height)
    } else {
        (1.0, 1.0)
    };
    let scale = (STICKER_SIDE / width).min(STICKER_SIDE / height);
    vec2(width * scale, height * scale)
}

/// Reserved size for an image or video before and after download.
fn frame_size(media: &Media, thumbnail_hint: Option<(u32, u32)>, limit: f32) -> Vec2 {
    let (w, h) = match (media.width, media.height) {
        (Some(w), Some(h)) if w > 0 && h > 0 => (w as f32, h as f32),
        _ => match thumbnail_hint {
            Some((w, h)) if w > 0 && h > 0 => (w as f32, h as f32),
            _ => (4.0, 3.0),
        },
    };
    fit_picture(w, h, limit, PICTURE_HEIGHT.min(limit * 1.3))
}

/// Displayed size of a decoded picture or sticker.
fn fit_texture(size: Vec2, sticker: bool, max_width: f32, max_height: f32) -> Vec2 {
    if sticker {
        fit_sticker(size.x, size.y)
    } else {
        fit_picture(size.x, size.y, max_width, max_height)
    }
}

/// Where the decoded size of a downloaded picture is remembered.
fn decoded_size_id(path: &Path) -> egui::Id {
    egui::Id::new(("picture-size", path))
}

/// Displayed size of a downloaded picture known without decoding it: from an
/// earlier decode, else from its declared dimensions. `None` when unknown.
fn predicted_picture_size(
    remembered: Option<Vec2>,
    media: &Media,
    sticker: bool,
    max_width: f32,
    max_height: f32,
) -> Option<Vec2> {
    let natural = remembered.or(match (media.width, media.height) {
        (Some(w), Some(h)) if w > 0 && h > 0 => Some(vec2(w as f32, h as f32)),
        _ => None,
    })?;
    Some(fit_texture(natural, sticker, max_width, max_height))
}

/// Draws an image or sticker, using its preview until downloaded. Returns its width.
fn picture(
    ui: &mut egui::Ui,
    view: &View<'_>,
    message: &Message,
    media: &Media,
    width: f32,
    sticker: Option<bool>,
    actions: &mut Vec<Action>,
) -> f32 {
    let palette = view.palette;
    let (max_width, max_height) = match sticker {
        Some(_) => (STICKER_SIDE, STICKER_SIDE),
        None => (width.min(PICTURE_WIDTH), PICTURE_HEIGHT),
    };
    if let Some(path) = &media.path {
        let remembered = ui
            .ctx()
            .data(|data| data.get_temp::<Vec2>(decoded_size_id(path)));
        let predicted =
            view.layout
                .predicted(remembered, media, sticker.is_some(), max_width, max_height);
        // Rows without a settled height are laid out even far offscreen (on
        // open, paging and invalidation). Reserve their known size there
        // rather than decoding and uploading the full picture; the row is laid
        // out again, and the picture loaded, as it nears the viewport.
        if let Some(size) = predicted {
            let clip = ui.clip_rect();
            let margin = clip.height().max(200.0);
            let top = ui.cursor().top();
            if top + size.y < clip.top() - margin || top > clip.bottom() + margin {
                ui.allocate_exact_size(size, Sense::hover());
                return size.x;
            }
        }
        let animated = sticker == Some(true)
            && ui.is_rect_visible(Rect::from_min_size(
                ui.cursor().min,
                Vec2::splat(STICKER_SIDE),
            ));
        let playing = animated.then(|| animation::frame(ui.ctx(), path));
        if let Some(animation::Frame::Ready(texture)) = &playing {
            let size = texture.size_vec2();
            let size = view.layout.texture(size, true, max_width, max_height);
            let (rect, response) = ui.allocate_exact_size(size, Sense::click());
            if ui.is_rect_visible(rect) {
                cards::paint_animation(ui, texture.id(), rect);
            }
            if response
                .on_hover_cursor(egui::CursorIcon::PointingHand)
                .clicked()
            {
                actions.push(Action::OpenFile(path.clone()));
            }
            return size.x;
        }
        // A sticker that is not playing shows its first frame, decoded off
        // the interface thread; egui's loader would decode every frame here.
        let image = egui::Image::new(if sticker == Some(true) {
            crate::sticker_still::uri(path)
        } else {
            file_uri(path)
        });
        return match image.load_for_size(ui.ctx(), vec2(max_width, max_height)) {
            Ok(egui::load::TexturePoll::Ready { texture }) => {
                if remembered != Some(texture.size) {
                    ui.ctx().data_mut(|data| {
                        data.insert_temp(decoded_size_id(path), texture.size);
                    });
                }
                if sticker.is_none()
                    && let Some(uri) = image.uri()
                {
                    crate::photo_memory::drawn(ui.ctx(), path, uri, texture.size);
                }
                let size =
                    view.layout
                        .texture(texture.size, sticker.is_some(), max_width, max_height);
                let response = ui.add(
                    image
                        .fit_to_exact_size(size)
                        .corner_radius(if sticker.is_some() { 0.0 } else { 6.0 })
                        .sense(Sense::click()),
                );
                if response
                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                    .clicked()
                {
                    actions.push(
                        match crate::image_preview::open_target(path, sticker.is_none()) {
                            crate::image_preview::OpenTarget::Preview => {
                                Action::PreviewImage(path.clone())
                            }
                            crate::image_preview::OpenTarget::External => {
                                Action::OpenFile(path.clone())
                            }
                        },
                    );
                }
                size.x
            }
            Ok(egui::load::TexturePoll::Pending { .. }) => {
                view.layout_pending.set(true);
                if sticker.is_none() {
                    crate::photo_memory::loading(ui.ctx(), path, &file_uri(path));
                }
                let size = predicted.unwrap_or_else(|| {
                    if sticker.is_some() {
                        Vec2::splat(STICKER_SIDE)
                    } else {
                        view.layout.frame(media, None, max_width)
                    }
                });
                let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
                if ui.is_rect_visible(rect) {
                    ui.painter().rect_filled(rect, 6.0, palette.surface);
                    theme::paint_spinner(ui, rect, 22.0, palette.accent);
                }
                size.x
            }
            Err(_) => {
                if sticker.is_none() {
                    crate::photo_memory::forgotten(ui.ctx(), &file_uri(path));
                }
                let size = if sticker.is_some() {
                    Vec2::splat(STICKER_SIDE)
                } else {
                    view.layout.frame(media, None, max_width)
                };
                let (rect, response) = ui.allocate_exact_size(size, Sense::click());
                if ui.is_rect_visible(rect) {
                    ui.painter().rect_filled(rect, 6.0, palette.surface);
                    theme::paint_icon(ui, Icon::CircleAlert, rect, 24.0, palette.danger);
                    ui.painter().text(
                        rect.center() + vec2(0.0, 24.0),
                        Align2::CENTER_CENTER,
                        "Could not display this picture. Click to open it.",
                        theme::regular(11.5),
                        palette.secondary,
                    );
                }
                if response.clicked() {
                    actions.push(Action::OpenFile(path.clone()));
                }
                size.x
            }
        };
    }
    cards::poster(ui, view, message, media, max_width, actions)
}

/// A TikTok or Facebook link as a player of fixed size, so the row's height
/// never depends on what has been fetched: portrait for TikToks and Facebook
/// reels, landscape for other Facebook videos (`tiktok::portrait`). The cover
/// comes into view first; a clip downloads on play (or with automatic
/// downloads) and plays in the shared native player, with the same controls as
/// an attached video. A TikTok photo post pages through its pictures instead,
/// and a click opens one in the image viewer. The site's badge opens the post
/// in the browser.
fn tiktok_player(
    ui: &mut egui::Ui,
    view: &View<'_>,
    message: &Message,
    link: &str,
    width: f32,
    actions: &mut Vec<Action>,
) -> f32 {
    use crate::tiktok::Load;
    let site = crate::tiktok::Site::of(link);
    let mut frame = [0.; 4];
    cards::meter(
        if crate::tiktok::portrait(link) { 6 } else { 7 },
        0.,
        width,
        0.,
        &[],
        &mut frame,
    );
    let size = vec2(frame[0], frame[1]);
    let side = size.x;
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    let id = bubble_id(&message.chat, &message.id);
    let load = view.tiktok.get(link);
    let clip = load.and_then(Load::clip);
    let fetching_media = matches!(load, Some(Load::Fetching { video: true, .. }));
    let photos = clip.filter(|clip| clip.is_photos());
    let count = photos.map_or(0, |clip| clip.photo_sizes.len());
    // The page shown is this bubble's own view state.
    let page_id = id.with("tiktok-page");
    let page = ui
        .data(|data| data.get_temp::<usize>(page_id))
        .unwrap_or(0)
        .min(count.saturating_sub(1));
    let full_photo = photos.and_then(|clip| clip.photos.get(page));
    let active = view
        .video
        .for_message(&message.chat, &message.id)
        .filter(|active| clip.is_some_and(|clip| clip.video.as_ref() == Some(&active.path)));
    let playing = active.is_some_and(crate::video::Playback::is_playing);
    let loading = fetching_media
        || active.is_some_and(|active| {
            active.state == crate::video::State::Loading && active.is_playing()
        });
    let failed = match load {
        Some(Load::Failed(reason)) => Some(reason.as_str()),
        _ if active.is_some_and(|active| active.state == crate::video::State::Failed) => {
            Some(match site {
                crate::tiktok::Site::TikTok => "Cannot play this TikTok",
                crate::tiktok::Site::Facebook => "Cannot play this Facebook video",
            })
        }
        _ => None,
    };
    let fit = |w: u32, h: u32| {
        Rect::from_center_size(
            rect.center(),
            crate::image_preview::size(7, vec2(w as f32, h as f32), rect.size()),
        )
    };
    let shade = Color32::from_black_alpha(120);
    // The site's mark is the link to the post, so a linked video never passes
    // for an attachment from the sender.
    let badge = Rect::from_min_size(rect.min + vec2(10.0, 10.0), Vec2::splat(28.0));
    let hovered = ui.rect_contains_pointer(rect);
    let total = active.map_or(0., |v| v.duration);
    let has_picture =
        full_photo.is_some() || page == 0 && photos.is_some_and(|c| c.cover.is_some());
    let flags = cards::bits([
        playing,
        loading,
        failed.is_some(),
        false,
        active.is_some(),
        active.is_some_and(|v| v.muted),
        active.is_some_and(|v| v.has_audio),
        active.map_or_else(|| clip.is_some_and(|c| c.seconds > 0), |_| total > 0.),
        has_picture,
        photos.is_some(),
        count > 1,
        hovered,
        full_photo.is_some(),
        clip.is_some(),
        page > 0,
        page + 1 < count,
        load.is_some(),
    ]);
    let plan = cards::Card::new(cards::LINK, flags << 4);
    let center = plan.items().next().unwrap().0;
    let audio = plan.items().find(|(role, _)| matches!(role, 25 | 26));
    let arrows = || {
        plan.items().filter_map(|(role, label)| {
            let (x, icon, step, salt) = match role {
                30 => (
                    rect.left() + 24.,
                    Icon::ChevronLeft,
                    -1isize,
                    "tiktok-previous",
                ),
                31 => (rect.right() - 24., Icon::ChevronRight, 1, "tiktok-next"),
                _ => return None,
            };
            let disc = Rect::from_center_size(pos2(x, rect.center().y), Vec2::splat(32.));
            Some((disc, icon, step, salt, label))
        })
    };
    let controls = plan.has(23).then(|| {
        let row = Rect::from_min_max(
            pos2(rect.left() + 6.0, rect.bottom() - 34.0),
            rect.max - vec2(6.0, 6.0),
        );
        let bar = Rect::from_min_max(
            pos2(rect.left() + 12.0, row.top() - 12.0),
            pos2(rect.right() - 12.0, row.top()),
        );
        let toggle = Rect::from_min_size(row.min, Vec2::splat(row.height()));
        let mute = Rect::from_min_size(
            pos2(row.right() - row.height(), row.top()),
            Vec2::splat(row.height()),
        );
        (bar, toggle, mute)
    });
    let position = active.map_or(0.0, |active| active.position);
    let fraction = if total > 0.0 {
        (position / total).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let badge_hovered = ui.rect_contains_pointer(badge);
    if ui.is_rect_visible(rect) {
        if active.is_some() {
            view.video_visible.set(true);
        }
        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, 8.0, Color32::BLACK);
        let picture = if let Some(clip) = photos {
            // Until the pictures arrive, the first page shows the cover.
            full_photo
                .or_else(|| clip.cover.as_ref().filter(|_| page == 0))
                .map(|path| {
                    let [w, h] = clip.photo_sizes[page];
                    (path, fit(w, h))
                })
        } else if active.is_some_and(|active| active.texture.is_some()) {
            None
        } else {
            clip.and_then(|clip| {
                let cover = clip.cover.as_ref()?;
                Some((cover, fit(clip.width, clip.height)))
            })
        };
        if let Some(active) = active.filter(|active| active.texture.is_some()) {
            active.paint(&painter, rect);
        } else if let Some((path, fitted)) = picture {
            egui::Image::new(file_uri(path))
                .corner_radius(8.0)
                .paint_at(ui, fitted);
        }
        let (fill, mark, mark_size) = match site {
            crate::tiktok::Site::TikTok => (Color32::from_rgb(0, 0, 0), Icon::TikTok, 15.0),
            crate::tiktok::Site::Facebook => {
                (Color32::from_rgb(0x18, 0x77, 0xF2), Icon::Facebook, 18.0)
            }
        };
        painter.circle_filled(badge.center(), 14.0, fill);
        painter.circle_stroke(
            badge.center(),
            14.0,
            egui::Stroke::new(
                1.0,
                Color32::from_white_alpha(if badge_hovered { 200 } else { 60 }),
            ),
        );
        theme::paint_icon(ui, mark, badge, mark_size, Color32::WHITE);
        // A chip in the top right: the page of a photo post, or a video's length
        // until it starts.
        let chip = if plan.has(32) {
            Some(format!("{} / {count}", page + 1))
        } else {
            clip.filter(|_| plan.has(22))
                .map(|clip| crate::util::duration(clip.seconds))
        };
        if let Some(chip) = chip {
            let galley = painter.layout_no_wrap(chip, theme::semibold(11.0), Color32::WHITE);
            let chip = Rect::from_min_size(
                pos2(
                    rect.right() - 10.0 - galley.size().x - 16.0,
                    badge.center().y - galley.size().y / 2.0 - 4.0,
                ),
                galley.size() + vec2(16.0, 8.0),
            );
            painter.rect_filled(chip, chip.height() / 2.0, shade);
            painter.galley(chip.min + vec2(8.0, 4.0), galley, Color32::WHITE);
        }
        // Author and caption over a scrim fading up from the bottom edge, until
        // the controls take their place.
        let mut lines = Vec::new();
        if let Some(clip) = clip.filter(|_| plan.has(28)) {
            if !clip.author.is_empty() {
                // TikTok names a handle; Facebook a page or person.
                let author = match site {
                    crate::tiktok::Site::TikTok => format!("@{}", clip.author),
                    crate::tiktok::Site::Facebook => clip.author.clone(),
                };
                lines.push((author, theme::semibold(12.5)));
            }
            if !clip.caption.is_empty() {
                lines.push((clip.caption.clone(), theme::regular(12.0)));
            }
        }
        let lines: Vec<_> = lines
            .into_iter()
            .map(|(text, font)| widgets::line(ui, &text, font, Color32::WHITE, side - 24.0, 2))
            .collect();
        let text_height: f32 = lines.iter().map(|line| line.size().y + 3.0).sum();
        let base = match controls {
            Some((bar, ..)) => bar.top() - 2.0,
            None => rect.bottom() - 10.0,
        };
        if !lines.is_empty() || controls.is_some() {
            let top = base - text_height - 24.0;
            paint_scrim(
                &painter,
                Rect::from_min_max(pos2(rect.left(), top), rect.max),
                8,
            );
        }
        let mut top = base - text_height + 3.0;
        for line in lines {
            let height = line.size().y;
            line.paint(ui, pos2(rect.left() + 12.0, top), Color32::WHITE);
            top += height + 3.0;
        }
        if let Some((_, toggle, mute)) = controls {
            theme::paint_icon(
                ui,
                if playing { Icon::Pause } else { Icon::Play },
                toggle,
                16.0,
                Color32::WHITE,
            );
            painter.text(
                pos2(toggle.right() + 2.0, toggle.center().y),
                Align2::LEFT_CENTER,
                format!(
                    "{} / {}",
                    crate::util::duration(position as u32),
                    crate::util::duration(total as u32)
                ),
                theme::medium(11.0),
                Color32::WHITE,
            );
            if let Some((role, _)) = audio {
                theme::paint_icon(ui, cards::glyph(role), mute, 16., Color32::WHITE);
            }
        } else if plan.has(29) {
            // While playing untouched, a hairline along the bottom edge.
            let line = Rect::from_min_max(pos2(rect.left(), rect.bottom() - 2.0), rect.max);
            painter.rect_filled(line, 0.0, Color32::from_white_alpha(50));
            painter.rect_filled(
                Rect::from_min_max(
                    line.min,
                    pos2(line.left() + line.width() * fraction as f32, line.bottom()),
                ),
                0.0,
                Color32::WHITE,
            );
        }
        let disc = Rect::from_center_size(rect.center(), Vec2::splat(56.0));
        if center != 9 {
            paint_disc(&painter, disc);
            if center == 1 {
                theme::paint_spinner(ui, disc, 26., Color32::WHITE);
            } else {
                let nudge = if center == 5 {
                    vec2(2., 0.)
                } else {
                    Vec2::ZERO
                };
                theme::paint_icon(
                    ui,
                    cards::glyph(center),
                    disc.translate(nudge),
                    24.,
                    Color32::WHITE,
                );
            }
            if plan.has(18) {
                let note = format!("{}{}", failed.unwrap_or_default(), plan.label(18));
                let line = widgets::line(
                    ui,
                    &note,
                    theme::regular(11.),
                    Color32::WHITE,
                    side - 20.,
                    3,
                );
                let at = pos2(rect.center().x - line.size().x / 2., disc.bottom() + 10.);
                line.paint(ui, at, Color32::WHITE);
            }
        }
        for (disc, icon, ..) in arrows() {
            paint_disc(&painter, disc);
            theme::paint_icon(ui, icon, disc, 18., Color32::WHITE);
        }
        if plan.has(35) {
            actions.push(Action::LoadTikTok {
                link: link.to_owned(),
            });
        }
    }
    let play = Action::PlayTikTok {
        chat: message.chat.clone(),
        message: message.id.clone(),
        link: link.to_owned(),
    };
    let mut turn = None;
    // Register overlays after the frame so they win clicks.
    let clicked = |ui: &mut egui::Ui, rect, salt: &str, tip: &str| {
        ui.interact(rect, id.with(salt), Sense::click())
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .on_hover_text(tip)
            .clicked()
    };
    let mut handled = clicked(
        ui,
        badge,
        "tiktok-open",
        &format!("Open in {}", site.name()),
    );
    if handled {
        actions.push(Action::OpenUrl(link.to_owned()));
    }
    if let Some((bar, toggle, mute)) = controls {
        let (bar, picked) = super::video_preview::timeline(
            ui,
            bar,
            id.with("tiktok-timeline"),
            fraction,
            total > 0.0,
            Color32::WHITE,
            Color32::from_white_alpha(70),
        );
        if let Some(fraction) = picked {
            actions.push(Action::SeekVideo {
                chat: message.chat.clone(),
                message: message.id.clone(),
                fraction,
            });
        }
        handled |= bar.is_pointer_button_down_on() || bar.clicked();
        if clicked(ui, toggle, "tiktok-toggle", plan.label(23)) {
            actions.push(play.clone());
            handled = true;
        }
        if let Some((_, label)) = audio
            && clicked(ui, mute, "tiktok-mute", label)
        {
            actions.push(Action::MuteVideo {
                chat: message.chat.clone(),
                message: message.id.clone(),
            });
            handled = true;
        }
    }
    if !handled {
        for (disc, _, step, salt, label) in arrows() {
            if clicked(ui, disc, salt, label) {
                turn = Some(step);
            }
        }
    }
    let tip = plan.label(if plan.has(33) { 33 } else { 34 });
    let response = response
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text(tip);
    if turn.is_none() && !handled && response.clicked() {
        if plan.has(15) && response.double_clicked() {
            actions.push(Action::PreviewVideo {
                chat: message.chat.clone(),
                message: message.id.clone(),
            });
        } else if let Some(path) = full_photo.filter(|_| plan.has(33)) {
            actions.push(Action::PreviewImage(path.clone()));
        } else {
            actions.push(play);
        }
    }
    if let Some(step) = turn {
        let page = page
            .saturating_add_signed(step)
            .min(count.saturating_sub(1));
        ui.data_mut(|data| data.insert_temp(page_id, page));
        ui.ctx().request_repaint();
    }
    #[cfg(any(test, feature = "demo"))]
    ui.ctx()
        .data_mut(|data| data.insert_temp(id.with("tiktok"), rect));
    side
}

/// A translucent round button face over a picture.
fn paint_disc(painter: &egui::Painter, disc: Rect) {
    let radius = disc.width() / 2.0;
    painter.circle_filled(disc.center(), radius, Color32::from_black_alpha(110));
    painter.circle_stroke(
        disc.center(),
        radius - 0.5,
        egui::Stroke::new(1.0, Color32::from_white_alpha(40)),
    );
}

/// Darkens `rect` from clear at its top to deep at its bottom along an eased
/// gradient, keeping the picture's rounded bottom corners.
fn paint_scrim(painter: &egui::Painter, rect: Rect, corner: u8) {
    const ROWS: usize = 12;
    const DEEPEST: f32 = 175.0;
    let ramp = Rect::from_min_max(
        rect.min,
        pos2(rect.right(), rect.bottom() - f32::from(corner)),
    );
    let mut mesh = egui::Mesh::default();
    for row in 0..=ROWS {
        let t = row as f32 / ROWS as f32;
        // Ease in, so the picture stays clear until near the text.
        let color = Color32::from_black_alpha((DEEPEST * t * t) as u8);
        let y = ramp.top() + ramp.height() * t;
        mesh.colored_vertex(pos2(ramp.left(), y), color);
        mesh.colored_vertex(pos2(ramp.right(), y), color);
        if row > 0 {
            let i = (row as u32) * 2;
            mesh.add_triangle(i - 2, i - 1, i);
            mesh.add_triangle(i - 1, i + 1, i);
        }
    }
    painter.add(egui::Shape::mesh(mesh));
    painter.rect_filled(
        Rect::from_min_max(pos2(rect.left(), ramp.bottom()), rect.max),
        CornerRadius {
            nw: 0,
            ne: 0,
            sw: corner,
            se: corner,
        },
        Color32::from_black_alpha(DEEPEST as u8),
    );
}

/// Voice-recording controls and live waveform.
fn recording_strip(app: &mut App, ui: &mut egui::Ui, controls: &Controls) {
    let palette = app.palette;
    let (elapsed, levels) = match app.recording.as_ref() {
        Some(recorder) => (recorder.elapsed(), recorder.levels()),
        None => return,
    };
    let button = 36.0;
    ui.allocate_ui_with_layout(
        vec2(ui.available_width(), button),
        egui::Layout::left_to_right(egui::Align::Center),
        |ui| {
            ui.spacing_mut().item_spacing.x = 10.0;
            if theme::circle_button(
                ui,
                Icon::Trash,
                button,
                palette.surface,
                palette.surface_hover,
                palette.secondary,
                controls.label(Role::Discard).unwrap_or_default(),
            )
            .clicked()
            {
                app.actions.push(Action::CancelRecording);
            }
            // Pulsing recording light and elapsed time.
            let (dot, _) = ui.allocate_exact_size(Vec2::splat(12.0), Sense::hover());
            let pulse = 0.55 + 0.45 * (elapsed.as_secs_f32() * 3.0).sin().abs();
            ui.painter()
                .circle_filled(dot.center(), 5.0, palette.danger.gamma_multiply(pulse));
            theme::text(
                ui,
                crate::util::duration(elapsed.as_secs() as u32),
                theme::medium(14.0),
                palette.text,
            );
            // Recent audio levels, newest on the right.
            let wave_width = (ui.available_width() - button - 10.0).max(40.0);
            let (rect, _) = ui.allocate_exact_size(vec2(wave_width, 28.0), Sense::hover());
            cards::wave(ui, &palette, rect, &levels, None);
            if theme::circle_button(
                ui,
                Icon::Send,
                button,
                palette.accent,
                palette.accent_hover,
                palette.on_accent,
                controls.label(Role::Voice).unwrap_or_default(),
            )
            .clicked()
            {
                app.actions.push(Action::SendRecording);
            }
        },
    );
}

pub(crate) fn file_uri(path: &Path) -> String {
    format!("file://{}", path.display())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn media(w: Option<u32>, h: Option<u32>) -> Media {
        Media {
            mime: "image/jpeg".into(),
            size: 1,
            width: w,
            height: h,
            path: None,
            state: MediaState::Idle,
        }
    }

    #[test]
    fn evicted_rows_release_thumbnails_and_only_unshared_file_images() {
        let ctx = egui::Context::default();
        let path = std::path::PathBuf::from("/synthetic/shared.jpg");
        let mut attachment = media(Some(64), Some(48));
        attachment.path = Some(path.clone());
        let message = Message {
            id: "image".into(),
            chat: "cache".into(),
            sender: "synthetic@lid".into(),
            sender_name: None,
            from_me: false,
            timestamp: 0,
            content: Content::Image {
                caption: None,
                media: attachment,
            },
            status: crate::model::Delivery::None,
            delivered_at: None,
            read_at: None,
            quoted: None,
            reactions: Vec::new(),
            edited: false,
            mentions: Vec::new(),
            forwarded: false,
            thumbnail: Some(vec![1, 2, 3]),
        };
        let uri = thumbnail_uri(&ctx, "cache", "image", &[1, 2, 3]);
        let file = file_uri(&path);
        ctx.include_bytes(file.clone(), vec![4, 5, 6]);
        let body = bubble_id("cache", "image").with("body");
        ctx.data_mut(|data| data.insert_temp(body, Rect::ZERO));
        assert!(ctx.try_load_bytes(&uri).is_ok());
        let retained = HashSet::from([path.as_path()]);
        forget_cached_messages(&ctx, "cache", std::slice::from_ref(&message), &retained);
        assert!(ctx.try_load_bytes(&uri).is_err());
        assert!(
            ctx.try_load_bytes(&file).is_ok(),
            "another chat still uses this file"
        );
        assert!(ctx.data(|data| data.get_temp::<Rect>(body)).is_none());
        thumbnail_uri(&ctx, "cache", "image", &[1, 2, 3]);
        assert!(
            ctx.try_load_bytes(&uri).is_ok(),
            "reopening registers the thumbnail again"
        );
        forget_cached_messages(&ctx, "cache", &[message], &HashSet::new());
        assert!(ctx.try_load_bytes(&file).is_err());
    }

    #[test]
    fn picture_frames_keep_their_shape_within_the_limit() {
        let landscape = frame_size(&media(Some(1600), Some(1200)), None, 340.0);
        assert!((landscape.x - 340.0).abs() < 0.01);
        assert!((landscape.y - 255.0).abs() < 0.01);
        let tall = frame_size(&media(Some(600), Some(1200)), None, 340.0);
        assert!(tall.y > 340.0 && tall.y <= PICTURE_HEIGHT);
        let exact = fit_picture(900.0, 1600.0, PICTURE_WIDTH, PICTURE_HEIGHT);
        assert!((exact.y - PICTURE_HEIGHT).abs() < 0.01);
        assert!(exact.x < PICTURE_WIDTH);
        let unknown = frame_size(&media(None, None), Some((16, 9)), 340.0);
        assert!(unknown.x > unknown.y);
        let tiny = frame_size(&media(Some(40), Some(40)), None, 340.0);
        assert!(tiny.x >= 120.0);
    }

    #[test]
    fn offscreen_picture_placeholders_match_the_decoded_size() {
        // A narrow bubble, where the pending frame's bounds would differ.
        let (max_width, max_height) = (200.0, PICTURE_HEIGHT);
        let photo = media(Some(600), Some(1200));
        let decoded = fit_texture(vec2(600.0, 1200.0), false, max_width, max_height);
        assert_eq!(
            predicted_picture_size(None, &photo, false, max_width, max_height),
            Some(decoded)
        );
        assert_ne!(frame_size(&photo, None, max_width), decoded);
        // An earlier decode wins over declared dimensions (e.g. EXIF rotation).
        let rotated = vec2(1200.0, 600.0);
        assert_eq!(
            predicted_picture_size(Some(rotated), &photo, false, max_width, max_height),
            Some(fit_texture(rotated, false, max_width, max_height))
        );
        assert_eq!(
            predicted_picture_size(None, &media(Some(512), Some(512)), true, 0.0, 0.0),
            Some(fit_sticker(512.0, 512.0))
        );
        assert_eq!(
            predicted_picture_size(None, &media(None, Some(10)), false, max_width, max_height),
            None,
            "unknown dimensions load right away instead of guessing"
        );
    }

    #[test]
    fn composer_triggers_only_start_at_word_boundaries() {
        assert_eq!(standalone_trigger(":", 1, ':'), Some(0));
        assert_eq!(standalone_trigger("hello :", 7, ':'), Some(6));
        assert_eq!(standalone_trigger("hello @", 7, '@'), Some(6));
        assert_eq!(standalone_trigger("19:30", 3, ':'), None);
        assert_eq!(standalone_trigger("mail@example.com", 5, '@'), None);
    }

    #[test]
    fn mention_query_runs_from_the_at_to_the_cursor() {
        assert_eq!(active_mention("hello @mi", Some(6), 9), Some((9, "mi")));
        assert_eq!(active_mention("hello @mi\n", Some(6), 10), None);
        assert_eq!(active_mention("hello @mi", Some(99), 9), None);
    }

    #[test]
    fn emoji_query_ends_at_spaces_and_punctuation() {
        assert_eq!(active_emoji("hello :gri", Some(6), 10), Some((10, "gri")));
        assert_eq!(
            active_emoji("hello :gri_ning", Some(6), 15),
            Some((15, "gri_ning"))
        );
        assert_eq!(active_emoji("hello :gri ", Some(6), 11), None);
        assert_eq!(active_emoji("hello :gri!", Some(6), 11), None);
        assert_eq!(active_emoji("hello gri", Some(6), 9), None);
    }

    #[test]
    fn emoji_shortcodes_rank_ahead_of_name_matches() {
        let grinning = emojis::get("😀").expect("known emoji");
        assert_eq!(emoji_match_score(grinning, "grinning"), Some(0));
        assert_eq!(emoji_match_score(grinning, "grin"), Some(1));
        assert_eq!(emoji_match_score(grinning, "face"), Some(3));
        assert_eq!(emoji_match_score(grinning, "rocket"), None);
    }
}

#[cfg(test)]
mod reaction_tests {
    use super::*;
    use crate::model::{Delivery, Reaction};

    fn with_reactions(reactions: Vec<Reaction>) -> Message {
        Message {
            id: "m1".into(),
            chat: "a@s.whatsapp.net".into(),
            sender: "a@s.whatsapp.net".into(),
            sender_name: None,
            from_me: false,
            timestamp: 0,
            content: Content::text("hi"),
            status: Delivery::None,
            delivered_at: None,
            read_at: None,
            quoted: None,
            reactions,
            edited: false,
            mentions: Vec::new(),
            forwarded: false,
            thumbnail: None,
        }
    }

    fn reaction(from_me: bool, emoji: &str) -> Reaction {
        Reaction {
            sender: if from_me { "me" } else { "them" }.into(),
            from_me,
            emoji: emoji.into(),
            sent_at: 0,
        }
    }

    #[test]
    fn only_our_own_reaction_counts_as_chosen() {
        let message = with_reactions(vec![reaction(false, "😂"), reaction(true, "❤️")]);
        assert_eq!(own_reaction(&message), Some("❤️"));
        assert_eq!(quick_reactions(&message), QUICK_REACTIONS.to_vec());
        assert_eq!(
            own_reaction(&with_reactions(vec![reaction(false, "😂")])),
            None
        );
    }

    #[test]
    fn an_unusual_reaction_of_ours_joins_the_quick_row() {
        let message = with_reactions(vec![reaction(true, "🦀")]);
        let quick = quick_reactions(&message);
        assert_eq!(quick.len(), QUICK_REACTIONS.len() + 1);
        assert_eq!(quick.last(), Some(&"🦀"));
    }
}

/// Pending attachment tiles above the composer.
fn pending_strip(app: &mut App, ui: &mut egui::Ui, remove_hint: &str) {
    let palette = app.palette;
    let tile = 72.0;
    let mut remove = None;
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = vec2(8.0, 8.0);
        for (index, item) in app.pending.iter_mut().enumerate() {
            let (rect, response) = ui.allocate_exact_size(Vec2::splat(tile), Sense::hover());
            if ui.is_rect_visible(rect) {
                ui.painter().rect_filled(rect, 8.0, palette.surface);
                match item {
                    crate::app::Pending::Picture {
                        width,
                        height,
                        rgba,
                        source,
                        texture,
                    } => {
                        let handle = texture.get_or_insert_with(|| {
                            // Limit thumbnails to the GPU's maximum texture size.
                            let image = if *width > 1024 || *height > 1024 {
                                let scale = 1024.0 / (*width).max(*height) as f32;
                                let (w, h) = (
                                    ((*width as f32 * scale) as u32).max(1),
                                    ((*height as f32 * scale) as u32).max(1),
                                );
                                match image::RgbaImage::from_raw(
                                    *width as u32,
                                    *height as u32,
                                    rgba.to_vec(),
                                ) {
                                    Some(full) => {
                                        let small = image::imageops::resize(
                                            &full,
                                            w,
                                            h,
                                            image::imageops::FilterType::Triangle,
                                        );
                                        egui::ColorImage::from_rgba_unmultiplied(
                                            [w as usize, h as usize],
                                            &small,
                                        )
                                    }
                                    None => egui::ColorImage::example(),
                                }
                            } else {
                                egui::ColorImage::from_rgba_unmultiplied([*width, *height], rgba)
                            };
                            ui.ctx().load_texture(
                                format!("pending-picture-{index}"),
                                image,
                                egui::TextureOptions::LINEAR,
                            )
                        });
                        // Preserve aspect ratio while filling the tile.
                        let side = tile - 8.0;
                        let scale =
                            (side / (*width).max(1) as f32).min(side / (*height).max(1) as f32);
                        let fitted = vec2(*width as f32 * scale, *height as f32 * scale);
                        let inner = Rect::from_center_size(rect.center(), fitted);
                        egui::Image::from_texture((handle.id(), fitted))
                            .corner_radius(6.0)
                            .paint_at(ui, inner);
                        if source.as_deref().is_some_and(crate::app::is_gif_source) {
                            let galley = ui.painter().layout_no_wrap(
                                "GIF".to_owned(),
                                theme::medium(10.5),
                                Color32::WHITE,
                            );
                            let chip = Rect::from_min_size(
                                pos2(rect.left() + 6.0, rect.bottom() - galley.size().y - 10.0),
                                galley.size() + vec2(8.0, 4.0),
                            );
                            ui.painter().rect_filled(
                                chip,
                                chip.height() / 2.0,
                                Color32::from_black_alpha(140),
                            );
                            ui.painter()
                                .galley(chip.min + vec2(4.0, 2.0), galley, Color32::WHITE);
                        }
                    }
                    crate::app::Pending::File(path) => {
                        if crate::app::Pending::is_picture_file(path) {
                            egui::Image::new(file_uri(path))
                                .fit_to_exact_size(Vec2::splat(tile - 8.0))
                                .corner_radius(6.0)
                                .paint_at(ui, rect.shrink(4.0));
                        } else {
                            let icon = Rect::from_center_size(
                                rect.center() - vec2(0.0, 10.0),
                                Vec2::splat(24.0),
                            );
                            theme::paint_icon(ui, Icon::FileText, icon, 22.0, palette.secondary);
                            let name = path
                                .file_name()
                                .map(|name| name.to_string_lossy().into_owned())
                                .unwrap_or_default();
                            let line = widgets::line(
                                ui,
                                &name,
                                theme::regular(10.5),
                                palette.text,
                                tile - 8.0,
                                1,
                            );
                            line.paint(
                                ui,
                                egui::pos2(
                                    rect.center().x - line.size().x / 2.0,
                                    rect.bottom() - 18.0,
                                ),
                                palette.text,
                            );
                        }
                    }
                }
                // Remove button in the corner.
                let close =
                    Rect::from_center_size(rect.right_top() + vec2(-10.0, 10.0), Vec2::splat(18.0));
                let close_response =
                    ui.interact(close, ui.id().with(("unstage", index)), Sense::click());
                ui.painter()
                    .circle_filled(close.center(), 9.0, palette.overlay);
                theme::paint_icon(ui, Icon::X, close, 12.0, palette.text);
                if close_response
                    .on_hover_text(remove_hint)
                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                    .clicked()
                {
                    remove = Some(index);
                }
            }
            let _ = response;
        }
    });
    if let Some(index) = remove {
        app.actions.push(Action::RemovePending(index));
    }
    ui.add_space(4.0);
}
