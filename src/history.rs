//! Synchronous conversation projection. Blood receives measurements and
//! indexes. Only the renderer owns glyphs, textures and scroll-area state.
use crate::desktop_text::current;
#[cfg(any(not(blood_text), feature = "demo", test))]
mod standalone;
#[cfg(feature = "demo")]
pub mod verify;

pub type WindowPass = extern "C" fn(u32, u32, u64, u64, *mut u64, usize, *mut f32, usize) -> u32;
pub type Measure = extern "C" fn(u32, u32, u64, u64, u64, f32, f32) -> u64;
pub type Evict = extern "C" fn(u32, *const u64, usize, *const u8, usize, *mut u64, usize) -> u64;

/// Keep all state on the stack during one pass. The next measurement is
/// supplied after egui lays out the current row, never guessed in advance.
#[derive(Default, Clone, Copy)]
pub(crate) struct Window {
    words: [u64; 2],
    y: [f32; 7],
}

#[derive(Debug, Copy, Clone)]
pub(crate) struct Plan(u32);
impl Plan {
    pub fn draw(self) -> bool {
        self.0 & 1 != 0
    }
    pub fn capture(self) -> bool {
        self.0 & 2 != 0
    }
    pub fn forget(self) -> bool {
        self.0 & 4 != 0
    }
    pub fn replay(self) -> bool {
        self.0 & 8 != 0
    }
}

pub(crate) enum Anchor {
    Correct(f32),
    Visible(usize, f32),
    Empty,
}

pub(crate) struct Scroll {
    pub offset: Option<f32>,
    pub at_bottom: bool,
    pub load_older: bool,
    pub release_bottom: bool,
    pub clear_jump: bool,
}

impl Window {
    #[inline]
    fn step(&mut self, op: u32, flags: u32, index: usize, bytes: usize) -> u32 {
        if let Some(engine) = current() {
            #[cfg(feature = "demo")]
            let mut expected = *self;
            let actions = (engine.layout.window)(
                op,
                flags,
                index as u64,
                bytes as u64,
                self.words.as_mut_ptr(),
                self.words.len(),
                self.y.as_mut_ptr(),
                self.y.len(),
            );
            #[cfg(feature = "demo")]
            {
                let result = expected.reference_step(op, flags, index, bytes);
                assert!(
                    result == actions
                        && self.words == expected.words
                        && self.y.map(f32::to_bits) == expected.y.map(f32::to_bits),
                    "window layout differed at operation {op}"
                );
            }
            return actions;
        }
        #[cfg(any(not(blood_text), feature = "demo", test))]
        return self.reference_step(op, flags, index, bytes);
        #[cfg(all(blood_text, not(any(feature = "demo", test))))]
        unreachable!("desktop window engine not installed")
    }

    pub fn new(viewport: egui::Rect, old_anchor_y: f32, flags: u32) -> Self {
        let mut pass = Self::default();
        pass.y[..3].copy_from_slice(&[viewport.top(), viewport.bottom(), old_anchor_y]);
        pass.step(0, flags, 0, 0);
        pass
    }
    #[inline]
    pub fn row(&mut self, top: f32, height: f32, bytes: usize, flags: u32) -> Plan {
        self.y[5] = top;
        self.y[6] = height;
        Plan(self.step(1, flags, 0, bytes))
    }
    #[inline]
    pub fn observe(&mut self, index: usize, bottom: f32) {
        if self.words[1] == u64::MAX {
            self.y[6] = bottom;
            self.step(2, 0, index, 0);
        }
    }
    pub fn anchor(mut self) -> Anchor {
        if self.step(3, 0, 0, 0) != 0 {
            Anchor::Correct(self.y[3])
        } else if self.words[1] != u64::MAX {
            Anchor::Visible(self.words[1] as usize, self.y[4])
        } else {
            Anchor::Empty
        }
    }
    pub fn scroll(flags: u32, previous: f32, offset: f32, height: f32, content: f32) -> Scroll {
        let mut pass = Self::default();
        pass.y[..4].copy_from_slice(&[previous, offset, height, content]);
        let actions = pass.step(4, flags, 0, 0);
        Scroll {
            offset: (actions & 1 != 0).then_some(pass.y[1]),
            at_bottom: actions & 2 != 0,
            load_older: actions & 4 != 0,
            release_bottom: actions & 8 != 0,
            clear_jump: actions & 16 != 0,
        }
    }
}

#[inline]
pub(crate) fn measure(
    op: u32,
    flags: u32,
    used: usize,
    old: u64,
    new: u64,
    height: f32,
    next: f32,
) -> u64 {
    if let Some(engine) = current() {
        let result = (engine.layout.measure)(op, flags, used as u64, old, new, height, next);
        #[cfg(feature = "demo")]
        assert_eq!(
            result,
            standalone::measure(op, flags, used, old, new, height, next),
            "cache decision differed"
        );
        return result;
    }
    #[cfg(any(not(blood_text), feature = "demo", test))]
    return standalone::measure(op, flags, used, old, new, height, next);
    #[cfg(all(blood_text, not(any(feature = "demo", test))))]
    unreachable!("desktop window engine not installed")
}

/// Return chat positions, leaving map mutation and shared-file ownership
/// with the application. No path or message payload crosses this call.
pub(crate) fn project(op: u32, records: &[u64], ids: &[u8]) -> Vec<u64> {
    if let Some(engine) = current() {
        let count = if op == 0 {
            records.len()
        } else {
            records.len() / 5
        };
        let mut slots = vec![0; count];
        let n = (engine.layout.evict)(
            op,
            records.as_ptr(),
            records.len(),
            ids.as_ptr(),
            ids.len(),
            slots.as_mut_ptr(),
            slots.len(),
        ) as usize;
        assert!(n <= count, "invalid history projection");
        slots.truncate(n);
        #[cfg(feature = "demo")]
        assert!(
            slots == standalone::project(op, records, ids),
            "inactive history order differed"
        );
        return slots;
    }
    #[cfg(any(not(blood_text), feature = "demo", test))]
    return standalone::project(op, records, ids);
    #[cfg(all(blood_text, not(any(feature = "demo", test))))]
    unreachable!("desktop window engine not installed")
}
