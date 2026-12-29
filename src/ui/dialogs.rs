//! Shortcuts, account, linking, contact, and chat dialogs.

use egui::{Align, CornerRadius, Frame, Layout, Margin, Sense, Stroke, pos2, vec2};

use crate::app::App;
use crate::model::{Action, Dialog};
use crate::theme::{self, Icon};

mod people;
pub(super) mod plan;
use people::{chat_info, forward};
pub(super) use people::{context_menu, header_menu};

pub fn show(app: &mut App, ctx: &egui::Context) {
    let Some(dialog) = app.dialog.clone() else {
        return;
    };
    let palette = app.palette;
    let frame = Frame::new()
        .fill(palette.overlay)
        .stroke(Stroke::new(1.0, palette.outline))
        .corner_radius(CornerRadius::same(theme::RADIUS + 4))
        .inner_margin(Margin::same(22))
        .shadow(egui::epaint::Shadow {
            offset: [0, 12],
            blur: 40,
            spread: 0,
            color: palette.shadow,
        });
    let response = egui::Modal::new(egui::Id::new("dialog"))
        .frame(frame)
        .backdrop_color(palette.shadow)
        .show(ctx, |ui| {
            ui.set_width(match dialog {
                Dialog::Shortcuts => 540.0,
                Dialog::About => 380.0,
                Dialog::ConfirmUnlink => 380.0,
                Dialog::PairWithPhone => 380.0,
                Dialog::NewContact => 380.0,
                Dialog::ChatInfo(_) => 360.0,
                Dialog::Forward { .. } => 420.0,
            });
            ui.spacing_mut().item_spacing.y = 8.0;
            match dialog {
                Dialog::Shortcuts => shortcuts(app, ui),
                Dialog::About => about(app, ui),
                Dialog::ConfirmUnlink => confirm_unlink(app, ui),
                Dialog::PairWithPhone => pair_with_phone(app, ui),
                Dialog::NewContact => new_contact(app, ui),
                Dialog::ChatInfo(id) => chat_info(app, ui, &id),
                Dialog::Forward { chat, message } => forward(app, ui, &chat, &message),
            }
        });
    if response.should_close() {
        app.actions.push(Action::CloseDialog);
    }
}

fn title(ui: &mut egui::Ui, app: &mut App, label: &str) {
    let palette = app.palette;
    ui.horizontal(|ui| {
        theme::text(ui, label, theme::bold(18.0), palette.text);
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if theme::icon_button(ui, Icon::X, 16.0, palette.secondary, palette.text, "Close")
                .clicked()
            {
                app.actions.push(Action::CloseDialog);
            }
        });
    });
    ui.add_space(4.0);
}

fn shortcuts(app: &mut App, ui: &mut egui::Ui) {
    let palette = app.palette;
    let sheet = plan::Sheet::new(12, app.settings.enter_sends.into());
    title(ui, app, sheet.label(1));
    let rows = sheet.items().skip(1).map(|(_, s)| s).collect::<Vec<_>>();
    let rows = rows.as_chunks::<2>().0;
    let keys_width = rows
        .iter()
        .map(|[key, _]| {
            ui.painter()
                .layout_no_wrap((*key).to_owned(), theme::semibold(13.), palette.text)
                .size()
                .x
        })
        .fold(0., f32::max);
    egui::ScrollArea::vertical()
        .id_salt("controls-help")
        .max_height(plan::dimensions(12, ui)[1])
        .auto_shrink([false, true])
        .show(ui, |ui| {
            egui::Grid::new("shortcuts")
                .num_columns(2)
                .min_col_width(keys_width)
                .spacing([18., 8.])
                .show(ui, |ui| {
                    for &[keys, what] in rows {
                        theme::text(ui, keys, theme::semibold(13.), palette.text);
                        theme::paragraph(ui, what, theme::regular(13.), palette.secondary);
                        ui.end_row();
                    }
                });
        });
}

fn about(app: &mut App, ui: &mut egui::Ui) {
    let palette = app.palette;
    let sheet = plan::Sheet::new(13, 0);
    title(ui, app, sheet.label(1));
    ui.horizontal(|ui| {
        let (logo, _) = ui.allocate_exact_size(egui::Vec2::splat(44.0), egui::Sense::hover());
        theme::logo(ui, logo.center(), 44.0);
        ui.vertical(|ui| {
            theme::text(ui, sheet.label(2), theme::bold(17.0), palette.text);
            theme::text(
                ui,
                format!("{} {}", sheet.label(3), env!("CARGO_PKG_VERSION")),
                theme::regular(13.0),
                palette.secondary,
            );
        });
    });
    ui.add_space(6.0);
    theme::paragraph(ui, sheet.label(4), theme::regular(13.0), palette.text);
    theme::paragraph(ui, sheet.label(5), theme::regular(12.5), palette.secondary);
    ui.add_space(6.0);
    ui.horizontal(|ui| {
        if theme::link(ui, sheet.label(6), theme::medium(13.0), palette.link).clicked() {
            app.actions
                .push(Action::OpenUrl(env!("CARGO_PKG_REPOSITORY").to_owned()));
        }
        theme::text(ui, "·", theme::regular(13.0), palette.dim);
        if theme::link(ui, sheet.label(7), theme::medium(13.0), palette.link).clicked() {
            app.actions.push(Action::OpenUrl(
                "https://github.com/oxidezap/whatsapp-rust".to_owned(),
            ));
        }
    });
}

