//! Pack only the rows supplied to egui for this copy. Source strings may
//! contain newlines, NULs and emoji sequences. All ranges are byte offsets,
//! so no sentinel, JSON escaping or platform clipboard access is needed.
use super::{Borrow, Row};
use crate::desktop_text::CopyText;

// One line cannot acquire headers from adjacent messages. Find the first
// occurrence as in the original selection code and pack just that body and
// its placements, even when the renderer registered an entire conversation.
fn selection_rows<'a, T: Borrow<Row>>(text: &str, rows: &'a [T]) -> Option<&'a [T]> {
    if rows.is_empty() {
        return None;
    }
    if text.contains('\n') {
        return Some(rows);
    }
    if !text.contains(crate::emoji::PLACEHOLDER) {
        return None;
    }
    let index = rows.iter().position(|r| r.borrow().body.contains(text))?;
    Some(&rows[index..=index])
}

pub(super) fn copy(pass: CopyText, text: &str, rows: &[impl Borrow<Row>]) -> Option<String> {
    let rows = selection_rows(text, rows)?;
    let mut records = vec![0u64; 1 + 8 * rows.len()];
    records[0] = rows.len() as u64;
    let mut data = Vec::new();
    for (i, row) in rows.iter().enumerate() {
        let row = row.borrow();
        let at = 1 + 8 * i;
        for (field, part) in [
            row.header.as_str(),
            row.body.as_str(),
            row.quote.as_deref().unwrap_or_default(),
            row.marker.as_deref().unwrap_or_default(),
            row.reactions.as_str(),
        ]
        .into_iter()
        .enumerate()
        {
            records[at + field] = data.len() as u64;
            data.extend_from_slice(part.as_bytes());
        }
        records[at + 5] = data.len() as u64;
        records[at + 6] = u64::from(row.quote.is_some()) | (u64::from(row.marker.is_some()) << 1);
        records[at + 7] = records.len() as u64;
        records.push(row.placements.len() as u64);
        for emoji in &row.placements {
            records.push(data.len() as u64);
            data.extend_from_slice(emoji.as_bytes());
        }
        records.push(data.len() as u64);
    }
    // Every source part appears at most once. Three separators per row
    // cover both contextual spaces and the newline between messages.
    let mut output = vec![0; data.len() + rows.len() * 3];
    let used = pass(
        text.as_ptr(),
        text.len(),
        records.as_ptr(),
        records.len(),
        data.as_ptr(),
        data.len(),
        output.as_mut_ptr(),
        output.len(),
    ) as usize;
    assert!(used <= output.len(), "invalid desktop transcript length");
    if used == 0 {
        return None;
    }
    output.truncate(used);
    Some(String::from_utf8(output).expect("text engine returned invalid UTF-8"))
}

#[cfg(feature = "demo")]
pub fn verify() {
    let engine = crate::desktop_text::current().expect("Blood copy callback");
    let row = |body: &str, header: &str| Row {
        header: header.to_owned(),
        body: body.to_owned(),
        ..Default::default()
    };
    let direct = [
        Row {
            placements: vec!["🧑🏽‍💻".into(), "🇮🇹".into()],
            quote: Some("(replying to Beta: \"earlier\")".into()),
            reactions: " (✨ Gamma)".into(),
            ..row("Hi ⬛, then ⬛", "[12:00] Alpha: ")
        },
        Row {
            marker: Some("[document: file.txt]".into()),
            ..row("", "[12:01] Beta: ")
        },
        row("", ""),
        row("中間\ntext", "[12:02] Gamma: "),
        Row {
            marker: Some("[photo]".into()),
            ..row("last line", "[12:03] Beta: ")
        },
    ];
    let compare = |text: &str, rows: &[Row], case: usize| {
        assert!(
            copy(engine.copy, text, rows) == super::standalone::refine(text, rows),
            "Blood copy mismatch at case {case}"
        );
    };
    for (i, s) in [
        "",
        "⬛",
        "Hi ⬛",
        "then ⬛",
        "⬛\n中間\ntext\nlast",
        "i ⬛, then ⬛\n\n中間\ntext\nlast line",
        "no match\nfoo",
        "中間\ntext",
        "text\nlast line",
    ]
    .iter()
    .enumerate()
    {
        compare(s, &direct, i);
    }
    let mut seed = 81u32;
    let mut pick = |n: usize| {
        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        (seed >> 16) as usize % n
    };
    let bodies = [
        "one",
        "one\ntwo",
        "two",
        "ab",
        "ab\ncd",
        "cd",
        "\n",
        "\n\nend",
        "",
        "界",
        "😀\0x",
        "⬛",
        "⬛⬛",
        "a⬛b",
        "⬛\nword",
        "next\nend",
        "👩‍💻 last",
    ];
    for case in 0..4096 {
        let mut selected = String::new();
        let mut rows = Vec::new();
        for n in 0..(2 + pick(10)) {
            let body = bodies[pick(bodies.len())];
            let mut r = row(body, &format!("[{n}] Test: "));
            if pick(3) == 0 {
                r.marker = Some("[video]".into());
            }
            if pick(4) == 0 {
                r.quote = Some("(replying to Sample: \"Hi\")".into());
            }
            if pick(3) == 0 {
                r.reactions = " (✨ Test)".into();
            }
            r.placements = vec!["🦊".into(), "🏳️‍🌈".into()];
            rows.push(r);
            if !body.is_empty() && pick(5) != 0 {
                if !selected.is_empty() {
                    selected.push_str(if pick(3) == 0 { "\n\n" } else { "\n" });
                }
                let cut = if selected.is_empty() {
                    pick(body.chars().count())
                } else {
                    0
                };
                selected.extend(body.chars().skip(cut));
            }
        }
        for _ in 0..pick(7) {
            selected.pop();
        }
        compare(&selected, &rows, case + 10);
    }
    // The reference implementation recurses through the entire suffix.
    // Exercise the production path alone on a selection much deeper than
    // an interactive viewport and check all lines including both ends.
    let mut rows = vec![row("line", "Test: "); 8192];
    let selected = vec!["line"; rows.len()].join("\n");
    let expected = vec!["Test: line"; rows.len()].join("\n");
    assert!(copy(engine.copy, &selected, &rows).as_deref() == Some(expected.as_str()));

    let copied = format!("hi{}", crate::emoji::PLACEHOLDER);
    assert!(selection_rows(&copied, &rows).is_none());
    for (index, symbol) in [(8100, "🦊"), (8191, "🐙")] {
        rows[index].body = format!("{} {}", crate::emoji::PLACEHOLDER, copied);
        rows[index].placements = vec!["⭐".into(), symbol.into()];
    }
    assert_eq!(selection_rows(&copied, &rows).unwrap().len(), 1);
    assert_eq!(copy(engine.copy, &copied, &rows).as_deref(), Some("hi🦊"));
}
