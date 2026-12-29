//! Main-thread, headless bridge. No App, Worker or writable Archive.
use super::*;
use whatsapp::agent::desktop::{Event, Read, Reader};

thread_local! {static READER:RefCell<Option<Reader>>=const{RefCell::new(None)};}

pub fn prepare(command: whatsapp::agent::CliCommand) -> u32 {
    READER.with(|slot| *slot.borrow_mut() = Some(Reader::open(command)));
    254
}

#[unsafe(no_mangle)]
pub extern "C" fn wa_receive() -> u64 {
    READER.with(|slot| {
        let mut slot = slot.borrow_mut();
        let Some(reader) = slot.as_mut() else {
            return 1;
        };
        match reader.receive() {
            Event::Exit(failed) => {
                *slot = None;
                u64::from(failed)
            }
            Event::Query => 2,
            Event::Discovery => 3,
        }
    })
}

/// # Safety
/// Output, if nonempty, must be a writable unique slice of len bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn wa_request(arguments: u64, dst: *mut u8, len: usize) -> usize {
    READER.with(|slot| {
        let slot = slot.borrow();
        let Some(reader) = slot.as_ref() else {
            return 0;
        };
        let data = reader.input(arguments != 0);
        if !dst.is_null() && !data.is_empty() && len >= data.len() {
            // SAFETY: the host owns its output buffer through this call.
            unsafe { std::ptr::copy_nonoverlapping(data.as_ptr(), dst, data.len()) }
        }
        data.len()
    })
}

/// # Safety
/// Each nonempty argument must be readable through this synchronous call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn wa_answer(
    id: u64,
    pattern: *const u8,
    n: usize,
    phrase: *const u8,
    m: usize,
) {
    READER.with(|slot| {
        let mut slot = slot.borrow_mut();
        let Some(reader) = slot.as_mut() else { return };
        if id == 8 {
            reader.discover();
            return;
        }
        let data = |p: *const u8, size: usize| {
            if size == 0 {
                return Some("");
            }
            if p.is_null() || size > 1026 {
                return None;
            }
            // SAFETY: both immutable slices are owned by the caller and never retained.
            std::str::from_utf8(unsafe { std::slice::from_raw_parts(p, size) }).ok()
        };
        let op = match id {
            1 => Read::Unknown,
            2 => Read::Status,
            3 => Read::Chats,
            4 => Read::Messages,
            5 => Read::Search,
            6 => Read::Message,
            7 => Read::Attachment,
            _ => Read::Invalid,
        };
        if let (Some(literal), Some(trigram)) = (data(pattern, n), data(phrase, m)) {
            reader.respond(op, literal, trigram);
        } else {
            reader.respond(Read::Invalid, "", "");
        }
    })
}