fn confirm_unlink(app: &mut App, ui: &mut egui::Ui) {
    let palette = app.palette;
    title(ui, app, "Unlink this computer?");
    theme::paragraph(
        ui,
        "This removes the device from WhatsApp and deletes the chats stored here. You can link again with a new code.",
        theme::regular(13.5),
        palette.text,
    );
    ui.add_space(10.0);
    ui.horizontal(|ui| {
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if danger_button(ui, app, "Unlink") {
                app.actions.push(Action::Unlink);
            }
            if theme::pill_button(ui, &palette, "Cancel", false).clicked() {
                app.actions.push(Action::CloseDialog);
            }
        });
    });
}

fn pair_with_phone(app: &mut App, ui: &mut egui::Ui) {
    let palette = app.palette;
    title(ui, app, "Link with a phone number");
    theme::paragraph(
        ui,
        "Enter the WhatsApp phone number with its country code. Do not include a plus sign or leading zero. You will get a code to enter on the phone.",
        theme::regular(13.0),
        palette.secondary,
    );
    ui.add_space(4.0);
    let id = egui::Id::new("pair-phone");
    let submit = ui.memory(|memory| memory.has_focus(id))
        && ui.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Enter));
    Frame::new()
        .fill(palette.surface)
        .corner_radius(CornerRadius::same(theme::RADIUS))
        .inner_margin(Margin::symmetric(12, 8))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                // Set the row height from the field instead of the shorter label.
                ui.set_min_height(
                    ui.ctx()
                        .fonts_mut(|fonts| fonts.row_height(&theme::regular(16.0)))
                        + 4.0,
                );
                theme::text(ui, "+", theme::semibold(16.0), palette.secondary);
                let response = ui.add(
                    egui::TextEdit::singleline(&mut app.pair_phone)
                        .id(id)
                        .hint_text(
                            egui::RichText::new("15551234567")
                                .color(palette.dim)
                                .font(theme::regular(16.0)),
                        )
                        .font(theme::regular(16.0))
                        .text_color(palette.text)
                        .frame(egui::Frame::NONE)
                        .desired_width(f32::INFINITY),
                );
                if !response.has_focus() && app.pair_phone.is_empty() {
                    response.request_focus();
                }
            });
        });
    ui.add_space(8.0);
    ui.horizontal(|ui| {
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let ready = app.pair_phone.chars().filter(char::is_ascii_digit).count() >= 7;
            if (theme::pill_button(ui, &palette, "Get a code", ready).clicked() || submit) && ready
            {
                app.actions
                    .push(Action::PairWithPhone(app.pair_phone.clone()));
            }
            if theme::pill_button(ui, &palette, "Cancel", false).clicked() {
                app.actions.push(Action::CloseDialog);
            }
        });
    });
}

