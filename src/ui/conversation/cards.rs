//! Binds the current message to Blood's card plan. A plan can describe
//! widgets and choices but cannot name a file or address a different chat.
use super::*;
use crate::ui::dialogs::plan::Plan;
use crate::video::{Playback, State as VideoState};
#[cfg(any(not(blood_text), feature = "demo", test))]
pub(in crate::ui) mod portable;

pub(in crate::ui) type Card = Plan<192>;
const PHOTO: u32 = 30;
const STICKER: u32 = 31;
const GIF: u32 = 32;
const VIDEO: u32 = 33;
const FILE: u32 = 34;
const AUDIO: u32 = 35;
pub(in crate::ui) const PLAYER: u32 = 36;
pub(super) const LINK: u32 = 37;

pub(in crate::ui) fn bits<const N: usize>(flags: [bool; N]) -> u32 {
    flags
        .into_iter()
        .rev()
        .fold(0, |n, v| (n << 1) | u32::from(v))
}

pub(in crate::ui) fn playback(active: Option<&Playback>) -> u32 {
    active.map_or(0, |p| {
        bits([
            p.is_playing(),
            p.state == VideoState::Loading,
            p.state == VideoState::Failed,
            false,
            true,
            p.muted,
            p.has_audio,
            p.duration > 0.,
        ]) << 4
    })
}

fn media(kind: u32, view: &View<'_>, file: &Media, extra: u32) -> Card {
    // The user's download preference and hard transfer limit are checked
    // before any ordinary attachment is offered for automatic retrieval.
    let flags = bits([
        file.path.is_some(),
        matches!(file.state, MediaState::Downloading),
        matches!(file.state, MediaState::Failed(_)),
        view.auto_download && file.size <= AUTO_DOWNLOAD_LIMIT,
    ]);
    Card::new(kind, flags | extra)
}

pub(in crate::ui) fn glyph(role: u8) -> Icon {
    match role {
        2 => Icon::Download,
        3 => Icon::Sticker,
        4 => Icon::CircleAlert,
        5 => Icon::Play,
        6 => Icon::Refresh,
        7 => Icon::ExternalLink,
        8 => Icon::Pause,
        25 => Icon::Volume2,
        26 => Icon::VolumeX,
        _ => unreachable!("invalid card icon"),
    }
}

pub(in crate::ui) fn meter(
    op: u32,
    left: f32,
    width: f32,
    progress: f32,
    input: &[f32],
    out: &mut [f32],
) -> usize {
    let Some(engine) = crate::desktop_text::current() else {
        #[cfg(any(not(blood_text), feature = "demo", test))]
        return portable::meter(op, left, width, progress, input, out);
        #[cfg(all(blood_text, not(any(feature = "demo", test))))]
        unreachable!("desktop meter engine missing")
    };
    let n = (engine.layout.meter)(
        op,
        left,
        width,
        progress,
        input.as_ptr(),
        input.len(),
        out.as_mut_ptr(),
        out.len(),
    ) as usize;
    assert!(n > 0 && n <= out.len());
    #[cfg(feature = "demo")]
    {
        let mut expected = vec![0.; out.len()];
        assert_eq!(
            n,
            portable::meter(op, left, width, progress, input, &mut expected)
        );
        assert!(
            out[..n]
                .iter()
                .zip(&expected)
                .all(|(a, b)| (a - b).abs() < 0.001),
            "meter {op}"
        );
    }
    n
}

pub(super) fn wave(
    ui: &egui::Ui,
    p: &Palette,
    r: Rect,
    input: &[f32],
    progress: Option<f32>,
) -> f32 {
    let mut bars = vec![0.; 3 + 2 * (r.width() / 3.) as usize];
    let n = meter(
        u32::from(progress.is_none()),
        r.left(),
        r.width(),
        progress.unwrap_or(0.),
        input,
        &mut bars,
    );
    let quiet = p.secondary.gamma_multiply(0.7);
    for bar in bars[1..n].as_chunks::<2>().0 {
        let rect = Rect::from_center_size(pos2(bar[0], r.center().y), vec2(2., bar[1].abs()));
        ui.painter()
            .rect_filled(rect, 1., if bar[1] < 0. { p.accent } else { quiet });
    }
    bars[0]
}

fn download(chat: &str, m: &Message) -> Action {
    Action::Download {
        chat: chat.to_owned(),
        message: m.id.clone(),
    }
}

