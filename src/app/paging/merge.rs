//! Marshal equality tokens and apply a permutation without cloning message
//! payloads. The tokens are local to one synchronous call.
use super::{Conversation, Message, current};
use std::collections::HashMap;

pub(super) fn projection(mode: u32, old: usize, rows: &[u64]) -> Vec<u64> {
    if let Some(engine) = current() {
        let mut out = vec![0; 3 + 2 * (rows.len() / 3)];
        let n = (engine.merge)(
            mode,
            old as u64,
            rows.as_ptr(),
            rows.len(),
            out.as_mut_ptr(),
            out.len(),
        );
        assert!(n <= (rows.len() / 3) as u64, "invalid history projection");
        out.truncate(3 + 2 * n as usize);
        #[cfg(feature = "demo")]
        {
            let mut saved = (0..old as u64).collect();
            arrange(
                &mut saved,
                (old as u64..(rows.len() / 3) as u64).collect(),
                &out,
            );
            let expected = super::standalone::projection(mode, old, rows);
            assert_eq!(out[..2], expected[..2], "history metadata");
            assert_eq!(saved, expected[2..], "history order");
        }
        return out;
    }
    #[cfg(any(not(blood_text), feature = "demo", test))]
    return super::standalone::schedule(mode, old, rows);
    #[cfg(all(blood_text, not(any(feature = "demo", test))))]
    unreachable!("desktop history engine missing")
}

impl Conversation {
    pub(in crate::app) fn merge(&mut self, incoming: Vec<Message>, older: bool) {
        self.merge_rows(incoming, older, false, [None, None], None);
    }

    pub(super) fn merge_rows(
        &mut self,
        incoming: Vec<Message>,
        older: bool,
        replace: bool,
        pins: [Option<&str>; 2],
        jump: Option<&str>,
    ) -> u32 {
        self.cached_bytes = None;
        self.cached_busy = None;
        let old = self.messages.len();
        let count = old + incoming.len();
        let mut tokens = HashMap::with_capacity(count);
        let mut rows = Vec::with_capacity(3 * count);
        for (i, m) in self.messages.iter().chain(&incoming).enumerate() {
            let token = *tokens.entry(m.id.as_str()).or_insert(i as u64);
            let id = Some(m.id.as_str());
            let protected = replace && i < old;
            let flags = u64::from(protected && super::super::cache::message_busy(m))
                | (u64::from(protected && pins.contains(&id)) << 1)
                | (u64::from(self.fill_gap_to.as_deref() == id) << 2)
                | (u64::from(jump == id) << 3);
            rows.extend([token, (m.timestamp as u64) ^ (1 << 63), flags]);
        }
        // Tokens identify the first source slot. Reuse them to invalidate the
        // affected layout and its successor without an old-row scan per edit.
        if replace {
            self.row_heights.clear();
        } else if !older {
            for (message, record) in incoming.iter().zip(rows[3 * old..].as_chunks::<3>().0) {
                self.invalidate_layout(&message.id, record[0] as usize);
            }
        }
        let mode = u32::from(older) | (u32::from(replace) << 1) | (u32::from(jump.is_some()) << 2);
        let order = projection(mode, old, &rows);
        if replace {
            self.fill_gap_to = self
                .messages
                .get(order[0] as usize)
                .map(|row| row.id.clone());
        }
        arrange(&mut self.messages, incoming, &order);
        order[1] as u32
    }
}

// Swaps refer to the concatenation of the two vectors, without allocating
// a third vector or keeping spare capacity from discarded updates.
pub(super) fn arrange<T>(old: &mut Vec<T>, mut incoming: Vec<T>, plan: &[u64]) {
    let split = old.len();
    let used = plan[2] as usize;
    for &[dest, src] in plan[3..].as_chunks::<2>().0 {
        let (dest, src) = (dest as usize, src as usize);
        if src < split {
            old.swap(dest, src);
        } else if dest >= split {
            incoming.swap(dest - split, src - split);
        } else {
            std::mem::swap(&mut old[dest], &mut incoming[src - split]);
        }
    }
    old.truncate(used);
    old.extend(incoming.into_iter().take(used.saturating_sub(split)));
}
