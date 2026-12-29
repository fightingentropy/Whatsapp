//! Project each bubble once, preserving the original caption for width
//! measurement and the original link for a cross-message transcript.
use super::*;
use crate::ui::dialogs::plan::Plan;

pub(super) struct Body<'a> {
    pub(super) plan: Plan<96>,
    text: Option<&'a str>,
    link: Option<String>,
    remainder: Option<String>,
}

impl<'a> Body<'a> {
    pub(super) fn new(view: &View<'_>, m: &'a Message) -> Self {
        let (family, text) = match &m.content {
            Content::Text { text, .. } => (0, Some(text.as_str())),
            Content::Image { caption, .. } => (1, caption.as_deref()),
            Content::Video { caption, .. } => (2, caption.as_deref()),
            Content::Document { caption, .. } => (3, caption.as_deref()),
            Content::Location { .. } => (4, None),
            Content::Poll { .. } => (5, None),
            Content::Revoked => (6, None),
            Content::ViewOnce { .. } => (7, None),
            Content::Unsupported { .. } => (8, None),
            Content::Audio { .. } => (9, None),
            Content::Sticker { .. } => (10, None),
            Content::Contact { .. } => (11, None),
        };
        let link = text
            .filter(|_| family == 0)
            .and_then(|text| crate::tiktok::find_playable(text, view.inline_sites));
        let remainder = link
            .as_deref()
            .map(|url| crate::tiktok::without_link(text.unwrap(), url));
        let flags = cards::bits([
            text.is_some(),
            m.quoted.is_some(),
            matches!(
                m.content,
                Content::Text {
                    preview: Some(_),
                    ..
                }
            ),
            link.is_some(),
            remainder.as_ref().is_some_and(|s| s.trim().is_empty()),
            m.forwarded,
            matches!(m.content, Content::Video { gif: true, .. }) && m.thumbnail.is_none(),
        ]);
        Self {
            plan: Plan::new(38, family | (flags << 4)),
            text,
            link,
            remainder,
        }
    }

