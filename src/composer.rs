//! Desktop suggestion catalogs and local draft edits. The UI and event
//! loop share these synchronous operations in Metal and OpenGL.
use crate::desktop_text::Engine;
mod catalog;
#[cfg(feature = "demo")]
pub mod verify;
#[cfg(feature = "demo")]
pub(crate) use catalog::verify_catalog;
pub(crate) use catalog::{GridRow, grid, suggestions};

impl Engine {
    /// Slices are borrowed for one call. The returned length describes
    /// initialized words in the caller's output buffer, never a pointer.
    pub(crate) fn project(
        &self,
        mode: u32,
        data: &[u8],
        words: &[u64],
        query: &str,
        params: &[u64],
        capacity: usize,
    ) -> Vec<u64> {
        let mut out = vec![0; capacity];
        let n = (self.suggestions)(
            mode,
            data.as_ptr(),
            data.len(),
            words.as_ptr(),
            words.len(),
            query.as_ptr(),
            query.len(),
            params.as_ptr(),
            params.len(),
            out.as_mut_ptr(),
            out.len(),
        ) as usize;
        assert!(n <= out.len(), "invalid suggestion stream");
        out.truncate(n);
        out
    }
}

#[derive(Clone, Copy)]
pub(crate) enum Insertion {
    Picker(usize),
    Emoji(usize, usize),
    Mention(usize, usize, bool),
}

impl Insertion {
    fn hosted(self, engine: &Engine, text: &str, value: &str) -> Option<(String, usize)> {
        let request = match self {
            Self::Picker(cursor) => [0, cursor as u64, 0, 0],
            Self::Emoji(start, end) => [1, start as u64, end as u64, 0],
            Self::Mention(start, end, member) => [2, start as u64, end as u64, u64::from(member)],
        };
        let mut bytes = vec![0; text.len() + value.len() + 2];
        let mut cursor = 0;
        let n = (engine.draft)(
            text.as_ptr(),
            text.len(),
            value.as_ptr(),
            value.len(),
            request.as_ptr(),
            request.len(),
            bytes.as_mut_ptr(),
            bytes.len(),
            &mut cursor,
            1,
        );
        if n == u64::MAX {
            return None;
        }
        assert!(n as usize <= bytes.len(), "invalid draft length");
        bytes.truncate(n as usize);
        Some((
            String::from_utf8(bytes).expect("invalid draft encoding"),
            cursor as usize,
        ))
    }
    #[cfg(any(not(blood_text), feature = "demo", test))]
    fn standalone(self, text: &str, value: &str) -> Option<(String, usize)> {
        let mut result = text.to_owned();
        let (start, end, inserted) = match self {
            Self::Picker(cursor) => {
                let at = text
                    .char_indices()
                    .nth(cursor)
                    .map_or(text.len(), |(at, _)| at);
                (at, at, value.to_owned())
            }
            Self::Emoji(start, end) if text.get(start..start.checked_add(1)?) == Some(":") => {
                (start, end, value.to_owned())
            }
            Self::Mention(start, end, true)
                if text.get(start..start.checked_add(1)?) == Some("@") =>
            {
                (start, end, format!("@{value} "))
            }
            _ => return None,
        };
        text.get(start..end)?;
        result.replace_range(start..end, &inserted);
        Some((
            result,
            text[..start].chars().count() + inserted.chars().count(),
        ))
    }
    /// Apply only a completion whose original trigger and range still
    /// exist. The returned caret is a scalar offset suitable for egui.
    pub(crate) fn apply(self, text: &mut String, value: &str) -> Option<usize> {
        let result = if let Some(engine) = crate::desktop_text::current() {
            let output = self.hosted(engine, text, value);
            #[cfg(feature = "demo")]
            assert!(
                output == self.standalone(text, value),
                "draft insertion differed"
            );
            output
        } else {
            #[cfg(any(not(blood_text), feature = "demo", test))]
            {
                self.standalone(text, value)
            }
            #[cfg(all(blood_text, not(any(feature = "demo", test))))]
            unreachable!("desktop text engine not installed")
        };
        let (updated, cursor) = result?;
        *text = updated;
        Some(cursor)
    }
}

pub(crate) fn remember(recent: &mut Vec<String>, emoji: &str) {
    #[cfg(any(not(blood_text), feature = "demo", test))]
    fn standalone(recent: &mut Vec<String>, emoji: &str) {
        recent.retain(|known| known != emoji);
        recent.insert(0, emoji.to_owned());
        recent.truncate(36);
    }
    if let Some(engine) = crate::desktop_text::current() {
        #[cfg(feature = "demo")]
        let expected = {
            let mut copy = recent.clone();
            standalone(&mut copy, emoji);
            copy
        };
        let flags = recent
            .iter()
            .map(|entry| u64::from(entry == emoji))
            .collect::<Vec<_>>();
        let order = engine.project(5, &[], &flags, "", &[], flags.len());
        let mut values = Vec::with_capacity(order.len() + 1);
        values.push(emoji.to_owned());
        for i in order {
            values.push(std::mem::take(&mut recent[i as usize]));
        }
        *recent = values;
        #[cfg(feature = "demo")]
        assert!(*recent == expected, "recent emoji order differed");
    } else {
        #[cfg(any(not(blood_text), feature = "demo", test))]
        standalone(recent, emoji);
        #[cfg(all(blood_text, not(any(feature = "demo", test))))]
        unreachable!("desktop text engine not installed")
    }
}
