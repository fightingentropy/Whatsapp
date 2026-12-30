//! Public, non-secret preferences exposed to Blood. Never serialize the
//! Settings struct itself. Key entry stays inside the account controls.
use super::*;
use whatsapp::settings::ThemeChoice;

pub(super) fn snapshot(app: &App, details: bool) -> V {
    if app.page != Page::Settings || !app.is_linked() {
        return V::Null;
    }
    let p = &app.settings;
    json!({
        "theme":p.theme, "zoom":(p.zoom*100.).round() as u32,
        "detail":details,"query":app.settings_search,
        "receipts_off":app.account_receipts_off,
        "version":env!("CARGO_PKG_VERSION"),
        "enter":p.enter_sends,"receipts":p.send_read_receipts,
        "typing":p.send_typing,"download":p.auto_download,
        "tiktok":p.tiktok_inline,"facebook":p.facebook_inline,
        "pictures":p.show_sender_pictures,"names":p.names_from_contacts,
        "contacts":p.save_contacts_to_phone,"tips":p.show_shortcut_hints,
        "keep":p.keep_running_in_background,"notify":p.notifications,"updates":p.check_for_updates
    })
}

pub(super) fn change(app: &mut App, key: &str, value: &str) -> Option<Action> {
    if app.page != Page::Settings || !app.is_linked() {
        return None;
    }
    let p = &mut app.settings;
    if key == "theme" {
        p.theme = match value {
            "dark" => ThemeChoice::Dark,
            "light" => ThemeChoice::Light,
            "system" => ThemeChoice::System,
            _ => return None,
        };
    } else if key == "zoom" {
        return match value {
            "increase" => Some(Action::ZoomBy(0.1)),
            "decrease" => Some(Action::ZoomBy(-0.1)),
            _ => None,
        };
    } else {
        let choice = match key {
            "enter" => &mut p.enter_sends,
            "receipts" => &mut p.send_read_receipts,
            "typing" => &mut p.send_typing,
            "download" => &mut p.auto_download,
            "tiktok" => &mut p.tiktok_inline,
            "facebook" => &mut p.facebook_inline,
            "pictures" => &mut p.show_sender_pictures,
            "names" => &mut p.names_from_contacts,
            "contacts" => &mut p.save_contacts_to_phone,
            "tips" => &mut p.show_shortcut_hints,
            "keep" => &mut p.keep_running_in_background,
            "notify" => &mut p.notifications,
            "updates" => &mut p.check_for_updates,
            _ => return None,
        };
        *choice = match value {
            "on" => true,
            "off" => false,
            _ => return None,
        };
    }
    Some(Action::SettingsChanged)
}