fn new_contact(app: &mut App, ui: &mut egui::Ui) {
    let palette = app.palette;
    title(ui, app, "New contact");
    theme::paragraph(
        ui,
        "Enter a phone number with its country code, without a plus sign or leading zero. Add a name to save the contact, or leave it blank to open the chat. WhatsApp uses the first name as the display name.",
        theme::regular(13.0),
        palette.secondary,
    );
    ui.add_space(4.0);
    let boxed =
        |ui: &mut egui::Ui, plus: bool, inner: &mut dyn FnMut(&mut egui::Ui) -> egui::Response| {
            Frame::new()
                .fill(palette.surface)
                .corner_radius(CornerRadius::same(theme::RADIUS))
                .inner_margin(Margin::symmetric(12, 8))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        // Use the field height to align the plus sign.
                        ui.set_min_height(
                            ui.ctx()
                                .fonts_mut(|fonts| fonts.row_height(&theme::regular(16.0)))
                                + 4.0,
                        );
                        if plus {
                            theme::text(ui, "+", theme::semibold(16.0), palette.secondary);
                        }
                        inner(ui)
                    })
                    .inner
                })
                .inner
        };
    macro_rules! edit {
        ($buffer:expr, $salt:literal, $hint:literal, $width:expr) => {
            egui::TextEdit::singleline($buffer)
                .id(egui::Id::new($salt))
                .hint_text(
                    egui::RichText::new($hint)
                        .color(palette.dim)
                        .font(theme::regular(16.0)),
                )
                .font(theme::regular(16.0))
                .text_color(palette.text)
                .frame(egui::Frame::NONE)
                .desired_width($width)
        };
    }
    let phone_empty = app.new_contact_phone.is_empty();
    let phone_field = boxed(ui, true, &mut |ui| {
        let response = ui.add(edit!(
            &mut app.new_contact_phone,
            "new-contact-phone",
            "15551234567",
            f32::INFINITY
        ));
        if !response.has_focus() && phone_empty {
            response.request_focus();
        }
        response
    });
    ui.add_space(4.0);
    let (first_field, last_field) = ui
        .horizontal(|ui| {
            let half = (ui.available_width() - ui.spacing().item_spacing.x) / 2.0 - 24.0;
            let first = boxed(ui, false, &mut |ui| {
                ui.add(edit!(
                    &mut app.new_contact_name,
                    "new-contact-first",
                    "First name",
                    half
                ))
            });
            let last = boxed(ui, false, &mut |ui| {
                ui.add(edit!(
                    &mut app.new_contact_last,
                    "new-contact-last",
                    "Surname",
                    half
                ))
            });
            (first, last)
        })
        .inner;
    let digits: String = app
        .new_contact_phone
        .chars()
        .filter(char::is_ascii_digit)
        .collect();
    let ready = digits.len() >= 7 && !app.new_contact_pending;
    let named = !app.new_contact_name.trim().is_empty() || !app.new_contact_last.trim().is_empty();
    let submitted =
        (phone_field.lost_focus() || first_field.lost_focus() || last_field.lost_focus())
            && ui.input(|input| input.key_pressed(egui::Key::Enter));
    ui.add_space(8.0);
    ui.horizontal(|ui| {
        if app.new_contact_pending {
            theme::spinner(ui, 16.0, palette.accent);
            theme::text(
                ui,
                "Checking the number…",
                theme::regular(12.5),
                palette.secondary,
            );
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let save = theme::pill_button(ui, &palette, "Save contact", ready && named).clicked();
            let message = theme::pill_button(ui, &palette, "Message", ready && !named).clicked();
            if theme::pill_button(ui, &palette, "Cancel", false).clicked() {
                app.actions.push(Action::CloseDialog);
            }
            // Enter saves a named contact or opens an unnamed chat.
            if ready && (save || (submitted && named)) {
                app.actions.push(Action::NewContact {
                    phone: digits.clone(),
                    first: app.new_contact_name.trim().to_owned(),
                    last: app.new_contact_last.trim().to_owned(),
                });
            } else if ready && (message || submitted) {
                app.actions.push(Action::NewContact {
                    phone: digits.clone(),
                    first: String::new(),
                    last: String::new(),
                });
            }
        });
    });
}

/// A filled button for a destructive action.
fn danger_button(ui: &mut egui::Ui, app: &mut App, label: &str) -> bool {
    let palette = app.palette;
    let galley = ui.painter().layout_no_wrap(
        label.to_owned(),
        theme::semibold(13.0),
        egui::Color32::WHITE,
    );
    let size = galley.size() + egui::vec2(36.0, 16.0);
    let (rect, response) = ui.allocate_exact_size(size, egui::Sense::click());
    if ui.is_rect_visible(rect) {
        let fill = if response.hovered() {
            palette.danger.gamma_multiply(0.85)
        } else {
            palette.danger
        };
        ui.painter().rect_filled(rect, rect.height() / 2.0, fill);
        ui.painter().galley(
            rect.center() - galley.size() / 2.0,
            galley,
            egui::Color32::WHITE,
        );
    }
    response
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .clicked()
}

#[cfg(feature = "demo")]
pub fn verify_sheets() {
    assert!(crate::desktop_text::current().is_some());
    tests::replay();
    plan::verify();
}

#[cfg(any(feature = "demo", test))]
mod tests {
    use super::*;
    use crate::model::{Chat, Contact};
    use crate::paths::AppDirs;
    use crate::settings::Settings;

