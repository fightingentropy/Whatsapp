//! Legacy behavior for standalone Cargo builds. Also used as a differential
//! oracle in isolated fixtures. Not compiled into the packaged desktop core.
use super::*;
use std::collections::HashSet;

pub(super) fn step(op: Op, f: u32, elapsed: u64, p: &mut State) -> u32 {
    let open = f & 1 != 0;
    let older = f & 2 != 0;
    let requested = f & 4 != 0;
    let complete = f & 8 != 0;
    match op {
        Op::Visit if p[2] == 0 => {
            p[2] = 1;
            p[3] = 1;
            return FIRST;
        }
        Op::Older if p[1] == 0 => {
            if p[0] != 0 {
                return TRY_PHONE;
            }
            if f == 0 {
                if p[2] != 0 && p[3] == 0 {
                    p[3] = 1;
                    return FIRST;
                }
            } else {
                p[1] = 1;
                return PREVIOUS;
            }
        }
        Op::Phone if p[4] == 0 && p[5] == 0 => {
            if f & 1 != 0 {
                p[5] = 1;
            } else if f & 2 != 0 && elapsed >= (6 * 2_u64.pow(p[9] as u32)).min(600) {
                p[4] = 1;
                return FETCH;
            }
        }
        Op::Jump if f == 3 && p[1] == 0 => {
            p[1] = 1;
            return JUMP;
        }
        Op::Admit => {
            let mut plan = if !requested && f & 32 != 0 {
                REFRESH
            } else {
                0
            };
            if f & 64 != 0 && (p[2] != 0 || open) {
                plan |= ACCEPT;
                if older && f & 128 != 0 {
                    p[6] = 1;
                }
                if requested && !older && std::mem::take(&mut p[7]) != 0 {
                    plan |= REPLACE;
                }
            }
            return plan;
        }
        Op::Settle => {
            let replaced = f & 256 != 0;
            let was_empty = f & 512 != 0;
            let grew = f & 1024 != 0;
            let reached = f & 2048 == 0;
            let missing = f & 4096 != 0;
            let empty = f & 8192 == 0;
            if requested && !older {
                p[3] = 0;
                p[0] = complete.into();
            } else if older {
                p[1] = 0;
                p[0] = complete.into();
            } else if was_empty {
                p[0] = complete.into();
            }
            let mut plan = 0;
            if (replaced || (older && requested)) && p[8] != 0 {
                if reached || !(replaced || grew) {
                    p[8] = 0;
                } else {
                    p[1] = 1;
                    plan |= GAP;
                }
            }
            if open {
                if !older && (f & 16 != 0 || was_empty) {
                    plan |= FOLLOW;
                }
                if !older && complete && empty {
                    plan |= TRY_PHONE;
                }
                if (!older || (requested && grew))
                    && missing
                    && !(older && p[0] != 0)
                    && p[1] == 0
                    && !empty
                {
                    p[1] = 1;
                    plan |= JUMP;
                }
            }
            return plan;
        }
        Op::Failed => {
            if f != 0 {
                p[3] = 0;
                p[2] = 0;
            } else {
                p[1] = 0;
                p[8] = 0;
            }
        }
        Op::Answered => {
            p[4] = 0;
            p[5] = (f == 0).into();
            p[9] = if p[6] != 0 { 0 } else { (p[9] + 1).min(7) };
            p[6] = 0;
            p[0] = 0;
        }
        Op::Replace => {
            p[0] = 0;
            p[2] = 0;
            p[3] = 0;
            p[5] = 0;
            p[7] = 1;
            p[8] = 0;
        }
        Op::Evict => {
            p[2] = 0;
            p[0] = 0;
        }
        Op::Reopen if f == 0 && p[0] != 0 => return TRY_PHONE,
        Op::Sync if f == 1 => p[5] = 0,
        _ => {}
    }
    0
}

pub(super) fn projection(mode: u32, old: usize, rows: &[u64]) -> Vec<u64> {
    let records = rows.as_chunks::<3>().0;
    let page = records.get(old);
    let replace = mode & 2 != 0;
    let mut current: Vec<_> = (0..old).collect();
    let mut gap = records.iter().position(|row| row[2] & 4 != 0);
    if replace {
        current.retain(|&i| {
            let [_, time, flags] = records[i];
            page.is_some_and(|first| time >= first[1]) || flags & 3 != 0
        });
        gap = current
            .first()
            .copied()
            .filter(|&i| page.is_some_and(|first| records[i][1] < first[1]));
    }
    let kept = current.len();
    if mode & 1 != 0 {
        let known: HashSet<_> = current.iter().map(|&i| records[i][0]).collect();
        let mut earlier: Vec<_> = (old..records.len())
            .filter(|&i| !known.contains(&records[i][0]))
            .collect();
        earlier.append(&mut current);
        current = earlier;
    } else {
        for i in old..records.len() {
            match current
                .iter_mut()
                .find(|&&mut j| records[j][0] == records[i][0])
            {
                Some(existing) => *existing = i,
                None => current.push(i),
            }
        }
    }
    current.sort_by_key(|&i| records[i][1]);
    let before = gap
        .and_then(|target| {
            current
                .iter()
                .find(|&&i| records[i][0] == records[target][0])
        })
        .zip(page)
        .is_some_and(|(&i, first)| records[i][1] < first[1]);
    let missing = mode & 4 != 0 && !current.iter().any(|&i| records[i][2] & 8 != 0);
    let facts = (u64::from(replace) << 8)
        | (u64::from(old == 0) << 9)
        | (u64::from(current.len() > kept) << 10)
        | (u64::from(before) << 11)
        | (u64::from(missing) << 12)
        | (u64::from(!current.is_empty()) << 13);
    let mut out = vec![
        if replace {
            gap.map_or(u64::MAX, |i| i as u64)
        } else {
            u64::MAX
        },
        facts,
    ];
    out.extend(current.iter().map(|&i| i as u64));
    out
}

pub(super) fn schedule(mode: u32, old: usize, rows: &[u64]) -> Vec<u64> {
    let order = projection(mode, old, rows);
    let mut plan = vec![order[0], order[1], (order.len() - 2) as u64];
    let mut slots: Vec<_> = (0..rows.len() / 3).collect();
    let mut original = slots.clone();
    for (to, &index) in order[2..].iter().enumerate() {
        let from = slots[index as usize];
        if from != to {
            plan.extend([to as u64, from as u64]);
            slots.swap(original[to], original[from]);
            original.swap(to, from);
        }
    }
    plan
}
