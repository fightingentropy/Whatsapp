//! Native bindings for the contact, group and forwarding panes. Actions
//! are queued after layout and always resolve against this frame's model.
use super::*;
use crate::model::{Chat, ChatKind};
use crate::ui::widgets;
use plan::Sheet;

fn facts(app: &App, c: &Chat) -> u32 {
    let p = app.presence.get(&c.id);
    let named = app
        .contacts
        .get(&c.id)
        .and_then(|c| c.full_name.as_ref())
        .is_some_and(|s| !s.is_empty());
    let flags = [
        c.is_group(),
        !c.participants.is_empty(),
        app.me.as_ref() == Some(&c.id),
        c.phone().is_some(),
        named,
        app.chat(&c.id).is_some(),
        c.pinned,
        c.archived,
        c.muted(crate::util::now()),
        app.contact_edit.is_some(),
        p.is_some_and(|p| p.online),
        p.is_some_and(|p| p.last_seen.is_some()),
        c.muted_until == Some(0),
        c.muted_until.is_some(),
        c.unread > 0,
    ];
    flags
        .into_iter()
        .rev()
        .fold(0, |n, b| (n << 1) | u32::from(b))
}

fn icon(role: u8) -> Icon {
    match role {
        11 => Icon::MessageCircle,
        12 => Icon::User,
        13 => Icon::Copy,
        14 | 21 | 22 => Icon::BellOff,
        15 => Icon::Bell,
        16 => Icon::Pin,
        17 => Icon::PinOff,
        18 | 19 => Icon::Archive,
        20 => Icon::CheckCheck,
        24 => Icon::Info,
        25 => Icon::X,
        _ => unreachable!("unknown chat control"),
    }
}

fn activate(app: &mut App, c: &Chat, role: u8, sheet: bool) {
    let id = c.id.clone();
    let action = match role {
        11 => Action::StartChat {
            id,
            name: app.chat_title(c),
        },
        12 => Action::EditContact(app.chat_title(c).trim_start_matches('~').to_owned()),
        13 => Action::CopyText(format!("+{}", c.phone().expect("number control"))),
        14 => Action::SetMuted(id, Some(0)),
        15 => Action::SetMuted(id, None),
        16 | 17 => Action::SetPinned(id, role == 16),
        18 | 19 => Action::SetArchived(id, role == 18),
        20 => Action::MarkRead(id),
        21 => Action::SetMuted(id, Some(crate::util::now() + 8 * 3600)),
        22 => Action::SetMuted(id, Some(crate::util::now() + 7 * 86_400)),
        24 => Action::ShowDialog(Dialog::ChatInfo(id)),
        25 => Action::CloseChat,
        _ => return,
    };
    app.actions.push(action);
    if sheet && matches!(role, 11 | 18 | 19) {
        app.actions.push(Action::CloseDialog);
    }
}

pub(in crate::ui) fn context_menu(app: &mut App, ui: &mut egui::Ui, c: &Chat, p: &theme::Palette) {
    menu(app, ui, c, p, 14);
}
pub(in crate::ui) fn header_menu(app: &mut App, ui: &mut egui::Ui, c: &Chat) {
    let p = app.palette;
    menu(app, ui, c, &p, 42);
}
fn menu(app: &mut App, ui: &mut egui::Ui, c: &Chat, p: &theme::Palette, surface: u32) {
    for (role, caption) in Sheet::new(surface, facts(app, c)).items() {
        if role == 23 {
            widgets::menu_separator(ui, p);
        } else if widgets::menu_item(ui, p, Some(icon(role)), caption) {
            activate(app, c, role, false);
        }
    }
}

fn buttons(app: &mut App, ui: &mut egui::Ui, c: &Chat, sheet: &Sheet) {
    let items: Vec<_> = sheet
        .items()
        .filter(|(role, _)| (11..=19).contains(role))
        .collect();
    let mut widths: Vec<_> = items
        .iter()
        .map(|(_, s)| theme::soft_button_width(ui, s, true))
        .collect();
    let mut start = 0;
    let mut fired = None;
    while start < items.len() {
        let fit = plan::layout(
            1,
            ui.available_width(),
            ui.spacing().item_spacing.x,
            &mut widths[start..],
        );
        assert!((1..=items.len() - start).contains(&fit));
        ui.horizontal(|ui| {
            ui.add_space(widths[start]);
            for &(role, label) in &items[start..start + fit] {
                if theme::soft_button(ui, &app.palette, Some(icon(role)), label, false).clicked() {
                    fired = Some(role);
                }
            }
        });
        start += fit;
    }
    if let Some(role) = fired {
        activate(app, c, role, true);
    }
}

