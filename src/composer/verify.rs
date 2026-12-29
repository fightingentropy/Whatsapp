//! Detached-only comparisons. No transport, platform clipboard, or live
//! settings are involved. The checks intentionally log no draft contents.
use super::{Insertion, remember};
use crate::{
    app::App,
    model::{Chat, Contact},
};

fn edits() {
    for text in [
        "",
        ":",
        "@",
        ":+",
        "aé@Mira 次",
        "😀:smile!",
        "a\0@行\nβ",
        "👨‍👩‍👦:family",
        "x @name z",
        "@👩🏽‍💻",
    ] {
        for start in (0..=text.len() + 1).chain([usize::MAX]) {
            let mut draft = text.to_owned();
            let value = "🧑🏿‍🚀";
            let _ = Insertion::Picker(start).apply(&mut draft, value);
            for end in (0..=text.len() + 1).chain([usize::MAX]) {
                for op in [
                    Insertion::Emoji(start, end),
                    Insertion::Mention(start, end, false),
                    Insertion::Mention(start, end, true),
                ] {
                    let mut draft = text.to_owned();
                    let _ = op.apply(&mut draft, "👩🏽‍💻 🐱");
                }
            }
        }
    }
    let mut stale = String::from("🙂:face");
    assert!(
        Insertion::Emoji(1, stale.len())
            .apply(&mut stale, "🙂")
            .is_none()
    );
    assert!(stale == "🙂:face");
    let caret = Insertion::Emoji(4, stale.len()).apply(&mut stale, "🧑🏾‍💻");
    assert!(stale == "🙂🧑🏾‍💻" && caret == Some(stale.chars().count()));
    let mut recent = vec![String::from("😀"); 80];
    for entry in ["🎲", "😛", "😀", "🫶🏽", "🫶🏽"] {
        remember(&mut recent, entry);
    }
    assert!(recent.len() == 4);
}

fn people(app: &mut App) {
    let mut group = Chat::new("offline-synthetic@g.us".into(), "Synthetic".into());
    let me = "500000@s.whatsapp.net";
    app.me = Some(me.into());
    app.invalidate_names();
    assert!(app.member_names(&group).list.is_empty());
    for n in 0..1024 {
        let id = format!("{}@s.whatsapp.net", 500000 + n);
        if n % 8 != 7 {
            let label = [
                "Ada Lovelace",
                "AL",
                "Été Nord",
                "東京 South",
                "bea",
                "Bea",
                "Été North",
            ][n % 8];
            app.contacts.insert(
                id.clone(),
                Contact {
                    id: id.clone(),
                    full_name: (n % 3 == 0).then(|| label.into()),
                    push_name: Some(label.into()),
                },
            );
        }
        group.participants.push(id);
    }
    for prefer in [true, false] {
        app.settings.names_from_contacts = prefer;
        app.invalidate_names();
        let names = app.member_names(&group);
        assert!(names.list.len() == 1024 && names.list.last().unwrap().0 == me);
        for query in [
            "",
            "  ",
            "beA",
            "ÉTÉ",
            "東",
            "  ADA Lo ",
            "+ 0-7",
            "501",
            "00 02",
            "🙂",
            "~",
            "missing",
            "You",
        ] {
            let results = app.mention_candidates(&group, query);
            assert!(results.iter().all(|(id, _)| id != me));
            if query.trim().is_empty() {
                assert_eq!(results.len(), 1023);
            }
            assert!(std::sync::Arc::ptr_eq(&names, &app.member_names(&group)));
        }
    }
}

/// Differential verification for both panels, recent emoji and local edits.
pub fn run(app: &mut App) {
    edits();
    people(app);
    let recent = ["unassigned", "❤", "❤️", "👍🏽", "👩‍🚒", "🐾", "😛", "🐾", "🥇"].map(str::to_owned);
    let queries = [
        "", "  ", "p", "P", "HEART", "Grin", "face_", "zzzzz-no", "family", "fire", "-1", "+1",
        "smile", "É", "us", "flag", "tOnGuE", "clock", "woman", " hand ", "🌊",
    ];
    for list in [&[][..], &recent[..1], &recent[..], &recent[3..]] {
        for query in queries {
            crate::ui::conversation::verify_suggestions(list, query);
            for width in [1, 7, 10, 17, 2500] {
                let _ = crate::ui::picker::rows_for(list, query, width);
            }
        }
    }
    for emoji in emojis::iter().step_by(11) {
        for text in std::iter::once(emoji.name()).chain(emoji.shortcodes()) {
            crate::ui::conversation::verify_suggestions(&recent, text);
        }
    }
}
