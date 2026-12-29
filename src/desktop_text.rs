//! One text and conversation layout engine for all windows created by the desktop library.
//! Installed before renderer selection, including OpenGL recovery. The
//! functions operate synchronously on borrowed buffers, retain no pointers
//! and require no account, clipboard or application state.
use std::sync::OnceLock;

pub type Markup = extern "C" fn(*const u32, usize, *const u32, usize, *mut u32, usize) -> u64;
pub type CopyText =
    extern "C" fn(*const u8, usize, *const u64, usize, *const u8, usize, *mut u8, usize) -> u64;
pub type Selection = extern "C" fn(u32, *const f32, usize, *mut f32, usize) -> u32;

pub type Suggestions = extern "C" fn(
    u32,
    *const u8,
    usize,
    *const u64,
    usize,
    *const u8,
    usize,
    *const u64,
    usize,
    *mut u64,
    usize,
) -> u64;
pub type Draft = extern "C" fn(
    *const u8,
    usize,
    *const u8,
    usize,
    *const u64,
    usize,
    *mut u8,
    usize,
    *mut u64,
    usize,
) -> u64;

#[repr(C)]
pub struct Engine {
    pub markup: Markup,
    pub copy: CopyText,
    pub selection: Selection,
    pub suggestions: Suggestions,
    pub draft: Draft,
    pub page: extern "C" fn(u32, u32, u64, *mut u64, usize) -> u32,
    pub merge: extern "C" fn(u32, u64, *const u64, usize, *mut u64, usize) -> u64,
    pub layout: crate::ui::conversation::host::ConversationLayout,
    pub playback: crate::animation::Playback,
    pub history_query: extern "C" fn(u32, u32, u64, u64, *mut u8, usize) -> u64,
    pub history_terms:
        extern "C" fn(*const u8, usize, *const u8, usize, *mut u8, usize, *mut u64, usize) -> u64,
}
static TEXT: OnceLock<Engine> = OnceLock::new();

/// The matching, version-checked launcher owns the code for the entire process.
pub fn install(engine: Engine) -> bool {
    TEXT.set(engine).is_ok()
}
pub fn current() -> Option<&'static Engine> {
    TEXT.get()
}

/// Translate a pointer event or a request for shared-column geometry.
/// Retain both the capture and suppress-event decisions from the engine.
pub(crate) fn selection(view: egui::Rect, kind: u32, point: &mut egui::Pos2) -> u32 {
    if let Some(engine) = current() {
        let bounds = [view.left(), view.top(), view.right(), view.bottom()];
        let mut pos = [point.x, point.y];
        let bits = (engine.selection)(
            kind,
            bounds.as_ptr(),
            bounds.len(),
            pos.as_mut_ptr(),
            pos.len(),
        );
        #[cfg(feature = "demo")]
        {
            let mut expected = *point;
            let flags = standalone_selection(view, kind, &mut expected);
            assert!(
                flags == bits && pos == [expected.x, expected.y],
                "Dune selection differed from standalone"
            );
        }
        *point = egui::pos2(pos[0], pos[1]);
        return bits;
    }
    #[cfg(any(not(dune_text), feature = "demo", test))]
    return standalone_selection(view, kind, point);
    #[cfg(all(dune_text, not(any(feature = "demo", test))))]
    unreachable!("desktop text engine not installed")
}

#[cfg(any(not(dune_text), feature = "demo", test))]
fn standalone_selection(view: egui::Rect, kind: u32, point: &mut egui::Pos2) -> u32 {
    if kind == 8 {
        *point = egui::pos2(point.x - view.left(), view.width());
        return 0;
    }
    let holding = kind & 4 != 0;
    match kind & 3 {
        1 => u32::from(view.contains(*point) && point.x < view.right() - 16.),
        3 => {
            if holding {
                3
            } else {
                0
            }
        }
        event => {
            if holding && !view.contains(*point) && view.width() >= 20. && view.height() >= 4. {
                *point = egui::pos2(
                    point.x.clamp(view.left() + 2., view.right() - 18.),
                    point.y.clamp(view.top() + 2., view.bottom() - 2.),
                );
            }
            u32::from(holding && event == 0)
        }
    }
}

#[cfg(feature = "demo")]
pub fn verify() {
    for view in [
        egui::Rect::from_min_max(egui::pos2(10., 30.), egui::pos2(710., 690.)),
        egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(10., 3.)),
    ] {
        for x in [-50., 0., 10., 30., 680., 694., 704., 710., 990.] {
            for y in [-70., 0., 30., 40., 690., 730.] {
                for kind in 0..=8 {
                    let mut pos = egui::pos2(x, y);
                    selection(view, kind, &mut pos);
                }
            }
        }
    }
}