// Interpret only typed commands available on this particular attachment.
// The same card can appear inline, inside a quote or below a group name.
fn activate(
    plan: &Card,
    view: &View<'_>,
    m: &Message,
    file: &Media,
    visible: bool,
    response: egui::Response,
    actions: &mut Vec<Action>,
) {
    let mut response = response.on_hover_cursor(egui::CursorIcon::PointingHand);
    if plan.has(14) {
        response = response.on_hover_text(plan.label(14));
    }
    let click = response.clicked();
    let action = if plan.has(15) && response.double_clicked() {
        Action::PreviewVideo {
            chat: m.chat.clone(),
            message: m.id.clone(),
        }
    } else if click && plan.has(14) {
        Action::PlayVideo {
            chat: m.chat.clone(),
            message: m.id.clone(),
        }
    } else if (visible && plan.has(10)) || (click && plan.has(11)) {
        download(if plan.has(14) { &m.chat } else { &view.chat.id }, m)
    } else if click
        && plan.has(12)
        && let Some(path) = &file.path
    {
        Action::OpenFile(path.clone())
    } else {
        return;
    };
    actions.push(action);
}

fn detail(plan: &Card, file: &Media, text: String) -> String {
    match &file.state {
        MediaState::Failed(reason) if plan.has(18) => format!("{reason}{}", plan.label(18)),
        _ => text,
    }
}

pub(super) fn attachment(
    ui: &mut egui::Ui,
    view: &View<'_>,
    m: &Message,
    file: &Media,
    label: (Icon, &str, &str),
    width: f32,
    actions: &mut Vec<Action>,
) {
    let p = view.palette;
    let plan = media(FILE, view, file, 0);
    let (action, _) = plan.items().next().unwrap();
    let card = width - 20.;
    let response = Frame::new()
        .fill(p.window.gamma_multiply(0.35))
        .corner_radius(CornerRadius::same(8))
        .inner_margin(Margin::symmetric(10, 8))
        .show(ui, |ui| {
            ui.set_width(card);
            ui.allocate_ui_with_layout(
                vec2(card, 52.),
                Layout::left_to_right(Align::Center),
                |ui| {
                    let (disc, _) = ui.allocate_exact_size(Vec2::splat(36.), Sense::hover());
                    ui.painter()
                        .circle_filled(disc.center(), 18., p.accent.gamma_multiply(0.25));
                    theme::paint_icon(ui, label.0, disc, 18., p.accent);
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 1.;
                        ui.set_width(card - 70.);
                        widgets::rich_text(ui, label.1, theme::medium(14.), p.text);
                        theme::text(
                            ui,
                            detail(&plan, file, label.2.to_owned()),
                            theme::regular(12.),
                            p.secondary,
                        );
                    });
                    if action == 1 {
                        theme::spinner(ui, 18., p.accent);
                    } else {
                        theme::icon(ui, glyph(action), 18., p.secondary);
                    }
                },
            );
        })
        .response;
    let hit = ui.interact(
        response.rect,
        ui.id().with(("attachment", &m.id)),
        Sense::click(),
    );
    activate(
        &plan,
        view,
        m,
        file,
        ui.is_rect_visible(response.rect),
        hit,
        actions,
    );
}

