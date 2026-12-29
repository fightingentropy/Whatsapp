//! Synchronous reads of the already-loaded model on its owner thread.
//! Dune selects and sorts rows. No protocol data or history loading here.
use super::*;
use std::collections::HashSet;
use whatsapp::model::phone_of;

/// # Safety
/// When nonempty, the output is a unique host allocation of 'len' u64 words.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn wa_index(words: *mut u64, len: usize, navigate: u32) -> usize {
    let mut needed = 0;
    borrowed(|s| {
        let app = &s.app;
        let live = (s.sidebar || navigate != 0) && app.is_linked();
        let n = if live { app.chats.len() } else { 0 };
        let m = if live && !app.search.trim().is_empty() {
            app.contacts.len()
        } else {
            0
        };
        needed = 3 + 2 * n + m;
        if words.is_null() || len < needed {
            return;
        }
        // SAFETY: the caller owns the aligned buffer through this call.
        let out = unsafe { std::slice::from_raw_parts_mut(words, needed) };
        out[..3].copy_from_slice(&[n as u64, m as u64, app.show_archived as u64]);
        for (i, c) in app.chats.iter().take(n).enumerate() {
            out[3 + i * 2] = u64::from(c.archived)
                | (u64::from(c.unread > 0) << 1)
                | (u64::from(c.is_group()) << 2)
                | (u64::from(c.pinned) << 3)
                | (u64::from(app.me.as_ref() == Some(&c.id)) << 4)
                | (u64::from(app.open_chat.as_ref() == Some(&c.id)) << 5);
            // Preserve the signed Unix timestamp ordering in an unsigned key.
            out[4 + i * 2] = (c.last_activity as u64) ^ (1 << 63);
        }
        s.contacts.clear();
        if m != 0 {
            let ids: HashSet<&str> = app.chats.iter().map(|c| c.id.as_str()).collect();
            for (i, c) in app.contacts.values().enumerate() {
                s.contacts.push(c.id.clone());
                out[3 + 2 * n + i] = u64::from(phone_of(&c.id).is_some())
                    | (u64::from(app.me.as_ref() == Some(&c.id)) << 1)
                    | (u64::from(ids.contains(c.id.as_str())) << 2);
            }
        }
    });
    needed
}

/// # Safety
/// For nonzero 'len', 'dst' must identify that many writable, unaliased bytes.
/// When short, only the required capacity is returned. Unicode casing matches
/// the shared model, including multi-scalar lowercasing and final sigma.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn wa_lookup(field: u64, i: usize, dst: *mut u8, len: usize) -> usize {
    let mut needed = 0;
    borrowed(|s| {
        let app = &s.app;
        let chat = || app.chats.get(i);
        let contact = || s.contacts.get(i).and_then(|id| app.contacts.get(id));
        let raw = match field {
            0 => Some(app.search.trim()),
            1 => app.me_name.as_deref(),
            2 => chat().map(|c| c.name.as_str()),
            3 => chat().and_then(|c| c.phone()),
            4 => chat()
                .and_then(|c| c.last.as_ref())
                .map(|last| last.summary.as_str()),
            5 => contact().and_then(|c| c.display_name()),
            6 => contact().and_then(|c| phone_of(&c.id)),
            7 => contact().map(|c| c.id.as_str()),
            8 => chat().map(|c| c.id.as_str()),
            _ => None,
        };
        let Some(raw) = raw else { return };
        // Navigation needs an exact identifier, never a normalized search key.
        let folded = if field == 8 {
            raw.to_owned()
        } else {
            raw.to_lowercase()
        };
        needed = folded.len();
        if !dst.is_null() && needed != 0 && needed <= len {
            // SAFETY: source is owned by this stack frame, no overlap with the host.
            unsafe { std::ptr::copy_nonoverlapping(folded.as_ptr(), dst, needed) }
        }
    });
    needed
}

/// # Safety
/// The input must be a borrowed, aligned slice valid until this call returns.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn wa_project(words: *const u64, len: usize) {
    if words.is_null() || !(5..=120).contains(&len) {
        return;
    }
    // SAFETY: Dune holds the view for this synchronous call only.
    let data = unsafe { std::slice::from_raw_parts(words, len) };
    let n = data[0] as usize;
    if n > 100 || n + 5 > len || len - n - 5 > 15 {
        return;
    }
    let (chats, contacts) = data[5..].split_at(n);
    borrowed(|s| {
        if chats.iter().any(|&i| i as usize >= s.app.chats.len())
            || contacts.iter().any(|&i| i as usize >= s.contacts.len())
        {
            return;
        }
        #[cfg(feature = "fixture")]
        if s.sidebar && s.app.is_linked() {
            // The fixture build independently compares the production window
            // against the original model on every demo projection.
            let indices: Vec<u64> = s
                .app
                .visible_chat_indices()
                .into_iter()
                .filter(|&i| match data[4] {
                    1 => s.app.chats[i].unread > 0,
                    2 => s.app.chats[i].is_group(),
                    _ => true,
                })
                .map(|i| i as u64)
                .collect();
            let start = data[1] as usize;
            assert!(start == 0 || (start < indices.len() && start.is_multiple_of(100)));
            assert_eq!(chats, &indices[start..(start + 100).min(indices.len())]);
            assert_eq!(data[2], indices.len().saturating_sub(start + 100) as u64);
            assert_eq!(data[3], s.app.archived_count() as u64);
            assert!(
                s.app
                    .matching_contacts()
                    .into_iter()
                    .map(|c| &c.id)
                    .eq(contacts.iter().map(|&i| &s.contacts[i as usize]))
            );
        }
        s.update_inbox(chats, contacts);
    });
}