    fn app(tag: &str) -> (App, egui::Context) {
        let root = std::env::temp_dir().join(format!(
            "whatsapp-dialogs-{tag}-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let (mut app, _events) = App::headless(AppDirs::under(&root), Settings::default());
        app.me = Some("9@s.whatsapp.net".into());
        let ctx = egui::Context::default();
        app.attach(&ctx);
        (app, ctx)
    }

    fn frame(app: &mut App, ctx: &egui::Context, events: Vec<egui::Event>) -> egui::FullOutput {
        let mut output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    vec2(1180.0, 780.0),
                )),
                events,
                ..Default::default()
            },
            |ui| show(app, ui.ctx()),
        );
        output.textures_delta.clear();
        output
    }

    fn text_at(output: &egui::FullOutput, label: &str) -> Option<egui::Pos2> {
        output
            .shapes
            .iter()
            .find_map(|clipped| match &clipped.shape {
                egui::Shape::Text(text) if text.galley.job.text == label => {
                    Some(text.pos + text.galley.size() / 2.0)
                }
                _ => None,
            })
    }

    fn click(app: &mut App, ctx: &egui::Context, pos: egui::Pos2) {
        for pressed in [true, false] {
            frame(
                app,
                ctx,
                vec![
                    egui::Event::PointerMoved(pos),
                    egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
            );
        }
    }

    fn contact(id: &str, name: &str) -> Contact {
        Contact {
            id: id.into(),
            full_name: Some(name.into()),
            push_name: None,
        }
    }

    #[cfg_attr(test, test)]
    fn forward_lists_writable_chats_newest_first_and_filters() {
        let (mut app, ctx) = app("forward");
        let direct = "4915112345@s.whatsapp.net";
        for (id, name, activity) in [
            ("1@g.us", "Older", 1),
            ("2@g.us", "Newest", 3),
            ("3@g.us", "Locked", 5),
            ("x@broadcast", "Bulletin", 6),
            (direct, "", 2),
        ] {
            let mut chat = Chat::new(id.into(), name.into());
            chat.last_activity = activity;
            chat.read_only = id == "3@g.us";
            app.chats.push(chat);
        }
        let phone = crate::util::phone("4915112345");
        app.dialog = Some(Dialog::Forward {
            chat: "1@g.us".into(),
            message: "m".into(),
        });

        frame(&mut app, &ctx, vec![]);
        let output = frame(&mut app, &ctx, vec![]);
        let newest = text_at(&output, "Newest").expect("row is drawn");
        let middle = text_at(&output, &phone).expect("row is drawn");
        let older = text_at(&output, "Older").expect("row is drawn");
        assert!(newest.y < middle.y && middle.y < older.y);
        assert!(text_at(&output, "Locked").is_none());
        assert!(text_at(&output, "Bulletin").is_none());

        click(&mut app, &ctx, newest);
        assert_eq!(
            app.actions,
            vec![Action::Forward {
                from_chat: "1@g.us".into(),
                message: "m".into(),
                to_chat: "2@g.us".into(),
            }]
        );
        app.actions.clear();

        for (query, shown) in [("old", "Older"), ("15112", phone.as_str())] {
            app.forward_search = query.into();
            let output = frame(&mut app, &ctx, vec![]);
            let rows: Vec<&str> = ["Newest", "Older", phone.as_str()]
                .into_iter()
                .filter(|title| text_at(&output, title).is_some())
                .collect();
            assert_eq!(rows, vec![shown], "query {query}");
        }
    }

    #[cfg_attr(test, test)]
    fn group_info_lists_cached_members_and_opens_one() {
        let (mut app, ctx) = app("members");
        for (id, name) in [("1@s.whatsapp.net", "Ada"), ("2@s.whatsapp.net", "Bob")] {
            app.contacts.insert(id.into(), contact(id, name));
        }
        let mut group = Chat::new("g@g.us".into(), "Team".into());
        group.participants = vec![
            "9@s.whatsapp.net".into(),
            "2@s.whatsapp.net".into(),
            "1@s.whatsapp.net".into(),
        ];
        app.chats.push(group);
        app.dialog = Some(Dialog::ChatInfo("g@g.us".into()));

        frame(&mut app, &ctx, vec![]);
        let output = frame(&mut app, &ctx, vec![]);
        assert!(text_at(&output, "Members (3)").is_some());
        let ada = text_at(&output, "Ada").expect("member row is drawn");
        let bob = text_at(&output, "Bob").expect("member row is drawn");
        assert!(ada.y < bob.y, "members are sorted by name");

        // A rename made outside events must be announced to the name cache.
        app.contacts.insert(
            "1@s.whatsapp.net".into(),
            contact("1@s.whatsapp.net", "Ida"),
        );
        assert!(text_at(&frame(&mut app, &ctx, vec![]), "Ada").is_some());
        app.invalidate_names();
        let output = frame(&mut app, &ctx, vec![]);
        assert!(text_at(&output, "Ada").is_none());
        assert!(text_at(&output, "Ida").is_some());
        let bob = text_at(&output, "Bob").expect("member row is drawn");

        click(&mut app, &ctx, bob);
        assert_eq!(
            app.actions,
            vec![Action::ShowDialog(Dialog::ChatInfo(
                "2@s.whatsapp.net".into()
            ))]
        );
    }

    #[cfg(feature = "demo")]
    pub(super) fn replay() {
        forward_lists_writable_chats_newest_first_and_filters();
        group_info_lists_cached_members_and_opens_one();
    }
}