pub(super) fn voice(
    ui: &mut egui::Ui,
    view: &View<'_>,
    m: &Message,
    file: &Media,
    metadata: (Option<u32>, &[u8]),
    width: f32,
    actions: &mut Vec<Action>,
) {
    use crate::audio::State;
    let p = view.palette;
    let status = view.player.status(&m.id);
    let flags = bits([
        status.state == State::Playing,
        status.state == State::Loading,
        false,
        status.state == State::Paused,
    ]) << 4;
    let plan = media(AUDIO, view, file, flags);
    let (role, tip) = plan.items().next().unwrap();
    let fill = p.accent.gamma_multiply(0.22);
    let raw = if metadata.1.is_empty() {
        view.player.bars(&m.id).unwrap_or_default()
    } else {
        metadata.1
    };
    let bars = if raw.is_empty() {
        vec![12.; crate::voice::BARS]
    } else {
        raw.iter().map(|&b| f32::from(b)).collect()
    };
    let mut requested = false;
    ui.allocate_ui_with_layout(
        vec2(width, 36.),
        Layout::left_to_right(Align::Center),
        |ui| {
            ui.spacing_mut().item_spacing.x = 10.;
            if role == 1 {
                let (rect, _) = ui.allocate_exact_size(Vec2::splat(36.), Sense::hover());
                ui.painter().circle_filled(rect.center(), 18., fill);
                ui.scope_builder(egui::UiBuilder::new().max_rect(rect), |ui| {
                    ui.centered_and_justified(|ui| {
                        theme::spinner(ui, 18., p.accent);
                    });
                });
            } else if theme::circle_button(
                ui,
                glyph(role),
                36.,
                fill,
                p.accent.gamma_multiply(0.38),
                p.accent,
                tip,
            )
            .clicked()
            {
                if plan.has(11) {
                    actions.push(download(&view.chat.id, m));
                    requested = true;
                }
                if plan.has(13)
                    && let Some(path) = &file.path
                {
                    actions.push(Action::PlayVoice {
                        message: m.id.clone(),
                        path: path.clone(),
                    });
                }
            }
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 2.;
                let (r, hit) = ui.allocate_exact_size(vec2(width - 46., 30.), Sense::click());
                let f = if plan.has(21) && status.total > Duration::ZERO {
                    status.position.as_secs_f32() / status.total.as_secs_f32()
                } else {
                    0.
                };
                let knob = wave(ui, &p, r, &bars, Some(f));
                if plan.has(20) {
                    ui.painter()
                        .circle_filled(pos2(knob, r.center().y), 5., p.accent);
                }
                if plan.has(24)
                    && let Some(path) = &file.path
                {
                    let hit = hit.on_hover_cursor(egui::CursorIcon::PointingHand);
                    if hit.clicked()
                        && let Some(pos) = hit.interact_pointer_pos()
                    {
                        actions.push(Action::SeekVoice {
                            message: m.id.clone(),
                            path: path.clone(),
                            fraction: ((pos.x - r.left()) / r.width()).clamp(0., 1.),
                        });
                    }
                }
                let seconds = if plan.has(20) {
                    Some(status.position.as_secs() as u32)
                } else {
                    metadata.0.or_else(|| {
                        (status.total > Duration::ZERO).then_some(status.total.as_secs() as u32)
                    })
                };
                let text = seconds
                    .map(crate::util::duration)
                    .unwrap_or_else(|| crate::util::bytes(file.size));
                theme::text(
                    ui,
                    detail(&plan, file, text),
                    theme::regular(11.5),
                    p.secondary,
                );
            });
        },
    );
    if !requested && plan.has(16) {
        actions.push(download(&view.chat.id, m));
    }
}
// One painter for remote photos, stickers, attached videos and GIFs. The
// native video player keeps ownership of decoded frames and visibility.
pub(super) fn poster(
    ui: &mut egui::Ui,
    view: &View<'_>,
    m: &Message,
    file: &Media,
    width: f32,
    actions: &mut Vec<Action>,
) -> f32 {
    let (kind, seconds) = match &m.content {
        Content::Sticker { .. } => (STICKER, None),
        Content::Video { gif, seconds, .. } => (if *gif { GIF } else { VIDEO }, *seconds),
        _ => (PHOTO, None),
    };
    let video = matches!(kind, VIDEO | GIF);
    let size = view
        .layout
        .frame(file, video.then_some((16, 9)), width.min(PICTURE_WIDTH));
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    let visible = ui.is_rect_visible(rect);
    let active = if kind == VIDEO {
        view.video.for_message(&m.chat, &m.id)
    } else {
        None
    };
    let frame = file
        .path
        .as_ref()
        .filter(|_| kind == GIF && visible)
        .map(|p| animation::frame(ui.ctx(), p));
    let flags = playback(active)
        | if matches!(frame, Some(animation::Frame::Pending)) {
            32
        } else {
            0
        };
    let plan = media(kind, view, file, flags);
    let ready = matches!(frame, Some(animation::Frame::Ready(_)));
    if visible {
        let painter = ui.painter();
        if let Some(animation::Frame::Ready(texture)) = frame {
            paint_animation(ui, texture.id(), rect);
        } else if kind == VIDEO {
            view.video_visible
                .set(view.video_visible.get() || active.is_some());
            painter.rect_filled(rect, 6., Color32::BLACK);
            if let Some(active) = active.filter(|p| p.texture.is_some()) {
                active.paint(painter, rect);
            } else {
                paint_video_poster(ui, m, rect, 6.);
            }
        } else if let Some(bytes) = m.thumbnail.as_deref().filter(|_| kind != STICKER) {
            egui::Image::new(thumbnail_uri(ui.ctx(), &m.chat, &m.id, bytes))
                .fit_to_exact_size(size)
                .corner_radius(6.)
                .paint_at(ui, rect);
            painter.rect_filled(
                rect,
                6.,
                Color32::from_black_alpha(if kind == GIF { 40 } else { 60 }),
            );
        } else {
            painter.rect_filled(rect, 6., view.palette.surface);
        }
        if !ready {
            let (role, label) = plan.items().next().unwrap();
            let side = if video { 48. } else { 44. };
            if role != 9 {
                let alpha = match kind {
                    VIDEO => 150,
                    GIF => 140,
                    _ => 120,
                };
                let disc = Rect::from_center_size(rect.center(), Vec2::splat(side));
                painter.circle_filled(disc.center(), side / 2., Color32::from_black_alpha(alpha));
                if role == 1 {
                    theme::paint_spinner(ui, disc, side / 2., Color32::WHITE);
                } else {
                    theme::paint_icon(
                        ui,
                        glyph(role),
                        disc,
                        22.,
                        if role == 4 {
                            view.palette.danger
                        } else {
                            Color32::WHITE
                        },
                    );
                }
            }
            if kind == GIF {
                let mut chip = vec![label.to_owned()];
                chip.extend(seconds.map(crate::util::duration));
                if plan.has(19) {
                    chip.push(crate::util::bytes(file.size));
                }
                let line =
                    painter.layout_no_wrap(chip.join(" · "), theme::medium(11.5), Color32::WHITE);
                let pill = Rect::from_min_size(
                    pos2(rect.left() + 8., rect.bottom() - line.size().y - 14.),
                    line.size() + vec2(12., 6.),
                );
                painter.rect_filled(pill, pill.height() / 2., Color32::from_black_alpha(140));
                painter.galley(pill.min + vec2(6., 3.), line, Color32::WHITE);
            } else if plan.has(18) {
                painter.text(
                    rect.center_bottom() - vec2(0., 12.),
                    Align2::CENTER_BOTTOM,
                    plan.label(18),
                    theme::regular(11.),
                    Color32::WHITE,
                );
            } else if !label.is_empty() || plan.has(19) {
                let text = if plan.has(19) {
                    crate::util::bytes(file.size)
                } else {
                    label.to_owned()
                };
                painter.text(
                    rect.center() + vec2(0., 34.),
                    Align2::CENTER_CENTER,
                    text,
                    theme::regular(11.5),
                    Color32::WHITE,
                );
            }
        }
    }
    activate(&plan, view, m, file, visible, response, actions);
    if kind == VIDEO {
        let play = Action::PlayVideo {
            chat: m.chat.clone(),
            message: m.id.clone(),
        };
        crate::ui::video_preview::controls(
            ui,
            &view.palette,
            active,
            m,
            seconds,
            play,
            size.x,
            actions,
        );
        #[cfg(any(test, feature = "demo"))]
        ui.ctx()
            .data_mut(|data| data.insert_temp(bubble_id(&m.chat, &m.id).with("video"), rect));
    }
    size.x
}

