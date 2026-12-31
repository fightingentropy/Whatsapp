//! Single snapshot for the compact inbox, full list and forwarding picker.
//! Only normalized display fields go into the synchronous projection. A
//! result holds model indices and borrowed contacts, valid for this frame.
use super::{App, Contact, HashSet};
use crate::model::{ChatKind, phone_of};

#[cfg(any(not(blood_text), feature = "demo", test))]
mod portable;

pub struct Directory<'a> {
    pub chats: Vec<usize>,
    pub people: Vec<&'a Contact>,
    pub archived: usize,
    pub active: Option<usize>,
}

impl App {
    /// Modes 0–2 are the ordinary inbox, unread and group filters.
    /// Mode 3 uses the forward search buffer and the displayed chat title.
    pub fn directory(&self, mode: u32) -> Directory<'_> {
        let Some(engine) = crate::desktop_text::current() else {
            #[cfg(any(not(blood_text), feature = "demo", test))]
            return self.expected_directory(mode);
            #[cfg(all(blood_text, not(any(feature = "demo", test))))]
            unreachable!("desktop directory engine missing")
        };
        let forwarding = mode == 3;
        let needle = if forwarding {
            &self.forward_search
        } else {
            &self.search
        }
        .trim()
        .to_lowercase();
        let query = !needle.is_empty();
        let mut data = Vec::new();
        let mut people = Vec::new();
        let n = self.chats.len();
        let count = if query && !forwarding {
            self.contacts.len()
        } else {
            0
        };
        let mut rows = Vec::with_capacity(4 + n * if query { 6 } else { 2 } + 5 * count);
        if query
            && !forwarding
            && let Some(me) = &self.me_name
        {
            data.extend_from_slice(me.to_lowercase().as_bytes());
        }
        rows.extend([
            mode as u64,
            n as u64,
            self.show_archived as u64,
            data.len() as u64,
        ]);
        for c in &self.chats {
            let flags = [
                c.archived,
                c.unread > 0,
                c.is_group(),
                c.pinned,
                self.me.as_ref() == Some(&c.id),
                self.open_chat.as_ref() == Some(&c.id),
                c.kind == ChatKind::Broadcast,
                c.read_only,
            ];
            rows.extend([
                flags
                    .into_iter()
                    .rev()
                    .fold(0, |n, b| (n << 1) | u64::from(b)),
                (c.last_activity as u64) ^ (1 << 63),
            ]);
            if query {
                let title = if forwarding {
                    self.chat_title(c).to_lowercase()
                } else {
                    c.name.to_lowercase()
                };
                let a = data.len();
                data.extend_from_slice(title.as_bytes());
                let b = data.len();
                data.extend_from_slice(c.phone().unwrap_or_default().as_bytes());
                let d = data.len();
                if !forwarding && let Some(last) = &c.last {
                    data.extend_from_slice(last.summary.to_lowercase().as_bytes());
                }
                rows.extend([a as u64, b as u64, d as u64, data.len() as u64]);
            }
        }
        if query && !forwarding {
            let ids: HashSet<_> = self.chats.iter().map(|c| &c.id).collect();
            for c in self.contacts.values() {
                let phone = phone_of(&c.id);
                let flags = u64::from(phone.is_some())
                    | (u64::from(self.me.as_ref() == Some(&c.id)) << 1)
                    | (u64::from(ids.contains(&c.id)) << 2);
                let name = c.display_name();
                let a = data.len();
                data.extend_from_slice(name.unwrap_or_default().to_lowercase().as_bytes());
                let b = data.len();
                data.extend_from_slice(phone.unwrap_or_default().as_bytes());
                let d = data.len();
                if name.is_none() {
                    data.extend_from_slice(c.id.to_lowercase().as_bytes());
                }
                rows.extend([flags, a as u64, b as u64, d as u64, data.len() as u64]);
                people.push(c);
            }
        }
        let mut out = vec![0; 3 + n + people.len().min(15)];
        let count = (engine.layout.directory)(
            rows.as_ptr(),
            rows.len(),
            data.as_ptr(),
            data.len(),
            needle.as_ptr(),
            needle.len(),
            out.as_mut_ptr(),
            out.len(),
        ) as usize;
        let (chats, contacts) = out[3..count].split_at(out[0] as usize);
        let selected = Directory {
            chats: chats.iter().map(|&i| i as usize).collect(),
            people: contacts.iter().map(|&i| people[i as usize]).collect(),
            archived: out[1] as usize,
            active: (out[2] != u64::MAX).then_some(out[2] as usize),
        };
        #[cfg(feature = "demo")]
        {
            let expected = self.expected_directory(mode);
            assert_eq!(selected.chats, expected.chats);
            assert_eq!(selected.archived, expected.archived);
            assert_eq!(selected.active, expected.active);
            assert!(selected.people == expected.people, "contact ordering");
        }
        selected
    }
}
