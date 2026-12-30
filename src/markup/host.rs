//! Translate Blood's per-scalar source roles to egui spans. The same adapter
//! supplies plain-text previews and the clickable ranges of painted messages.
use super::{Mention, Span};
use crate::desktop_text::Markup;

pub(super) fn parse(pass: Markup, text: &str, mentions: &[Mention]) -> Vec<Span> {
    if text.is_empty() {
        return Vec::new();
    }
    let input: Vec<u32> = text
        .chars()
        .map(|c| {
            c as u32 | (u32::from(c.is_alphanumeric()) << 21) | (u32::from(c.is_whitespace()) << 22)
        })
        .collect();
    let mut users = Vec::new();
    for mention in mentions {
        users.push(mention.user.len() as u32);
        users.extend(mention.user.bytes().map(u32::from));
    }
    let mut tags = vec![0u32; input.len()];
    let used = pass(
        input.as_ptr(),
        input.len(),
        users.as_ptr(),
        users.len(),
        tags.as_mut_ptr(),
        tags.len(),
    );
    assert_eq!(used as usize, tags.len(), "incomplete markup plan");
    let mut out = Vec::new();
    let mut start = 0;
    let mut role = 128;
    for (at, next) in text
        .char_indices()
        .map(|(at, _)| at)
        .zip(tags)
        .chain([(text.len(), 128)])
    {
        // Each line break is a separate role even for consecutive blank lines.
        if next == role && role & 32 == 0 {
            continue;
        }
        if role != 128 {
            let source = &text[start..at];
            let display = match role {
                x if x & 64 != 0 => "▎ ".to_owned(),
                x if x & 256 != 0 => {
                    let marker = source.char_indices().next_back().unwrap().0;
                    format!("{}•  ", &source[..marker])
                }
                x if x & 4096 != 0 => {
                    let user = mentions
                        .get((x >> 14).wrapping_sub(1) as usize)
                        .or_else(|| mentions.iter().find(|m| m.user == source[1..]))
                        .expect("unknown mention slot");
                    format!("@{}", user.name)
                }
                _ => source.to_owned(),
            };
            let link = match role & (512 | 1024 | 2048) {
                512 => Some(source.to_owned()),
                1024 => Some(format!("https://{source}")),
                2048 => Some(format!("mailto:{source}")),
                _ => None,
            };
            out.push(Span {
                text: display,
                bold: role & 1 != 0,
                italic: role & 2 != 0,
                strike: role & 4 != 0,
                mono: role & 8 != 0,
                quote: role & 16 != 0,
                link,
                mention: role & 4096 != 0,
            });
            if role & 8192 != 0 {
                out.push(Span {
                    mono: true,
                    ..Default::default()
                });
            }
        }
        start = at;
        role = next;
    }
    out
}

/// Exercise both implementations in the detached library only. Never print
/// supplied text, whether a comparison succeeds or fails.
#[cfg(feature = "demo")]
pub fn verify() {
    let engine = crate::desktop_text::current().expect("Blood markup callback");
    let users = [
        Mention {
            user: "003900001".into(),
            name: "Sample 🦊".into(),
        },
        Mention {
            user: "12345".into(),
            name: "Ada".into(),
        },
    ];
    let check = |case: usize, line: &str| {
        assert!(
            parse(engine.markup, line, &users) == super::standalone::parse(line, &users),
            "Blood markup mismatch at case {case}"
        );
    };
    for (case, line) in [
        "",
        " \n\n\n",
        "> \n> hello\n> > 🪐",
        "  - hi\n>   • *astral* \n◦ hi\n* test\n- ",
        "\x60\x60\x60\n\ntext\n\n\x60\x60\x60\nfoo",
        "\n  \x60\x60\x60 \t\n \t\n\n\n",
        "\x60\x60\x60a\x60\x60\x60 _*nested*_",
        "not@12345 @003900001@12345 @1234 @12345✨ @12345x",
        "*\x60value\x60* ~@12345~",
        "(see https://example.com/a_(x)[y]) https://é _HTTP://例.test_",
        "example.ru foo.rs foo.js foo.invalid x@bar.com WWW.Example.com email@example.berlin",
        "http://a http://ab http://ä http://😂 \u{3000}quotes.example.com:80/q#f",
        "> mailto:abc@def.example www.site.org/_d/ [...](https://example.test/東)",
    ]
    .iter()
    .enumerate()
    {
        check(case, line);
    }
    let tokens = [
        "*",
        "_",
        "~",
        "a",
        "é",
        "猫",
        " ",
        "\t",
        "🦊",
        "AB",
        "\x60",
        "\x60\x60\x60",
        "(",
        ")",
        "\n",
        "\n\n",
        " - ",
        " • ",
        "◦ ",
        "> ",
        ">",
        "@12345",
        "@003900001",
        "@99999",
        "https://example.com/path",
        "my.example.net:80",
        "foo@example.org",
        "www.example.org",
        ":",
        "!",
        "[",
        "]",
        "👨‍👩‍👧‍👦",
        "✨",
        "\u{00a0}",
        "🧋",
    ];
    let mut state = 83u32;
    for n in 0..3072 {
        let mut text = String::new();
        let choices = if n < 512 { 14 } else { tokens.len() };
        for _ in 0..n % 80 {
            state = state.wrapping_mul(1664525).wrapping_add(1013904223);
            text.push_str(tokens[(state >> 16) as usize % choices]);
        }
        check(n + 100, &text);
    }
}
