//! Read-only emoji index, shared by the inline panel and the grid.
//! Store original and lowercased UTF-8 terms once. Unicode normalization
//! and lookup come from the same pinned emoji data as the standalone app.
use crate::desktop_text::Engine;
use emojis::Emoji;
use std::{collections::HashMap, sync::OnceLock};

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum GridRow {
    Header(&'static str),
    Emoji {
        first: usize,
        values: Vec<&'static str>,
    },
}

struct Catalog {
    items: Vec<&'static Emoji>,
    ids: HashMap<&'static str, u64>,
    bytes: Vec<u8>,
    words: Vec<u64>,
}
impl Catalog {
    fn get() -> &'static Self {
        static TABLE: OnceLock<Catalog> = OnceLock::new();
        TABLE.get_or_init(|| {
            let mut items: Vec<_> = emojis::iter().collect();
            let count = items.len();
            let mut words = vec![0; 1 + 3 * count];
            words[0] = count as u64;
            let mut bytes = Vec::new();
            for i in 0..count {
                let emoji = items[i];
                let k = 1 + i * 3;
                let group = emojis::Group::iter()
                    .position(|g| g == emoji.group())
                    .unwrap();
                words[k] = group as u64
                    | (u64::from(emoji.skin_tone().is_some()) << 4)
                    | (u64::from(emoji.as_str() == "😛") << 5);
                words[k + 1] = words.len() as u64;
                for term in std::iter::once(emoji.name()).chain(emoji.shortcodes()) {
                    words.push(bytes.len() as u64);
                    bytes.extend_from_slice(term.as_bytes());
                    words.push(bytes.len() as u64);
                    bytes.extend_from_slice(term.to_lowercase().as_bytes());
                    words.push(bytes.len() as u64);
                }
                words[k + 2] = words.len() as u64;
                // Toned recents may be valid without being in the grid.
                if let Some(tones) = emoji.skin_tones() {
                    items.extend(tones.filter(|tone| tone.as_str() != emoji.as_str()));
                }
            }
            let ids = items
                .iter()
                .enumerate()
                .map(|(i, emoji)| (emoji.as_str(), i as u64))
                .collect();
            Self {
                items,
                ids,
                bytes,
                words,
            }
        })
    }
    fn recents<'a>(&'a self, recent: &'a [String]) -> impl Iterator<Item = u64> + 'a {
        recent
            .iter()
            .filter_map(|s| self.ids.get(emojis::get(s)?.as_str()).copied())
    }
}
pub(crate) fn suggestions(engine: &Engine, recent: &[String], query: &str) -> Vec<&'static Emoji> {
    let table = Catalog::get();
    let params = if query.is_empty() {
        table.recents(recent).collect()
    } else {
        Vec::new()
    };
    engine
        .project(0, &table.bytes, &table.words, query, &params, 6)
        .into_iter()
        .map(|i| table.items[i as usize])
        .collect()
}

pub(crate) fn grid(
    engine: &Engine,
    recent: &[String],
    query: &str,
    columns: usize,
) -> Vec<GridRow> {
    let table = Catalog::get();
    let mut params = vec![columns as u64, u64::from(!recent.is_empty())];
    if query.is_empty() {
        params.extend(table.recents(recent));
    }
    let capacity = 11 + 2 * (table.words[0] as usize + params.len() - 2);
    let stream = engine.project(1, &table.bytes, &table.words, query, &params, capacity);
    let mut cursor = stream.iter().copied();
    let mut rows = Vec::new();
    let mut first = 0;
    while let Some(word) = cursor.next() {
        let row = match word {
            9 => GridRow::Header("Recent"),
            10 => GridRow::Header("Nothing matches"),
            0..=8 => GridRow::Header(crate::ui::picker::group_name(
                emojis::Group::iter().nth(word as usize).unwrap(),
            )),
            n => {
                let length = n as usize - 11;
                assert!(
                    length > 0 && length <= columns && length <= cursor.len(),
                    "invalid grid row"
                );
                let values = cursor
                    .by_ref()
                    .take(length)
                    .map(|index| table.items[index as usize].as_str())
                    .collect();
                let row = GridRow::Emoji { first, values };
                first += length;
                row
            }
        };
        rows.push(row);
    }
    rows
}
#[cfg(feature = "demo")]
pub(crate) fn verify_catalog() {
    let engine = crate::desktop_text::current().expect("desktop catalog");
    let table = Catalog::get();
    for query in [
        "p",
        "smil",
        "fire",
        "-1",
        "heart",
        "light",
        "face",
        "us",
        "cat",
        "ü",
        "missing-emoji",
    ] {
        let scores = engine.project(
            2,
            &table.bytes,
            &table.words,
            query,
            &[],
            table.words[0] as usize,
        );
        for (emoji, score) in emojis::iter().zip(scores) {
            assert_eq!(
                score,
                crate::ui::conversation::emoji_match_score(emoji, query).unwrap_or(6) as u64
            );
        }
    }
}
