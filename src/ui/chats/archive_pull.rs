//! Forward one frame of native pointer and scroll input to the archive gesture.
use egui::{Event, MouseWheelUnit, PointerButton, TouchPhase};
#[cfg(any(not(blood_text), feature = "demo", test))]
mod portable;

#[derive(Clone, Default)]
pub(super) struct ArchivePull {
    pub(super) revealed: bool,
    state: [f32; 14],
    last: Option<f64>,
    #[cfg(any(not(blood_text), feature = "demo", test))]
    reference: portable::ArchivePull,
}

impl ArchivePull {
    pub(super) fn hide(&mut self) {
        for i in [0, 2, 5, 6, 9, 11] {
            self.state[i] = 0.;
        }
        self.revealed = false;
        #[cfg(any(not(blood_text), feature = "demo", test))]
        self.reference.hide();
    }

    pub(super) fn is_moving(&self) -> bool {
        #[cfg(any(not(blood_text), feature = "demo", test))]
        if crate::desktop_text::current().is_none() {
            return self.reference.is_moving();
        }
        self.state[0] != 0.
    }

    pub(super) fn update(
        &mut self,
        ui: &egui::Ui,
        id: egui::Id,
        current: f32,
        height: f32,
    ) -> Option<f32> {
        #[cfg(any(not(blood_text), feature = "demo", test))]
        let expected = self.reference.update(ui, id, current, height);
        let Some(engine) = crate::desktop_text::current() else {
            #[cfg(any(not(blood_text), feature = "demo", test))]
            {
                self.revealed = self.reference.revealed;
                return expected;
            }
            #[cfg(all(blood_text, not(any(feature = "demo", test))))]
            unreachable!("desktop archive engine missing")
        };
        let ctx = ui.ctx();
        let mut area = ui.available_rect_before_wrap();
        let over =
            ui.is_enabled() && ui.rect_contains_pointer(area) && !egui::Popup::is_any_open(ctx);
        let owners = [ctx.dragged_id(), ctx.drag_stopped_id()];
        let bar = ui.spacing().scroll;
        area.max.x -= bar.bar_width + bar.bar_inner_margin + bar.bar_outer_margin;
        let line = ctx.options(|o| o.input_options.line_scroll_speed);
        let page = ui.available_height();
        let offset = ui.input(|input| {
            let mut gap = self.last.map_or(f64::INFINITY, |last| input.time - last);
            let mut run = |op, flags, elapsed, x, y, scale| {
                (engine.layout.pull)(
                    op,
                    flags,
                    elapsed,
                    current,
                    height,
                    x,
                    y,
                    scale,
                    self.state.as_mut_ptr(),
                    14,
                )
            };
            let button = |down| {
                input.events.iter().find_map(|e| match e {
                    Event::PointerButton {
                        pos,
                        button: PointerButton::Primary,
                        pressed,
                        ..
                    } if *pressed == down => Some(*pos),
                    _ => None,
                })
            };
            let pressed = input.pointer.primary_pressed();
            let released = input.pointer.primary_released();
            let start = button(true);
            let end = if released {
                button(false)
            } else {
                input.pointer.interact_pos()
            };
            let flags = [
                over,
                owners.contains(&Some(id.with("area"))),
                pressed,
                released,
                input.pointer.primary_down(),
                owners == [None, None] && start.is_some_and(|p| area.contains(p)),
                start.is_some(),
                end.is_some(),
            ];
            run(
                0,
                bits(flags),
                gap,
                start.map_or(0., |p| p.y),
                end.map_or(0., |p| p.y),
                0.,
            );
            for event in &input.events {
                let Event::MouseWheel {
                    unit,
                    delta,
                    phase,
                    modifiers,
                } = event
                else {
                    continue;
                };
                let scale = match unit {
                    MouseWheelUnit::Point => 1.,
                    MouseWheelUnit::Line => line,
                    MouseWheelUnit::Page => page,
                };
                let flags = [
                    over,
                    modifiers.shift,
                    *phase == TouchPhase::Start,
                    *phase == TouchPhase::Move,
                    *phase == TouchPhase::End,
                    *phase == TouchPhase::Cancel,
                ];
                run(1, bits(flags), gap, delta.x, delta.y, scale);
                self.last = Some(input.time);
                gap = 0.;
            }
            let lost = input.events.contains(&Event::WindowFocused(false));
            let owns = run(
                2,
                bits([lost, false, pressed]),
                gap,
                0.,
                0.,
                input.stable_dt,
            );
            (owns != 0).then_some(self.state[12])
        });
        self.revealed = self.state[5] != 0.;
        if self.state[13] >= 0. {
            ctx.request_repaint_after_secs(self.state[13]);
        }
        #[cfg(feature = "demo")]
        {
            assert_eq!(self.revealed, self.reference.revealed);
            assert_eq!(self.is_moving(), self.reference.is_moving());
            assert_eq!(offset.is_some(), expected.is_some());
            if let Some((a, b)) = offset.zip(expected) {
                assert!((a - b).abs() < 0.001, "archive gesture {a} != {b}");
            }
        }
        offset
    }
}

fn bits<const N: usize>(flags: [bool; N]) -> u32 {
    flags
        .into_iter()
        .rev()
        .fold(0, |n, b| (n << 1) | u32::from(b))
}
