use super::*;
use egui::{
    Event, ImeEvent, Key, Modifiers, MouseWheelUnit, PointerButton, TouchPhase, pos2, vec2,
};
fn text(v: &V) -> &str {
    v.as_str().unwrap_or_default()
}
fn number(v: &V) -> f32 {
    v.as_f64().unwrap_or_default() as f32
}

/// # Safety
/// The input is a borrowed JSON buffer valid for the duration of this call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn wa_input(bytes: *const u8, len: usize) {
    if bytes.is_null() || len == 0 || len > 32 * 1024 * 1024 {
        return;
    }
    // SAFETY: the main-thread caller retains the input NSData through this call.
    let raw = unsafe { std::slice::from_raw_parts(bytes, len) };
    if let Ok(v) = serde_json::from_slice::<V>(raw) {
        borrowed(|s| s.input(v));
    }
}
impl Session {
    fn input(&mut self, v: V) {
        let k = text(&v["op"]);
        let key = text(&v["key"]);
        let value = text(&v["text"]);
        let n = v["n"].as_i64().unwrap_or_default();
        let flags = v["flags"].as_u64().unwrap_or_default();
        let modifiers = Modifiers {
            ctrl: flags & 1 != 0,
            alt: flags & 2 != 0,
            shift: flags & 4 != 0,
            mac_cmd: flags & 8 != 0,
            command: flags & 8 != 0,
        };
        let zoom = self.ctx.zoom_factor();
        let pos = pos2(number(&v["x"]) / zoom, number(&v["y"]) / zoom);
        let event = match k {
            "point" => Event::PointerMoved(pos),
            "press" | "release" => Event::PointerButton {
                pos,
                button: match n {
                    1 => PointerButton::Secondary,
                    2 => PointerButton::Middle,
                    _ => PointerButton::Primary,
                },
                pressed: k == "press",
                modifiers,
            },
            "exit" => Event::PointerGone,
            "scroll" => Event::MouseWheel {
                unit: MouseWheelUnit::Point,
                delta: vec2(number(&v["dx"]), number(&v["dy"])) / zoom,
                phase: match n {
                    1 => TouchPhase::Start,
                    2 => TouchPhase::End,
                    3 => TouchPhase::Cancel,
                    _ => TouchPhase::Move,
                },
                modifiers,
            },
            "magnify" => Event::Zoom((1. + number(&v["delta"])).max(0.1)),
            "modifiers" => Event::ModifiersChanged(modifiers),
            "key" | "up" => {
                let Some(key) = Key::from_name(key) else {
                    return;
                };
                Event::Key {
                    key,
                    physical_key: None,
                    pressed: k == "key",
                    repeat: n != 0,
                    modifiers,
                }
            }
            "paste" if !cfg!(feature = "fixture") => Event::Paste(value.to_owned()),
            "copy" => Event::Copy,
            "cut" => Event::Cut,
            "typing" => Event::Text(value.to_owned()),
            "ime" => Event::Ime(ImeEvent::Preedit {
                text: value.to_owned(),
                active_range_chars: None,
            }),
            "commit" => Event::Ime(ImeEvent::Commit(value.to_owned())),
            "drop" if !cfg!(feature = "fixture") => {
                let files: Vec<_> = v["files"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .take(32)
                    .filter_map(V::as_str)
                    .map(std::path::PathBuf::from)
                    .filter(|p| p.is_absolute() && p.is_file())
                    .collect();
                self.app.dropping = false;
                if !files.is_empty()
                    && self.app.open_chat.is_some()
                    && self.app.editing.is_none()
                    && !self.blocked
                {
                    self.app.actions.push(Action::SendFiles(files));
                }
                return;
            }
            _ => {
                self.action(k, key, value, n);
                return;
            }
        };
        if !matches!(event, Event::ModifiersChanged(_)) {
            self.pending.events.push(Event::ModifiersChanged(modifiers));
        }
        self.pending.events.push(event);
    }
}