pub(super) fn paint_animation(ui: &egui::Ui, id: egui::TextureId, rect: Rect) {
    ui.painter().image(
        id,
        rect,
        Rect::from_min_max(egui::Pos2::ZERO, pos2(1., 1.)),
        Color32::WHITE,
    );
}
// All plans call an independently compiled Cargo reference in a detached
// run. No test calls a player, starts a transfer or activates a command.
#[cfg(any(test, feature = "demo"))]
fn exercise() {
    for family in PHOTO..=PLAYER {
        for flags in 0..4096 {
            let plan = Card::new(family, flags);
            if plan.has(10) || plan.has(16) {
                assert_eq!(flags & 7, 0);
                assert!(family == STICKER || flags & 8 != 0);
            }
            if flags & 2 != 0 {
                assert!(!plan.has(11));
            }
        }
    }
    for i in 0..8192u32 {
        let flags = i.wrapping_mul(0x9E3779B9) & 0x1f_fff0;
        let controls = Card::new(LINK, flags);
        assert!(!(controls.has(33) && controls.has(34)));
        assert!(!controls.has(33) || flags & 65536 != 0);
    }
    for flags in 0..2048 {
        Plan::<96>::new(38, flags);
    }
    for flags in 0..8 {
        Card::new(40, flags);
    }
    for flags in 0..2 {
        Card::new(39, flags);
    }
    for flags in 0..256 {
        Card::new(41, flags);
        Card::new(42, flags);
    }
    for flags in 0..4 {
        Card::new(43, flags);
    }
    for w in [0., 1., 12., 167.75, 240., 320., 410.5, 660.] {
        for f in [0., 0.5, 1.] {
            for op in 0..=7 {
                let mut out = [0.; 512];
                let n = meter(op, 41.25, w, f, &[0., 1., 14., 50., 96., 100.], &mut out);
                assert!(out[..n].iter().all(|v| v.is_finite()));
                if op == 5 {
                    assert_eq!(out[2], 0.);
                }
            }
            for op in [0, 1, 2, 3, 6, 7] {
                crate::image_preview::viewer(op, &[w, 432., f * 1910., 787.]);
            }
            crate::image_preview::viewer(
                4,
                &[
                    w,
                    10.,
                    110.,
                    75.,
                    12.,
                    540.,
                    w * 3.,
                    111.,
                    7.,
                    2.,
                    40.,
                    6.,
                    55.,
                    9.,
                ],
            );
            for wheel in [0., 1.] {
                crate::image_preview::viewer(5, &[1.1, w, 0.005, 50., f, wheel, 1.25]);
            }
            crate::image_preview::viewer(8, &[1., 0., 0., 1., 2., 0., f, w]);
        }
    }
}
#[cfg(feature = "demo")]
pub(crate) fn verify() {
    assert!(crate::desktop_text::current().is_some());
    exercise();
}
#[test]
fn media_choices_and_meter_bounds() {
    exercise();
}
