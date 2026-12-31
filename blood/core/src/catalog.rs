//! Synchronous reads of the already-loaded model on its owner thread.
//! Blood selects and sorts rows. No protocol data or history loading here.
use super::*;

/// # Safety
/// When nonempty, the output is a unique host allocation of 'len' u64 words.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn wa_index(words: *mut u64, len: usize, navigate: u32) -> usize {
    let mut needed = 0;
    borrowed(|s| {
        let live = (s.sidebar || navigate & 3 != 0) && s.app.is_linked();
        needed = 4 + if live { s.app.chats.len() } else { 0 };
        if words.is_null() || len < needed {
            return;
        }
        // SAFETY: the caller owns this aligned buffer throughout the call.
        let out = unsafe { std::slice::from_raw_parts_mut(words, needed) };
        s.contacts.clear();
        if !live {
            out[..4].copy_from_slice(&[0, 0, 0, u64::MAX]);
            return;
        }
        let selected = s.app.directory(navigate >> 2);
        s.contacts
            .extend(selected.people.into_iter().map(|c| c.id.clone()));
        out[..4].copy_from_slice(&[
            selected.chats.len() as u64,
            s.contacts.len() as u64,
            selected.archived as u64,
            selected.active.map_or(u64::MAX, |i| i as u64),
        ]);
        for (slot, index) in out[4..].iter_mut().zip(selected.chats) {
            *slot = index as u64;
        }
    });
    needed
}

/// # Safety
/// For nonzero 'len', 'dst' must identify that many writable, unaliased bytes.
/// Return the exact destination identifier only after navigation selects it.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn wa_lookup(field: u64, i: usize, dst: *mut u8, len: usize) -> usize {
    let mut needed = 0;
    if field != 8 {
        return 0;
    }
    borrowed(|s| {
        let Some(chat) = s.app.chats.get(i) else {
            return;
        };
        needed = chat.id.len();
        if !dst.is_null() && needed <= len {
            // SAFETY: the caller supplied a separate, writable byte buffer.
            unsafe { std::ptr::copy_nonoverlapping(chat.id.as_ptr(), dst, needed) }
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
    // SAFETY: Blood holds the view for this synchronous call only.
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
            let expected = s.app.expected_directory(data[4] as u32);
            let indices: Vec<u64> = expected.chats.into_iter().map(|i| i as u64).collect();
            let start = data[1] as usize;
            assert!(start == 0 || (start < indices.len() && start.is_multiple_of(100)));
            assert_eq!(chats, &indices[start..(start + 100).min(indices.len())]);
            assert_eq!(data[2], indices.len().saturating_sub(start + 100) as u64);
            assert_eq!(data[3], expected.archived as u64);
            assert!(
                expected
                    .people
                    .into_iter()
                    .map(|c| &c.id)
                    .eq(contacts.iter().map(|&i| &s.contacts[i as usize]))
            );
        }
        s.update_inbox(chats, contacts);
    });
}
