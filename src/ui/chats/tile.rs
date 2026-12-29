//! One native renderer for the full-window list and every type of search hit.
use super::*;
use crate::ui::dialogs::plan::Sheet;

pub(super) enum Entry<'a> {
    Chat(&'a Chat),
    Hit(&'a Message),
    Contact(&'a Contact),
    Archive(usize),
}

pub(super) fn paint(app: &mut App, ui: &mut egui::Ui, entry: Entry<'_>) -> egui::Response {
    let p = app.palette;
    let (rect, response) = ui.allocate_exact_size(
        vec2(ui.available_width(), theme::ROW_HEIGHT),
        Sense::click(),
    );
    let response = response.on_hover_cursor(egui::CursorIcon::PointingHand);
    let hover = u32::from(response.hovered()) << 1;
    let (id, title, chat, hit) = match entry {
        Entry::Archive(count) => {
            let sheet = Sheet::new(20, hover);
            if ui.is_rect_visible(rect) {
                if response.hovered() {
                    paint_row_tile(ui, rect, p.surface_hover);
                }
                let at = |x| pos2(x, rect.center().y);
                let icon = Rect::from_center_size(at(rect.left() + 38.), Vec2::splat(22.));
                Icon::Archive.image(p.secondary, 22.).paint_at(ui, icon);
                ui.painter().text(
                    at(rect.left() + 76.),
                    egui::Align2::LEFT_CENTER,
                    sheet.label(16),
                    theme::medium(14.5),
                    p.text,
                );
                ui.painter().text(
                    at(rect.right() - 16.),
                    egui::Align2::RIGHT_CENTER,
                    count.to_string(),
                    theme::regular(12.5),
                    p.secondary,
                );
            }
            if response.clicked() {
                app.show_archived = true;
            }
            return response;
        }
        Entry::Chat(c) => (&c.id, app.chat_title(c), Some(c), None),
        Entry::Hit(m) => (
            &m.chat,
            app.chat(&m.chat)
                .map(|c| app.chat_title(c))
                .unwrap_or_else(|| app.display_name_or(&m.chat, None)),
            None,
            Some(m),
        ),
        Entry::Contact(c) => (
            &c.id,
            c.display_name()
                .map(str::to_owned)
                .unwrap_or_else(|| app.display_name_or(&c.id, None)),
            None,
            None,
        ),
    };
    if ui.is_rect_visible(rect) {
        let typing = chat.map(|c| app.typing_in(&c.id)).unwrap_or_default();
        let draft = chat.and_then(|c| app.draft_for(&c.id));
        let last = chat.and_then(|c| c.last.as_ref());
        let selected = app.open_chat.as_ref() == Some(id);
        let unread = chat.map_or(0, |c| c.unread);
        let muted = chat.is_some_and(|c| c.muted(crate::util::now()));
        let sent = hit.map_or_else(|| last.is_some_and(|l| l.from_me), |m| m.from_me);
        let group = chat.map_or_else(
            || crate::model::ChatKind::from_id(id) == crate::model::ChatKind::Group,
            Chat::is_group,
        );
        let facts = [
            selected,
            response.hovered(),
            unread > 0,
            muted,
            chat.is_some_and(|c| c.pinned),
            !typing.is_empty(),
            draft.is_some(),
            last.is_some(),
            sent,
            group,
        ];
        let flags = facts
            .into_iter()
            .rev()
            .fold(0, |n, b| (n << 1) | u32::from(b));
        let kind = match entry {
            Entry::Chat(_) => 17,
            Entry::Hit(_) => 18,
            _ => 19,
        };
        let sheet = Sheet::new(kind, flags);
        let has = |role| sheet.items().any(|r| r.0 == role);
        if has(1) {
            paint_row_tile(ui, rect, p.surface_active);
        } else if has(2) {
            paint_row_tile(ui, rect, p.surface_hover);
        }
        let avatar =
            Rect::from_center_size(pos2(rect.left() + 38., rect.center().y), Vec2::splat(48.));
        widgets::paint_avatar(ui, &p, avatar, &title, id, app.avatar(id).as_deref());
        let left = rect.left() + 76.;
        let mut right = rect.right() - 14.;
        let mut x = left;
        let top = rect.top() + 14.;
        let mut name_width = right - left;
        if kind != 19 {
            let stamp = hit
                .map(|m| m.timestamp)
                .or_else(|| {
                    chat.filter(|c| c.last_activity > 0)
                        .map(|c| c.last_activity)
                })
                .map(crate::util::chat_stamp)
                .unwrap_or_default();
            let color = if has(4) { p.accent } else { p.dim };
            let time = ui
                .painter()
                .layout_no_wrap(stamp, theme::regular(11.5), color);
            let origin = right - time.size().x;
            ui.painter().galley(pos2(origin, top + 1.), time, color);
            name_width = (origin - 8. - left).max(0.);
        }
        let font = if has(3) {
            theme::semibold(14.5)
        } else {
            theme::medium(14.5)
        };
        widgets::line(ui, &title, font, p.text, name_width, 1).paint(ui, pos2(left, top), p.text);
        let y = rect.top() + 38.;
        let middle = |x| pos2(x, y + 8.);
        let color = if has(4) { p.secondary } else { p.dim };
        let mut prefix = String::new();
        for (role, caption) in sheet.items() {
            match role {
                5 => right -= widgets::badge(ui, &p, middle(right - 10.), unread, muted) + 6.,
                6 | 7 => {
                    let (icon, size) = if role == 6 {
                        (Icon::VolumeX, 15.)
                    } else {
                        (Icon::Pin, 14.)
                    };
                    let area = Rect::from_center_size(middle(right - 8.), Vec2::splat(size));
                    icon.image(p.dim, size).paint_at(ui, area);
                    right -= 20.;
                }
                11 => {
                    let tick = Rect::from_center_size(middle(x + 8.), Vec2::splat(16.));
                    widgets::ticks(ui, &p, tick, last.unwrap().status);
                    x += 20.;
                }
                12 | 14 => {
                    prefix = if role == 14 {
                        caption.to_owned()
                    } else {
                        let sender = if let Some(m) = hit {
                            app.display_name_or(&m.sender, m.sender_name.as_deref())
                        } else {
                            let m = last.unwrap();
                            app.display_name_or(&m.sender, m.sender_name.as_deref())
                        };
                        let first = sender.split_whitespace().next().unwrap_or(&sender);
                        format!("{first}{caption}")
                    };
                    let who = widgets::line(
                        ui,
                        &prefix,
                        theme::regular(13.),
                        color,
                        (right - x) * 0.5,
                        1,
                    );
                    who.paint(ui, pos2(x, y), color);
                    x += who.size().x;
                }
                13 => {
                    let summary =
                        hit.map_or_else(|| last.unwrap().summary.clone(), Message::summary);
                    let plain = crate::markup::plain(&app.resolve_mention_tokens(&summary), &[]);
                    let line = widgets::line(
                        ui,
                        &plain,
                        theme::regular(13.),
                        color,
                        (right - x).max(0.),
                        1,
                    );
                    line.paint(ui, pos2(x, y), color);
                    if let Some(m) = last
                        && (line.galley.elided || m.full.trim_end() != m.summary)
                    {
                        let area = Rect::from_min_max(
                            pos2(left, y - 4.),
                            pos2(right, y + line.size().y.max(16.) + 4.),
                        );
                        full_preview_tooltip(app, ui, id, area, &prefix, &m.full);
                    }
                }
                8..=10 => {
                    let label = if role == 9 {
                        format!("{}{caption}", typing[0].1.trim_start_matches('~'))
                    } else {
                        caption.to_owned()
                    };
                    let line = widgets::line(
                        ui,
                        &label,
                        theme::medium(13.),
                        p.accent,
                        (right - x).max(0.),
                        1,
                    );
                    line.paint(ui, pos2(x, y), p.accent);
                    if role == 10 {
                        x += line.size().x;
                        let draft = app.draft_for(id).unwrap_or_default();
                        widgets::line(
                            ui,
                            draft,
                            theme::regular(13.),
                            color,
                            (right - x).max(0.),
                            1,
                        )
                        .paint(ui, pos2(x, y), color);
                    }
                }
                15 => {
                    if let Some(phone) = crate::model::phone_of(id) {
                        widgets::line(
                            ui,
                            &format!("{caption}{phone}"),
                            theme::regular(13.),
                            p.dim,
                            right - x,
                            1,
                        )
                        .paint(ui, pos2(x, y), p.dim);
                    }
                }
                _ => {}
            }
        }
    }
    if response.clicked() {
        app.actions.push(match entry {
            Entry::Chat(_) => Action::OpenChat(id.clone()),
            Entry::Hit(m) => Action::OpenMessage {
                chat: id.clone(),
                message: m.id.clone(),
            },
            Entry::Contact(_) => Action::StartChat {
                id: id.clone(),
                name: title,
            },
            Entry::Archive(_) => unreachable!(),
        });
    }
    if let Some(chat) = chat {
        egui::Popup::context_menu(&response)
            .frame(widgets::menu_frame(&p))
            .show(|ui| {
                ui.set_min_width(190.);
                crate::ui::dialogs::context_menu(app, ui, chat, &p);
            });
    }
    response
}
