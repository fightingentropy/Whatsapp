//! Selected chat metadata and existing local index results. The Blood host
//! decides layout, presence phrasing, controls and calendar navigation.
use super::*;
use whatsapp::util;

pub(super) fn header(app: &mut App) -> V {
    if app.page != Page::Chats || !app.is_linked() {
        return V::Null;
    }
    let Some(chat) = app.current_chat().cloned() else {
        return V::Null;
    };
    let title = app.chat_title(&chat);
    let picture = app.avatar(&chat.id);
    let members = chat.is_group().then(|| app.member_names(&chat));
    let typing: Vec<String> = app
        .typing_in(&chat.id)
        .into_iter()
        .map(|(_, name)| name)
        .collect();
    let presence = app.presence.get(&chat.id);
    json!({
        "id":chat.id, "title":title, "initial":util::initials(&title), "avatar":picture,
        "phone":chat.phone().map(util::phone),"saved":app.is_saved_contact(&chat.id),
        "pinned":chat.pinned,"archived":chat.archived,"muted":chat.muted(util::now()),
        "group":chat.is_group(),"members":members.as_ref().map(|m|&m.subtitle),
        "typing":typing,"online":presence.is_some_and(|p|p.online),
        "seen":presence.and_then(|p|p.last_seen).map(|stamp|util::chat_stamp(stamp).to_lowercase()),
    })
}

pub(super) fn search(app: &App) -> V {
    let state = &app.chat_search;
    let Some(chat) = &state.chat else {
        return V::Null;
    };
    if app.page != Page::Chats || !app.is_linked() {
        return V::Null;
    }
    let hits:Vec<_>=state.hits.iter().map(|m|{
        let text=whatsapp::ui::chat_search::matching_line(&m.content,&state.query);
        let text=whatsapp::markup::plain(&app.resolve_mention_tokens(&text),&[]);
        json!({
            "id":m.id,"name":app.display_name_or(&m.sender,m.sender_name.as_deref()),"own":m.from_me,
            "stamp":util::moment_stamp(m.timestamp),"text":text.chars().take(1024).collect::<String>()
        })
    }).collect();
    let day = |date: jiff::civil::Date| {
        i32::from(date.year()) * 10000 + i32::from(date.month()) * 100 + i32::from(date.day())
    };
    json!({
        "id":chat,"query":state.query,"day":state.day.map(day),"today":day(jiff::Zoned::now().date()),
        "selected":state.selected.map(|i|i+1),"pending":state.pending,"truncated":state.truncated,
        "error":state.error,"hits":hits
    })
}
