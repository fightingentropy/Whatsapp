//! Standalone Cargo renderer and detached differential oracle. Excluded
//! from the packaged core, including the OpenGL recovery path.
use super::Window;

impl Window {
    pub(super) fn reference_step(
        &mut self,
        op: u32,
        flags: u32,
        index: usize,
        bytes: usize,
    ) -> u32 {
        let y = &mut self.y;
        let set = |bit: u32| flags & (1u32 << bit) != 0;
        match op {
            0 => {
                let preserve = !set(0) && !set(1) && !set(2) && !set(3);
                self.words = [
                    u64::from(preserve) | (u64::from(set(4)) << 1) | (u64::from(set(5)) << 3),
                    u64::MAX,
                ];
                y[3] = 0.;
                y[4] = 0.;
            }
            1 => {
                let selecting = self.words[0] & 2 != 0;
                let full = self.words[0] & 8 != 0;
                let cached = (set(0) && set(1)).then_some(y[6]);
                if cached.is_none() || set(8) {
                    self.words[0] |= 4;
                }
                if self.words[0] & 1 != 0 && self.words[0] & 4 != 0 && set(5) {
                    y[3] = y[2] - y[5];
                }
                let margin = if set(7) {
                    (y[1] - y[0]).max(200.)
                } else {
                    100.
                };
                let offscreen = !full
                    && !set(6)
                    && cached.is_some_and(|height| {
                        y[5] + height < y[0] - margin || y[5] > y[1] + margin
                    });
                let skip = offscreen && (!selecting || set(3));
                if skip {
                    return (u32::from(set(2)) << 2) | (u32::from(selecting) << 3);
                }
                let capture = bytes < 16 * 1024 * 1024 && !set(3) && !set(4);
                return 1 | (u32::from(capture) << 1);
            }
            2 => {
                if self.words[1] == u64::MAX && y[6] > y[0] && y[5] < y[1] {
                    self.words[1] = index as u64;
                    y[4] = y[5];
                }
            }
            3 => return u32::from(y[3].abs() > 0.5),
            4 => {
                let (complete, loading, fetching, exhausted) = (set(0), set(1), set(2), set(3));
                let (bottom, scrolled, edge, anchored) = (set(4), set(5), set(6), set(7));
                let mut actions = 0;
                if bottom && !scrolled && !edge {
                    let limit = (y[3] - y[2]).max(0.);
                    if y[0] != limit || y[1] != limit {
                        y[1] = limit;
                        actions |= 1;
                    }
                }
                let at_bottom = y[1] + y[2] >= y[3] - 24.;
                let more = (y[1] < 80. || y[3] <= y[2] + 1.)
                    && ((!complete && !loading) || (complete && !fetching && !exhausted));
                if at_bottom {
                    actions |= 2;
                }
                if more {
                    actions |= 4;
                }
                if scrolled || edge {
                    actions |= 8;
                }
                let mut pending = set(8);
                if fetching && scrolled && set(9) && set(10) {
                    pending = false;
                }
                if anchored
                    || (pending && !loading && !fetching && !set(11) && (complete || set(12)))
                {
                    pending = false;
                }
                if anchored || (set(8) && !pending) {
                    actions |= 16;
                }
                return actions;
            }
            _ => unreachable!(),
        }
        0
    }
}

pub(super) fn measure(
    op: u32,
    flags: u32,
    used: usize,
    old: u64,
    new: u64,
    height: f32,
    next: f32,
) -> u64 {
    match op {
        0 => {
            let old_context = (flags & 256 != 0).then_some((old, flags & 15));
            let new_context = (new, (flags >> 4) & 15);
            u64::from(old_context != Some(new_context))
        }
        1 => u64::from(flags & 1 != 0 && (height - next).abs() < 0.5),
        2 => {
            let mut bytes = used as u64 - old;
            let accepted = bytes + new <= 16 * 1024 * 1024;
            if accepted {
                bytes += new;
            }
            2 * bytes + u64::from(accepted)
        }
        3 => old
            .checked_add(1)
            .filter(|i| *i < used as u64)
            .unwrap_or(u64::MAX),
        _ => unreachable!(),
    }
}

pub(super) fn project(op: u32, words: &[u64], ids: &[u8]) -> Vec<u64> {
    if op == 0 {
        return words
            .iter()
            .enumerate()
            .filter_map(|(i, &flags)| {
                let protected = flags & 1 != 0 || flags & 2 != 0;
                let busy = flags & 4 != 0 || flags & 8 != 0 || flags & 16 != 0;
                let empty = flags & 32 == 0 && flags & 64 == 0;
                (!protected && !busy && !empty).then_some(i as u64)
            })
            .collect();
    }
    let mut total = 0;
    let mut chats = Vec::new();
    for (i, record) in words.as_chunks::<5>().0.iter().enumerate() {
        if record[0] == u64::MAX {
            continue;
        }
        total += record[0];
        let name = &ids[record[3] as usize..record[4] as usize];
        chats.push(((record[1], record[2], name), i as u64, record[0]));
    }
    chats.sort_by_key(|row| row.0);
    let mut count = chats.len();
    let mut evicted = Vec::new();
    for (_, i, bytes) in chats {
        if count <= 8 && total <= 32 * 1024 * 1024 {
            break;
        }
        evicted.push(i);
        count -= 1;
        total = total.saturating_sub(bytes);
    }
    evicted
}