fn people(
    app: &mut App,
    ui: &mut egui::Ui,
    geometry: &[f32; 8],
    members: bool,
    count: usize,
    lookup: impl Fn(&App, usize) -> (String, String),
) -> Option<String> {
    let p = app.palette;
    let [height, limit, size, center, left, right, corner, _] = *geometry;
    let mut clicked = None;
    egui::ScrollArea::vertical()
        .id_salt(if members { "members" } else { "forward-chats" })
        .max_height(limit)
        .auto_shrink([false, true])
        .show_rows(ui, height, count, |ui, range| {
            ui.spacing_mut().item_spacing.y = 0.;
            for i in range {
                let (id, name) = lookup(app, i);
                let (rect, response) =
                    ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::click());
                if ui.is_rect_visible(rect) {
                    if response.hovered() {
                        ui.painter().rect_filled(rect, corner, p.surface_hover);
                    }
                    let at = |x| pos2(rect.left() + x, rect.center().y);
                    let avatar = egui::Rect::from_center_size(at(center), egui::Vec2::splat(size));
                    let initials = if members {
                        name.trim_start_matches('~')
                    } else {
                        &name
                    };
                    widgets::paint_avatar(
                        ui,
                        &p,
                        avatar,
                        initials,
                        &id,
                        app.avatar(&id).as_deref(),
                    );
                    let font = if members {
                        theme::regular(13.)
                    } else {
                        theme::medium(14.5)
                    };
                    let line =
                        widgets::line(ui, &name, font, p.text, rect.width() - left - right, 1);
                    line.paint(ui, at(left) - vec2(0., line.size().y / 2.), p.text);
                    if !members {
                        ui.painter().hline(
                            at(left).x..=rect.right(),
                            rect.bottom() - 0.5,
                            Stroke::new(1., p.outline),
                        );
                    }
                }
                if response
                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                    .clicked()
                {
                    clicked = Some(id);
                }
            }
        });
    clicked
}

pub(super) fn forward(app: &mut App, ui: &mut egui::Ui, from_chat: &str, message: &str) {
    let sheet = Sheet::new(11, 0);
    title(ui, app, sheet.label(1));
    let p = app.palette;
    let search = widgets::search_field(
        ui,
        &p,
        egui::Id::new("forward-search"),
        &mut app.forward_search,
        sheet.label(2),
        ui.available_width(),
    );
    if ui.memory(|m| m.focused().is_none()) {
        search.request_focus();
    }
    ui.add_space(4.);
    let chats = app.directory(3).chats;
    let geometry = plan::dimensions(11, ui);
    let selected = people(app, ui, &geometry, false, chats.len(), |app, i| {
        let chat = &app.chats[chats[i]];
        (chat.id.clone(), app.chat_title(chat))
    });
    if chats.is_empty() {
        ui.add_space(12.);
        ui.horizontal(|ui| {
            ui.add_space(8.);
            theme::text(ui, sheet.label(3), theme::regular(13.5), p.secondary);
        });
        ui.add_space(12.);
    }
    if let Some(to_chat) = selected
        && app
            .chat(&to_chat)
            .is_some_and(|c| !c.read_only && c.kind != ChatKind::Broadcast)
    {
        app.actions.push(Action::Forward {
            from_chat: from_chat.into(),
            message: message.into(),
            to_chat,
        });
    }
}