    pub(super) fn draw(
        &self,
        ui: &mut egui::Ui,
        view: &View<'_>,
        m: &Message,
        cap: f32,
        reserve: f32,
        actions: &mut Vec<Action>,
    ) -> Option<Rect> {
        let plan = &self.plan;
        let p = view.palette;
        let width = if plan.has(20) {
            let measured = self.text.map(|text| {
                let body = shape(ui, view, m, text, cap);
                let rows = &body.galley.rows;
                let max = rows.iter().map(|r| r.row.size.x).fold(0., f32::max);
                let last = rows.last().map_or(0., |r| r.row.size.x);
                view.layout.body(max, last, cap, Some(reserve), None).0
            });
            view.layout.card(cap, measured)
        } else {
            cap
        };
        if let Some(quote) = &m.quoted {
            quote_block(ui, view, m, quote, width, actions);
        }
        if plan.has(3) {
            register(view, m, String::new());
        }
        let mut drawn = width;
        match &m.content {
            Content::Text { preview, .. } => {
                if plan.has(1) {
                    drawn =
                        tiktok_player(ui, view, m, self.link.as_deref().unwrap(), width, actions);
                } else if let Some(preview) = preview.as_ref().filter(|_| plan.has(2)) {
                    preview_card(ui, view, m, preview, width, actions);
                }
            }
            Content::Image { media, .. } => {
                drawn = picture(ui, view, m, media, width, None, actions)
            }
            Content::Sticker { media, animated } => {
                picture(ui, view, m, media, width, Some(*animated), actions);
            }
            Content::Video { media, seconds, .. } if plan.has(23) => {
                let detail = details(seconds.map(crate::util::duration), media.size);
                cards::attachment(
                    ui,
                    view,
                    m,
                    media,
                    (Icon::Video, plan.label(23), &detail),
                    width,
                    actions,
                );
            }
            Content::Video { media, .. } => {
                drawn = cards::poster(ui, view, m, media, width, actions)
            }
            Content::Audio {
                media,
                seconds,
                waveform,
                ..
            } => cards::voice(ui, view, m, media, (*seconds, waveform), width, actions),
            Content::Document {
                media,
                file_name,
                pages,
                ..
            } => {
                let detail = details(
                    pages.map(|n| format!("{n} page{}", if n == 1 { "" } else { "s" })),
                    media.size,
                );
                cards::attachment(
                    ui,
                    view,
                    m,
                    media,
                    (Icon::FileText, file_name, &detail),
                    width,
                    actions,
                );
            }
            Content::Location {
                latitude,
                longitude,
                name,
                address,
            } => {
                let title = name.as_deref().unwrap_or_else(|| plan.label(11));
                info(ui, m.from_me, &p, Icon::MapPin, title, |ui| {
                    if let Some(address) = address {
                        widgets::rich_text(ui, address, theme::regular(12.5), p.secondary);
                    }
                    if theme::link(ui, plan.label(12), theme::regular(12.5), p.link).clicked() {
                        actions.push(Action::OpenUrl(format!("https://www.openstreetmap.org/?mlat={latitude}&mlon={longitude}#map=16/{latitude}/{longitude}")));
                    }
                });
            }
            Content::Contact {
                display_name,
                vcard,
            } => {
                info(ui, m.from_me, &p, Icon::Contact, display_name, |ui| {
                    let phone = vcard
                        .lines()
                        .find(|s| s.starts_with("TEL"))
                        .and_then(|s| s.rsplit(':').next())
                        .map(str::trim);
                    if let Some(phone) = phone.filter(|s| !s.is_empty()) {
                        theme::text(ui, phone, theme::regular(12.5), p.secondary);
                    }
                });
            }
            Content::Poll { question, options } => {
                ui.allocate_ui_with_layout(vec2(width, 0.), Layout::top_down(Align::Min), |ui| {
                    ui.set_width(width);
                    widgets::rich_text(ui, question, theme::semibold(14.), p.text);
                    for choice in options {
                        ui.horizontal(|ui| {
                            theme::icon(ui, Icon::CircleCheck, 14., p.dim);
                            widgets::rich_text(ui, choice, theme::regular(13.5), p.text);
                        });
                    }
                    theme::text(ui, plan.label(13), theme::regular(11.5), p.dim);
                });
            }
            other => {
                let (icon, text, once) = match other {
                    Content::Revoked => (Icon::Ban, plan.label(14).to_owned(), None),
                    Content::Unsupported { what } => {
                        (Icon::CircleAlert, format!("{}{what}", plan.label(16)), None)
                    }
                    Content::ViewOnce { what, opened } => {
                        if *opened {
                            (Icon::CircleDashed, plan.label(15).to_owned(), Some(true))
                        } else {
                            (Icon::ViewOnce, what.label().to_owned(), Some(false))
                        }
                    }
                    _ => unreachable!(),
                };
                mirrored_row(
                    ui,
                    m.from_me,
                    |ui| {
                        theme::icon(ui, icon, 14., p.dim);
                    },
                    |ui| {
                        if let Some(opened) = once {
                            let text = egui::RichText::new(text)
                                .font(theme::regular(13.5))
                                .color(p.secondary);
                            ui.add(
                                egui::Label::new(if opened { text.italics() } else { text })
                                    .selectable(false),
                            );
                        } else {
                            theme::text(ui, text, theme::regular(13.5), p.secondary);
                        }
                    },
                );
            }
        }
        if plan.has(4) {
            register(view, m, self.text.unwrap().to_owned());
            return None;
        }
        let text = self.remainder.as_deref().or(self.text)?;
        let (wrap, span) = match plan
            .items()
            .find_map(|(op, _)| (5..=8).contains(&op).then_some(op))?
        {
            5 => (width, None),
            6 => (
                if self.link.is_some() {
                    width
                } else {
                    width.max(drawn)
                },
                Some(width.max(drawn)),
            ),
            7 => (width, Some(drawn)),
            _ => (drawn, Some(drawn)),
        };
        rich_body(ui, view, m, text, wrap, Some(reserve), span, actions)
    }
}

fn register(view: &View<'_>, m: &Message, text: String) {
    let row = Arc::new(transcript_row(view, m, text, Vec::new()));
    view.copy_rows
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .push(Arc::clone(&row));
    if view.capture_selection.get() {
        view.selection.replace(Some(rows::Selection::new(row)));
    }
}

fn details(prefix: Option<String>, bytes: u64) -> String {
    let size = crate::util::bytes(bytes);
    prefix.map_or_else(|| size.clone(), |part| format!("{part} · {size}"))
}

fn info(
    ui: &mut egui::Ui,
    own: bool,
    p: &Palette,
    icon: Icon,
    title: &str,
    detail: impl FnOnce(&mut egui::Ui),
) {
    mirrored_row(
        ui,
        own,
        |ui| {
            theme::icon(ui, icon, 18., p.accent);
        },
        |ui| {
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 1.;
                widgets::rich_text(ui, title, theme::medium(14.), p.text);
                detail(ui);
            });
        },
    );
}