pub(super) fn chat_info(app: &mut App, ui: &mut egui::Ui, id: &str) {
    let c = app
        .chat(id)
        .cloned()
        .unwrap_or_else(|| Chat::new(id.to_owned(), app.display_name(id)));
    let sheet = Sheet::new(10, facts(app, &c));
    let geometry = plan::dimensions(10, ui);
    title(ui, app, sheet.label(1));
    let picture = app.avatar_full(id).or_else(|| app.avatar(id));
    let p = app.palette;
    let name = app.chat_title(&c);
    ui.vertical_centered(|ui| {
        widgets::avatar(ui, &p, &name, id, geometry[7], picture.as_deref());
        ui.add_space(6.);
        for (role, s) in sheet.items() {
            match role {
                2 => {
                    app.contact_edit = None;
                    widgets::selectable_rich_text(ui, &name, theme::bold(19.), p.text);
                }
                3 => edit_name(app, ui, id, &sheet),
                4 => {
                    theme::selectable_text(
                        ui,
                        crate::util::phone(c.phone().expect("number")),
                        theme::regular(13.5),
                        p.secondary,
                    );
                }
                5 => {
                    theme::text(
                        ui,
                        format!("{} {s}", c.participants.len()),
                        theme::regular(13.5),
                        p.secondary,
                    );
                }
                6 => {
                    theme::text(ui, s, theme::regular(12.5), p.dim);
                }
                7 => {
                    let time = app.presence[id].last_seen.expect("timestamp");
                    theme::text(
                        ui,
                        format!("{s} {}", crate::util::chat_stamp(time).to_lowercase()),
                        theme::regular(12.5),
                        p.dim,
                    );
                }
                _ => {}
            }
        }
    });
    ui.add_space(8.);
    let label = sheet.label(10);
    if !label.is_empty() {
        let names = app.member_names(&c);
        let n = names.list.len();
        theme::text(
            ui,
            format!("{label} ({n})"),
            theme::medium(12.5),
            p.secondary,
        );
        ui.add_space(4.);
        if let Some(member) = people(app, ui, &geometry, true, n, |_, i| names.list[i].clone())
            && Some(&member) != app.me.as_ref()
        {
            app.actions
                .push(Action::ShowDialog(Dialog::ChatInfo(member)));
        }
        ui.add_space(6.);
    }
    for (role, s) in sheet.items() {
        let note = match role {
            8 => format!(
                "{s} {}",
                crate::util::chat_stamp(c.muted_until.expect("mute time"))
            ),
            9 => s.to_owned(),
            _ => continue,
        };
        theme::text(ui, note, theme::regular(12.5), p.secondary);
    }
    ui.add_space(4.);
    buttons(app, ui, &c, &sheet);
}

fn edit_name(app: &mut App, ui: &mut egui::Ui, id: &str, sheet: &Sheet) {
    let palette = app.palette;
    let Some((first, last)) = app.contact_edit.as_mut() else {
        return;
    };
    let mut submit = false;
    ui.horizontal(|ui| {
        ui.add_space((ui.available_width() - 288.0).max(0.0) / 2.0);
        let name_field = |ui: &mut egui::Ui, buffer: &mut String, salt: &str, hint| {
            Frame::new()
                .fill(palette.surface)
                .corner_radius(CornerRadius::same(theme::RADIUS))
                .inner_margin(Margin::symmetric(10, 5))
                .show(ui, |ui| {
                    ui.add(
                        egui::TextEdit::singleline(buffer)
                            .id(egui::Id::new(salt))
                            .hint_text(
                                egui::RichText::new(hint)
                                    .color(palette.dim)
                                    .font(theme::semibold(15.0)),
                            )
                            .font(theme::semibold(15.0))
                            .text_color(palette.text)
                            .frame(Frame::NONE)
                            .desired_width(108.0),
                    )
                })
                .inner
        };
        let first_field = name_field(ui, first, "contact-first", sheet.label(3));
        let last_field = name_field(ui, last, "contact-last", sheet.label(26));
        if ui.memory(|memory| memory.focused().is_none()) {
            first_field.request_focus();
        }
        submit = (first_field.lost_focus() || last_field.lost_focus())
            && ui.input(|input| input.key_pressed(egui::Key::Enter));
        if theme::icon_button(
            ui,
            Icon::Check,
            18.0,
            palette.secondary,
            palette.accent,
            sheet.label(27),
        )
        .clicked()
        {
            submit = true;
        }
    });
    if submit && !(first.trim().is_empty() && last.trim().is_empty()) {
        app.actions.push(Action::SaveContact {
            id: id.into(),
            first: first.trim().into(),
            last: last.trim().into(),
        });
        app.contact_edit = None;
    }
}
