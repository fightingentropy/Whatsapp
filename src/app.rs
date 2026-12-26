//! Application state and the frame loop.
//!
//! Views queue [`Action`]s while drawing. The app applies them after the frame
//! and processes backend events.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::time::{Duration, Instant};

use crate::audio::{Player, Recorder};
use crate::backend::{Backend, Command, Event, LinkStatus, Waker};
use crate::model::{
    Action, Chat, ChatId, Contact, Content, Delivery, Dialog, Gif, GifError, MediaState, Message,
    Page, PickerTab, StickerPack, Toast, ToastKind,
};
use crate::paths::AppDirs;
use crate::settings::{Settings, ThemeChoice};
use crate::single_instance::{ControlCommand, Guard};
use crate::theme::Palette;
use crate::tray::{TrayCommand, TrayService};

mod cache;
pub mod chat_search;
mod identities;

/// Initial and incremental message-page size.
pub use crate::backend::PAGE;
/// Minimum delay between phone history requests.
const PHONE_COOLDOWN: Duration = Duration::from_secs(6);
/// WhatsApp message-edit window.
pub const EDIT_WINDOW: Duration = Duration::from_secs(15 * 60);
/// WhatsApp revoke-for-everyone window.
pub const REVOKE_WINDOW: Duration = Duration::from_secs(2 * 24 * 60 * 60);

/// Pause after which a trackpad gesture selects a new axis.
const SCROLL_GESTURE_GAP: Duration = Duration::from_millis(150);
/// Linux trackpad scroll multiplier.
const TRACKPAD_SCALE: f32 = 1.8;
/// Trackpad glide decay, minimum start speed, and stop speed.
const GLIDE_DECAY: f32 = 0.35;
const GLIDE_START: f32 = 120.0;
const GLIDE_STOP: f32 = 40.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ScrollAxis {
    Horizontal,
    Vertical,
}
/// Delay after the last keystroke before clearing typing state.
/// TikTok and Facebook links fetched at once as they come into view; a play
/// click may add one.
const TIKTOK_FETCHES: usize = 2;

const COMPOSING_TIMEOUT: Duration = Duration::from_secs(4);
/// Typing-state timeout when no stop event arrives.
const TYPING_TIMEOUT: Duration = Duration::from_secs(12);

/// Loaded chat history and paging state.
#[derive(Default)]
pub struct Conversation {
    pub messages: Vec<Message>,
    /// View-owned layout measurements; never persisted in the message archive.
    pub row_heights: crate::ui::conversation::rows::Heights,
    /// Whether the local archive has no earlier messages.
    pub complete: bool,
    pub loading_older: bool,
    /// Whether the initial page was requested.
    pub requested: bool,
    /// A local first-page query is outstanding; live messages do not finish it.
    pub loading_initial: bool,
    /// Most recent explicit visit, used to evict inactive history first.
    pub last_viewed: Option<Instant>,
    /// Estimated owned message/layout allocations, invalidated by mutations.
    pub cached_bytes: Option<usize>,
    /// Whether a message send/download is active, cached between mutations.
    pub cached_busy: Option<bool>,
    /// Whether a phone history request is active.
    pub fetching_phone: bool,
    /// Whether phone history is exhausted or unavailable.
    pub phone_exhausted: bool,
    /// Last phone response time for request throttling.
    pub phone_answered: Option<Instant>,
    /// Consecutive empty phone responses used for backoff.
    pub phone_misses: u32,
    /// Whether messages arrived after the latest phone request.
    pub phone_delivered: bool,
    /// Rows kept across an identity merge may not adjoin the next first
    /// page; that page replaces all but busy rows instead of joining them.
    pub replace_on_first_page: bool,
    /// A row kept before that replacing page (a reply or edit target, an
    /// active download). The archive rows between it and the page are being
    /// loaded, chunk by chunk, so no gap stays behind it.
    pub fill_gap_to: Option<String>,
}

impl Conversation {
    fn merge(&mut self, incoming: Vec<Message>, older: bool) {
        self.cached_bytes = None;
        self.cached_busy = None;
        if !older {
            for message in &incoming {
                self.invalidate_row(&message.id);
            }
        }
        if older {
            let known: HashSet<String> = self.messages.iter().map(|m| m.id.clone()).collect();
            let mut fresh: Vec<Message> = incoming
                .into_iter()
                .filter(|message| !known.contains(&message.id))
                .collect();
            fresh.append(&mut self.messages);
            self.messages = fresh;
        } else {
            for message in incoming {
                match self.messages.iter_mut().find(|m| m.id == message.id) {
                    Some(existing) => *existing = message,
                    None => self.messages.push(message),
                }
            }
        }
        self.messages.sort_by_key(|message| message.timestamp);
    }

    pub fn message_mut(&mut self, id: &str) -> Option<&mut Message> {
        self.invalidate_row(id);
        self.messages.iter_mut().find(|message| message.id == id)
    }

    fn invalidate_row(&mut self, id: &str) {
        self.cached_bytes = None;
        self.cached_busy = None;
        self.row_heights.invalidate(id);
        // A changed sender/date also changes the next row's grouping.
        if let Some(index) = self.messages.iter().position(|message| message.id == id)
            && let Some(next) = self.messages.get(index + 1)
        {
            self.row_heights.invalidate(&next.id);
        }
    }

    pub fn message(&self, id: &str) -> Option<&Message> {
        self.messages.iter().find(|message| message.id == id)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Presence {
    pub online: bool,
    pub last_seen: Option<i64>,
}

/// A group's resolved member names, reused across frames until names change.
#[derive(Debug, PartialEq)]
pub struct MemberNames {
    /// `App::participant_list`: (id, display name), sorted, our id last.
    pub list: Vec<(String, String)>,
    /// `App::participant_names`: the chat header's comma-separated names.
    pub subtitle: String,
}

pub(crate) struct SearchResults {
    query: String,
    pub chats: Vec<usize>,
    pub contacts: Vec<ChatId>,
}

/// A preview or pending play belongs to the exact post the user clicked.
/// Editing a text message can replace the link without changing the row ID.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VideoTarget {
    pub chat: ChatId,
    pub message: String,
    pub link: Option<String>,
}

impl VideoTarget {
    fn row<'a>(&self, app: &'a App) -> Option<&'a Message> {
        if app.open_chat.as_ref() != Some(&self.chat) {
            return None;
        }
        let row = app.conversations.get(&self.chat)?.message(&self.message)?;
        let valid = match &self.link {
            Some(link) => {
                app.tiktok_link(row).as_ref() == Some(link)
                    && !app
                        .tiktok
                        .get(link)?
                        .clip()
                        .is_some_and(crate::tiktok::Clip::is_photos)
            }
            None => matches!(row.content, Content::Video { gif: false, .. }),
        };
        valid.then_some(row)
    }
}

pub struct App {
    pub dirs: AppDirs,
    pub settings: Settings,
    settings_dirty: bool,
    last_settings_save: Instant,
    pub backend: Backend,
    pub palette: Palette,
    applied_dark: Option<bool>,
    zoom_applied: bool,

    pub link: LinkStatus,
    /// Whether link-time history sync is active.
    pub syncing: bool,
    pub sync_percent: Option<u32>,
    pub me: Option<String>,
    pub me_name: Option<String>,
    /// Account about text.
    pub me_about: Option<String>,

    /// Chats ordered by latest activity.
    pub chats: Vec<Chat>,
    pub contacts: HashMap<String, Contact>,
    chat_aliases: HashMap<ChatId, ChatId>,
    pub conversations: HashMap<ChatId, Conversation>,
    conversations_dirty: bool,
    /// Bumped by every event and applied action; invalidates `member_names`.
    names_revision: u64,
    /// Group member names by chat, with the revision and the
    /// names-from-contacts setting they were resolved under.
    member_names: HashMap<ChatId, (u64, bool, std::sync::Arc<MemberNames>)>,
    pub open_chat: Option<ChatId>,
    /// Chat row to reveal after keyboard navigation.
    pub scroll_chat_into_view: Option<ChatId>,
    /// Composer drafts by chat.
    pub drafts: HashMap<ChatId, String>,
    draft_mentions: HashMap<ChatId, Vec<ComposerMention>>,
    pub composer: String,
    composer_mentions: Vec<ComposerMention>,
    /// Byte offset of the `:` starting the active emoji query.
    pub emoji_start: Option<usize>,
    /// Keyboard-highlighted emoji in suggestions or the full picker.
    pub emoji_selected: usize,
    /// Byte offset of the `@` starting the active mention query.
    pub mention_start: Option<usize>,
    /// Keyboard-highlighted member in the mention suggestions.
    pub mention_selected: usize,
    /// Reply target in the open chat.
    pub reply_to: Option<String>,
    /// Outgoing message being edited.
    pub editing: Option<String>,
    composing: bool,
    last_keystroke: Option<Instant>,
    pub search: String,
    pub chat_search: chat_search::ChatSearch,
    pub settings_search: String,
    pub focus_settings_search: bool,
    /// Message search results, newest first.
    pub search_hits: Vec<Message>,
    search_results: Option<std::sync::Arc<SearchResults>>,
    search_due: Option<Instant>,
    /// Active typers and their latest event time by chat.
    pub typing: HashMap<ChatId, Vec<(String, Instant)>>,
    pub presence: HashMap<String, Presence>,
    /// Whether account privacy disables direct-chat read receipts.
    pub account_receipts_off: bool,
    avatars: HashMap<String, Option<PathBuf>>,
    avatar_requests: HashSet<String>,
    /// Full-size profile pictures for info dialogs.
    avatars_full: HashMap<String, Option<PathBuf>>,
    avatar_full_requests: HashSet<String>,
    /// Whether files are being dragged over the window.
    pub dropping: bool,
    /// Open emoji, GIF, or sticker picker tab.
    pub picker: Option<PickerTab>,
    /// Picker anchor at the composer button.
    pub picker_anchor: Option<egui::Rect>,
    pub picker_search: String,
    /// Whether the newly opened picker should focus search.
    pub picker_focus: bool,
    /// Attachments pending in the composer.
    pub pending: Vec<Pending>,
    /// In-chat audio player.
    pub player: Player,
    /// At most one native video, independent of the looping GIF cache.
    pub video: crate::video::Player,
    /// An attachment or linked video to play once its download arrives.
    video_to_play: Option<VideoTarget>,
    /// TikTok and Facebook links seen in chats, keyed by canonical link.
    pub tiktok: HashMap<String, crate::tiktok::Load>,
    /// Expanded presentation of the same in-chat player, including downloads.
    pub video_preview: Option<VideoTarget>,
    /// Active voice recorder.
    pub recording: Option<Recorder>,
    /// Downloaded image in the native preview.
    pub image_preview: Option<crate::image_preview::PreviewState>,
    /// One bounded background clipboard decode at a time.
    image_copy: Option<std::sync::mpsc::Receiver<Result<egui::ColorImage, String>>>,
    /// Voice messages with a sent played receipt.
    played_told: HashSet<String>,
    /// Message bodies registered for transcript copy formatting.
    pub copy_rows: std::sync::Arc<std::sync::Mutex<Vec<std::sync::Arc<crate::transcript::Row>>>>,
    /// Previous message-list rect used by the selection hook.
    pub selection_view: std::sync::Arc<std::sync::Mutex<Option<egui::Rect>>>,
    pub gif_query: String,
    pub gif_results: Vec<Gif>,
    /// Whether a GIF search is active.
    pub gif_pending: bool,
    pub gif_error: Option<GifError>,
    pub stickers: Vec<PathBuf>,
    /// Saved stickers, newest first.
    pub stickers_saved: Vec<PathBuf>,
    /// Imported sticker packs, newest first.
    pub sticker_packs: Vec<StickerPack>,
    /// Whether the sticker list is loading.
    pub stickers_pending: bool,
    /// Whether a sticker pack import is active.
    pub sticker_import_pending: bool,
    /// signal.art link in the sticker tab.
    pub sticker_link: String,
    scroll_lock: Option<(ScrollAxis, Instant)>,
    scroll_from_trackpad: bool,
    scroll_history: egui::util::History<egui::Vec2>,
    scroll_accum: egui::Vec2,
    glide: Option<egui::Vec2>,
    scroll_last_event: Option<Instant>,

    pub page: Page,
    pub dialog: Option<Dialog>,
    /// Chat filter in the forwarding destination dialog.
    pub forward_search: String,
    /// Contact-name editor buffers.
    pub contact_edit: Option<(String, String)>,
    /// New-contact buffers and lookup state.
    pub new_contact_phone: String,
    pub new_contact_name: String,
    pub new_contact_last: String,
    pub new_contact_pending: bool,
    /// Phone number entered for pairing.
    pub pair_phone: String,
    pub sidebar_visible: bool,
    pub show_archived: bool,
    pub toasts: Vec<Toast>,
    pub actions: Vec<Action>,
    /// A newer release than this build, once GitHub has said so.
    pub update: Option<crate::updates::Release>,
    last_update_check: Option<Instant>,
    /// Whether to scroll the conversation to its newest message.
    pub scroll_to_bottom: bool,
    /// Whether the conversation was at the bottom last frame.
    pub at_bottom: bool,
    /// Message id to scroll into view.
    pub scroll_anchor: Option<String>,
    pub focus_composer: bool,
    pub focus_search: bool,
    pub quit_requested: bool,
    pub window_focused: bool,
    /// Cross-thread window repaint handle.
    waker: Waker,
    tray: Option<TrayService>,
    /// Whether the app is running without a window.
    pub window_hidden: bool,
    /// Whether window close should keep the process running.
    pub hide_intent: bool,
    /// Whether a headless app should create a window.
    pub wants_show: bool,
    /// Requests received from later launches.
    control_commands: Option<std::sync::Arc<std::sync::Mutex<Vec<ControlCommand>>>>,
    /// Chat ids from clicked notifications.
    notification_opens: std::sync::Arc<std::sync::Mutex<Vec<ChatId>>>,
    notifications: crate::notify::Notifications,
}

/// Attachment pending in the composer.
pub enum Pending {
    /// Clipboard image as straight-alpha RGBA and optional preview.
    Picture {
        width: usize,
        height: usize,
        rgba: std::sync::Arc<Vec<u8>>,
        /// The web animation it stands for, sent instead when it animates.
        source: Option<String>,
        texture: Option<egui::TextureHandle>,
    },
    File(PathBuf),
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ComposerMention {
    id: String,
    name: String,
}

impl Pending {
    /// Whether the composer can preview the file as an image.
    pub fn is_picture_file(path: &std::path::Path) -> bool {
        mime_guess2::from_path(path)
            .first()
            .is_some_and(|mime| mime.type_() == "image")
    }
}

/// Process-level app services.
#[derive(Clone, Copy, Debug)]
pub struct AppOptions {
    /// Registers the system-tray item.
    pub tray: bool,
}

impl Default for AppOptions {
    fn default() -> Self {
        Self { tray: true }
    }
}

impl App {
    pub fn new(waker: &Waker, dirs: AppDirs, settings: Settings, options: AppOptions) -> Self {
        let backend = Backend::spawn(dirs.clone(), waker.clone());
        let mut app = Self::with_backend(dirs, settings, backend, waker.clone());
        if options.tray {
            let waker = waker.clone();
            app.tray = TrayService::spawn(move || waker.wake());
        }
        app
    }

    /// Single-instance guard used by later launches.
    pub fn set_remote_control(&mut self, guard: &Guard) {
        self.control_commands = Some(guard.commands());
    }

    /// Creates a disconnected app and event sender for demos and tests.
    pub fn headless(dirs: AppDirs, settings: Settings) -> (Self, std::sync::mpsc::Sender<Event>) {
        let (backend, events) = Backend::detached();
        (
            Self::with_backend(dirs, settings, backend, Waker::default()),
            events,
        )
    }

    fn with_backend(dirs: AppDirs, settings: Settings, backend: Backend, waker: Waker) -> Self {
        let palette = match settings.theme {
            ThemeChoice::Light => Palette::light(),
            _ => Palette::dark(),
        };
        let open_chat = settings.last_chat.clone();
        Self {
            dirs,
            settings,
            settings_dirty: false,
            last_settings_save: Instant::now(),
            backend,
            palette,
            applied_dark: None,
            zoom_applied: false,
            link: LinkStatus::Starting,
            syncing: false,
            sync_percent: None,
            me: None,
            me_name: None,
            me_about: None,
            chats: Vec::new(),
            contacts: HashMap::new(),
            chat_aliases: HashMap::new(),
            conversations: HashMap::new(),
            conversations_dirty: true,
            names_revision: 0,
            member_names: HashMap::new(),
            open_chat,
            scroll_chat_into_view: None,
            drafts: HashMap::new(),
            draft_mentions: HashMap::new(),
            composer: String::new(),
            composer_mentions: Vec::new(),
            emoji_start: None,
            emoji_selected: 0,
            mention_start: None,
            mention_selected: 0,
            reply_to: None,
            editing: None,
            composing: false,
            last_keystroke: None,
            search: String::new(),
            chat_search: Default::default(),
            settings_search: String::new(),
            focus_settings_search: false,
            search_hits: Vec::new(),
            search_results: None,
            search_due: None,
            typing: HashMap::new(),
            presence: HashMap::new(),
            account_receipts_off: false,
            avatars: HashMap::new(),
            avatar_requests: HashSet::new(),
            avatars_full: HashMap::new(),
            avatar_full_requests: HashSet::new(),
            dropping: false,
            picker: None,
            picker_anchor: None,
            picker_search: String::new(),
            picker_focus: false,
            pending: Vec::new(),
            player: Player::new(waker.clone()),
            video: Default::default(),
            video_to_play: None,
            tiktok: HashMap::new(),
            video_preview: None,
            recording: None,
            image_preview: None,
            image_copy: None,
            played_told: HashSet::new(),
            copy_rows: Default::default(),
            selection_view: Default::default(),
            gif_query: String::new(),
            gif_results: Vec::new(),
            gif_pending: false,
            gif_error: None,
            stickers: Vec::new(),
            stickers_saved: Vec::new(),
            sticker_packs: Vec::new(),
            stickers_pending: false,
            sticker_import_pending: false,
            sticker_link: String::new(),
            scroll_lock: None,
            scroll_from_trackpad: false,
            scroll_history: egui::util::History::new(2..16, 0.1),
            scroll_accum: egui::Vec2::ZERO,
            glide: None,
            scroll_last_event: None,
            page: Page::Chats,
            dialog: None,
            forward_search: String::new(),
            contact_edit: None,
            new_contact_phone: String::new(),
            new_contact_name: String::new(),
            new_contact_last: String::new(),
            new_contact_pending: false,
            pair_phone: String::new(),
            sidebar_visible: true,
            show_archived: false,
            toasts: Vec::new(),
            actions: Vec::new(),
            update: None,
            last_update_check: None,
            scroll_to_bottom: true,
            at_bottom: true,
            scroll_anchor: None,
            focus_composer: false,
            focus_search: false,
            quit_requested: false,
            window_focused: false,
            waker,
            tray: None,
            window_hidden: false,
            hide_intent: false,
            wants_show: false,
            control_commands: None,
            notification_opens: Default::default(),
            notifications: Default::default(),
        }
    }

    /// Updates the linked app while no window exists.
    pub fn window_gone(&mut self) {
        #[cfg(target_os = "macos")]
        crate::macos::detach();
        self.stop_video();
        self.window_hidden = true;
        self.window_focused = false;
        self.hide_intent = false;
        self.wants_show = false;
        if let Some(tray) = &mut self.tray {
            tray.hidden();
        }
    }

    /// Whether window close keeps the app in the tray.
    pub fn hides_to_tray(&self) -> bool {
        self.tray.is_some() && self.settings.keep_running_in_background
    }

    fn handle_tray(&mut self, minimized: bool) {
        let Some(commands) = self.tray.as_ref().map(TrayService::drain_commands) else {
            return;
        };
        for command in commands {
            match command {
                TrayCommand::Show => self.actions.push(Action::ShowWindow),
                TrayCommand::ShowHide => {
                    self.actions.push(show_hide(self.window_hidden, minimized))
                }
                TrayCommand::Quit => self.actions.push(Action::Quit),
            }
        }
    }

    fn handle_control_commands(&mut self) {
        let Some(queue) = &self.control_commands else {
            return;
        };
        let commands: Vec<ControlCommand> =
            std::mem::take(&mut *queue.lock().unwrap_or_else(|p| p.into_inner()));
        for command in commands {
            match command {
                ControlCommand::Show => self.actions.push(Action::ShowWindow),
            }
        }
    }

    /// Opens chats from clicked notifications, creating a window when needed.
    fn handle_notification_opens(&mut self) {
        let opened: Vec<ChatId> = std::mem::take(
            &mut *self
                .notification_opens
                .lock()
                .unwrap_or_else(|p| p.into_inner()),
        );
        for chat in opened {
            self.actions.push(Action::OpenChat(chat));
            self.actions.push(Action::ShowWindow);
        }
    }

    /// Sends a desktop notification for an unseen incoming message.
    fn maybe_notify(&mut self, chat_id: &str, message: &Message) {
        if !self.settings.notifications {
            return;
        }
        let Some(chat) = self.chat(chat_id) else {
            return;
        };
        let now = crate::util::now();
        // Skip muted chats and delayed reconnect backlogs.
        if chat.unread == 0 || chat.muted(now) || now - message.timestamp > 60 {
            return;
        }
        let reading = !self.window_hidden
            && self.window_focused
            && self.page == Page::Chats
            && self.open_chat.as_deref() == Some(chat_id);
        if reading {
            return;
        }
        let (name, is_group) = (self.chat_title(chat), chat.is_group());
        let sender = self.display_name_or(&message.sender, message.sender_name.as_deref());
        let (title, body) =
            crate::notify::lines(&name, is_group, &sender, &self.message_text(message));
        // Prefer the chat picture, then the sender picture. Cached files work
        // before the chat list loads; new requests help later notifications.
        let sender = message.sender.clone();
        let picture = self
            .avatar(chat_id)
            .or_else(|| self.cached_avatar(chat_id))
            .or_else(|| self.avatar(&sender))
            .or_else(|| self.cached_avatar(&sender));
        let waker = self.waker.clone();
        self.notifications.show(
            title,
            body,
            picture,
            chat_id.to_owned(),
            std::sync::Arc::clone(&self.notification_opens),
            move || waker.wake(),
        );
    }

    /// Initializes a newly created window.
    pub fn attach(&mut self, ctx: &egui::Context) {
        // Also cover headless callers; window recreation does not start more workers.
        crate::system_fonts::preload();
        for conversation in self.conversations.values_mut() {
            conversation.row_heights = Default::default();
            conversation.cached_bytes = None;
        }
        // Register transcript copy formatting once per egui context.
        ctx.add_plugin(crate::transcript::CopyAnnotator {
            rows: std::sync::Arc::clone(&self.copy_rows),
        });
        ctx.data_mut(|data| {
            data.insert_temp(
                egui::Id::new("copy-rows"),
                std::sync::Arc::clone(&self.copy_rows),
            );
        });
        ctx.add_plugin(crate::ui::conversation::SelectionLeash::new(
            std::sync::Arc::clone(&self.selection_view),
        ));
        crate::theme::install(ctx);
        crate::video_poster::install(
            ctx,
            self.dirs.media_cache_dir().join("video-posters"),
            self.waker.clone(),
        );
        crate::sticker_still::install(ctx, self.waker.clone());
        // Use a faster wheel speed for short chat rows.
        ctx.options_mut(|options| options.input_options.line_scroll_speed = 120.0);
        self.applied_dark = None;
        self.zoom_applied = false;
        self.window_hidden = false;
        self.hide_intent = false;
        self.wants_show = false;
        self.refocus_composer(ctx);
        if let Some(tray) = &mut self.tray {
            tray.attach();
        }
        #[cfg(target_os = "macos")]
        crate::macos::attach(ctx);
    }

    pub fn is_connected(&self) -> bool {
        self.link.is_connected()
    }

    /// Whether the device has linked data, including while offline.
    pub fn is_linked(&self) -> bool {
        matches!(
            self.link,
            LinkStatus::Connected | LinkStatus::Connecting | LinkStatus::Disconnected { .. }
        ) || (!self.chats.is_empty() && !matches!(self.link, LinkStatus::LoggedOut))
    }

    pub fn chat(&self, id: &str) -> Option<&Chat> {
        self.chats.iter().find(|chat| chat.id == id)
    }

    pub fn chat_mut(&mut self, id: &str) -> Option<&mut Chat> {
        self.chats.iter_mut().find(|chat| chat.id == id)
    }

    pub fn current_chat(&self) -> Option<&Chat> {
        self.open_chat.as_deref().and_then(|id| self.chat(id))
    }

    /// Resolves an address-book, push, phone-number, or fallback name.
    pub fn display_name(&self, id: &str) -> String {
        self.display_name_or(id, None)
    }

    /// Resolves a consistent display name using settings and an optional
    /// message-provided fallback. Our own id becomes "You".
    pub fn display_name_or(&self, id: &str, hint: Option<&str>) -> String {
        if self.me.as_deref() == Some(id) {
            return "You".to_owned();
        }
        self.person_name(id, hint)
    }

    /// Resolves a mention name without replacing our own name with "You".
    pub fn mention_name(&self, id: &str) -> String {
        if self.me.as_deref() == Some(id) {
            return self
                .me_name
                .clone()
                .filter(|name| !name.is_empty())
                .unwrap_or_else(|| "You".to_owned());
        }
        self.person_name(id, None)
    }

    /// Resolves the chat-list title.
    pub fn chat_title(&self, chat: &Chat) -> String {
        if chat.is_group() || self.me.as_deref() == Some(chat.id.as_str()) {
            return chat.name.clone();
        }
        if self.settings.names_from_contacts {
            if let Some(name) = self
                .contacts
                .get(&chat.id)
                .and_then(|contact| contact.full_name.as_deref())
                .filter(|name| !name.is_empty())
            {
                return name.to_owned();
            }
            if let Some(phone) = chat.phone() {
                return crate::util::phone(phone);
            }
        }
        self.person_name(&chat.id, None)
    }

    fn person_name(&self, id: &str, hint: Option<&str>) -> String {
        let contact = self.contacts.get(id);
        let present = |name: Option<&str>| name.filter(|name| !name.is_empty()).map(str::to_owned);
        let saved = present(contact.and_then(|contact| contact.full_name.as_deref()));
        let called = present(contact.and_then(|contact| contact.push_name.as_deref()))
            .or_else(|| present(hint));
        let (first, second) = if self.settings.names_from_contacts {
            (saved, called.map(|name| format!("~{name}")))
        } else {
            (called, saved)
        };
        if let Some(name) = first.or(second) {
            return name;
        }
        if let Some(chat) = self.chat(id)
            && !chat.name.is_empty()
            && !chat.name.chars().all(|c| c.is_ascii_digit())
        {
            return chat.name.clone();
        }
        match crate::model::phone_of(id) {
            Some(digits) => crate::util::phone(digits),
            None => "Unknown".to_owned(),
        }
    }

    /// Resolves message mentions for markup.
    pub fn mention_list(&self, message: &Message) -> Vec<crate::markup::Mention> {
        message
            .mentions
            .iter()
            .map(|mention| crate::markup::Mention {
                user: mention.user.clone(),
                name: self.mention_name(&mention.id),
            })
            .collect()
    }

    /// Resolves `@user` tokens in previews without mention metadata.
    pub fn resolve_mention_tokens(&self, text: &str) -> String {
        let mut out = String::with_capacity(text.len());
        let mut rest = text;
        while let Some(at) = rest.find('@') {
            out.push_str(&rest[..at]);
            out.push('@');
            let after = &rest[at + 1..];
            let digits = after
                .char_indices()
                .find(|(_, c)| !c.is_ascii_digit())
                .map_or(after.len(), |(index, _)| index);
            let id = format!("{}@s.whatsapp.net", &after[..digits]);
            let known = digits >= 5
                && (self.me.as_deref() == Some(id.as_str())
                    || self.contacts.contains_key(&id)
                    || self.chat(&id).is_some());
            if known {
                out.push_str(&self.mention_name(&id));
                rest = &after[digits..];
            } else {
                rest = after;
            }
        }
        out.push_str(rest);
        out
    }

    /// One-line plain-text message summary with resolved mentions.
    pub fn message_text(&self, message: &Message) -> String {
        match &message.content {
            Content::Text { text, .. } => crate::markup::plain(text, &self.mention_list(message)),
            _ => self.resolve_mention_tokens(&message.summary()),
        }
    }

    /// Whether a direct chat uses a saved address-book name.
    pub fn is_saved_contact(&self, id: &str) -> bool {
        self.contacts.get(id).is_some_and(|contact| {
            contact
                .full_name
                .as_deref()
                .is_some_and(|name| !name.is_empty())
        })
    }

    /// Group members sorted by name, then phone number, with our id last.
    pub fn participant_list(&self, chat: &Chat) -> Vec<(String, String)> {
        let me = self.me.as_deref();
        let mut named = Vec::new();
        let mut numbers = Vec::new();
        for id in chat
            .participants
            .iter()
            .filter(|id| Some(id.as_str()) != me)
        {
            let name = self.display_name(id);
            if name.starts_with('+') || name == "Unknown" {
                numbers.push((id.clone(), name));
            } else {
                named.push((id.clone(), name));
            }
        }
        named.sort_by_cached_key(|(_, name)| name.trim_start_matches('~').to_lowercase());
        numbers.sort_by(|a, b| a.1.cmp(&b.1));
        named.extend(numbers);
        if let Some(me) = me
            && chat.participants.iter().any(|id| id == me)
        {
            named.push((me.to_owned(), "You".to_owned()));
        }
        named
    }

    /// Group members matching the active composer mention query.
    pub fn mention_candidates(&mut self, chat: &Chat, query: &str) -> Vec<(String, String)> {
        if !chat.is_group() {
            return Vec::new();
        }
        let needle = query.trim().to_lowercase();
        let digits: String = query.chars().filter(char::is_ascii_digit).collect();
        let members = self.member_names(chat);
        members
            .list
            .iter()
            .filter(|(id, name)| {
                if self.me.as_deref() == Some(id) {
                    return false;
                }
                if needle.is_empty() {
                    return true;
                }
                name.trim_start_matches('~')
                    .to_lowercase()
                    .contains(&needle)
                    || (!digits.is_empty()
                        && id
                            .split('@')
                            .next()
                            .is_some_and(|user| user.contains(&digits)))
            })
            .cloned()
            .collect()
    }

    /// Cached `participant_list` and `participant_names` for a group. Entries
    /// last until the next event or applied action, so frames that only
    /// scroll or hover reuse them instead of resolving every member again.
    pub fn member_names(&mut self, chat: &Chat) -> std::sync::Arc<MemberNames> {
        let key = (self.names_revision, self.settings.names_from_contacts);
        if let Some((revision, contacts, names)) = self.member_names.get(&chat.id)
            && (*revision, *contacts) == key
        {
            return names.clone();
        }
        if self
            .member_names
            .values()
            .any(|(revision, contacts, _)| (*revision, *contacts) != key)
        {
            self.member_names.clear();
        }
        let names = std::sync::Arc::new(MemberNames {
            list: self.participant_list(chat),
            subtitle: self.participant_names(chat),
        });
        self.member_names
            .insert(chat.id.clone(), (key.0, key.1, names.clone()));
        names
    }

    /// Marks resolved names stale. Events and applied actions call this; so
    /// must anything else that edits contacts, chats or `me` between frames.
    pub fn invalidate_names(&mut self) {
        self.names_revision = self.names_revision.wrapping_add(1);
        self.search_results = None;
    }

    pub fn participant_names(&self, chat: &Chat) -> String {
        let me = self.me.as_deref();
        let mut names = Vec::new();
        let mut numbers = Vec::new();
        for id in chat
            .participants
            .iter()
            .filter(|id| Some(id.as_str()) != me)
        {
            let name = self.display_name(id);
            if name.starts_with('+') || name == "Unknown" {
                numbers.push(name);
            } else {
                let name = name.trim_start_matches('~');
                names.push(name.split_whitespace().next().unwrap_or(name).to_owned());
            }
        }
        names.sort_by_cached_key(|name| name.to_lowercase());
        names.dedup();
        numbers.sort();
        numbers.dedup();
        names.extend(numbers);
        if chat.participants.iter().any(|id| Some(id.as_str()) == me) {
            names.push("You".to_owned());
        }
        names.join(", ")
    }

    /// Search runs once per query or state change. Message hits arrive
    /// independently and are indexed directly by the sidebar.
    pub(crate) fn sidebar_results(&mut self) -> std::sync::Arc<SearchResults> {
        if let Some(results) = &self.search_results
            && results.query == self.search
        {
            return results.clone();
        }
        let results = std::sync::Arc::new(SearchResults {
            query: self.search.clone(),
            chats: self.visible_chat_indices(),
            contacts: self
                .matching_contacts()
                .iter()
                .map(|c| c.id.clone())
                .collect(),
        });
        self.search_results = Some(results.clone());
        results
    }

    /// Visible chats filtered by search and archive state, with pinned first.
    pub fn visible_chats(&self) -> Vec<&Chat> {
        self.visible_chat_indices()
            .into_iter()
            .map(|index| &self.chats[index])
            .collect()
    }

    /// Indices into `chats` in display order. Only valid until the next state
    /// update; views apply actions after drawing and clone only the rows needed.
    pub fn visible_chat_indices(&self) -> Vec<usize> {
        let needle = self.search.trim().to_lowercase();
        let mut chats: Vec<usize> = self
            .chats
            .iter()
            .enumerate()
            .filter(|(_, chat)| chat.archived == self.show_archived || !needle.is_empty())
            .filter(|(_, chat)| {
                needle.is_empty()
                    || chat.name.to_lowercase().contains(&needle)
                    || self.own_chat_matches(chat, &needle)
                    || chat.phone().is_some_and(|phone| phone.contains(&needle))
                    || chat
                        .last
                        .as_ref()
                        .is_some_and(|last| last.summary.to_lowercase().contains(&needle))
            })
            .map(|(index, _)| index)
            .collect();
        chats.sort_by(|a, b| {
            let (a, b) = (&self.chats[*a], &self.chats[*b]);
            b.pinned
                .cmp(&a.pinned)
                .then(b.last_activity.cmp(&a.last_activity))
        });
        chats
    }

    /// Our own chat is titled "You"; searching "me" or our name finds it too.
    fn own_chat_matches(&self, chat: &Chat, needle: &str) -> bool {
        self.me.as_deref() == Some(chat.id.as_str())
            && std::iter::once("me")
                .chain(self.me_name.as_deref())
                .any(|name| name.to_lowercase().contains(needle))
    }

    /// Matching individual contacts without an existing chat, sorted by name.
    pub fn matching_contacts(&self) -> Vec<&Contact> {
        let needle = self.search.trim().to_lowercase();
        if needle.is_empty() {
            return Vec::new();
        }
        let chat_ids: std::collections::HashSet<&str> =
            self.chats.iter().map(|chat| chat.id.as_str()).collect();
        let mut contacts: Vec<&Contact> = self
            .contacts
            .values()
            .filter(|contact| crate::model::phone_of(&contact.id).is_some())
            .filter(|contact| self.me.as_deref() != Some(contact.id.as_str()))
            .filter(|contact| {
                contact
                    .display_name()
                    .is_some_and(|name| name.to_lowercase().contains(&needle))
                    || contact
                        .id
                        .split('@')
                        .next()
                        .is_some_and(|phone| phone.contains(&needle))
            })
            .filter(|contact| !chat_ids.contains(contact.id.as_str()))
            .collect();
        contacts.sort_by_cached_key(|contact| {
            contact.display_name().unwrap_or(&contact.id).to_lowercase()
        });
        contacts.truncate(15);
        contacts
    }

    pub fn archived_count(&self) -> usize {
        self.chats.iter().filter(|chat| chat.archived).count()
    }

    /// Returns or requests a cached profile picture.
    fn cached_avatar(&self, id: &str) -> Option<PathBuf> {
        let path = self.dirs.avatar_file(id, false);
        path.metadata()
            .ok()
            .filter(|metadata| metadata.len() > 0)
            .map(|_| path)
    }

    /// Registers an existing profile picture, used by demo data.
    pub fn adopt_avatar(&mut self, id: &str, path: PathBuf) {
        self.avatars.insert(id.to_owned(), Some(path));
    }

    pub fn avatar(&mut self, id: &str) -> Option<PathBuf> {
        if let Some(known) = self.avatars.get(id) {
            return known.clone();
        }
        if self.avatar_requests.insert(id.to_owned()) {
            self.backend.send(Command::FetchAvatar {
                id: id.to_owned(),
                full: false,
            });
        }
        None
    }

    /// Returns or requests a full-size profile picture.
    pub fn avatar_full(&mut self, id: &str) -> Option<PathBuf> {
        if let Some(known) = self.avatars_full.get(id) {
            return known.clone();
        }
        if self.avatar_full_requests.insert(id.to_owned()) {
            self.backend.send(Command::FetchAvatar {
                id: id.to_owned(),
                full: true,
            });
        }
        None
    }

    /// Whether an outgoing message is still editable.
    pub fn can_edit(&self, message: &Message) -> bool {
        message.from_me
            && matches!(message.content, Content::Text { .. })
            && crate::util::now() - message.timestamp <= EDIT_WINDOW.as_secs() as i64
    }

    /// Whether an outgoing message can still be revoked for everyone.
    pub fn can_revoke(&self, message: &Message) -> bool {
        message.from_me
            && !matches!(message.content, Content::Revoked)
            && crate::util::now() - message.timestamp <= REVOKE_WINDOW.as_secs() as i64
    }

    /// Active typers in a chat as id and display name.
    pub fn typing_in(&self, chat: &str) -> Vec<(String, String)> {
        self.typing
            .get(chat)
            .map(|typers| {
                typers
                    .iter()
                    .map(|(sender, _)| (sender.clone(), self.display_name(sender)))
                    .collect()
            })
            .unwrap_or_default()
    }

    fn handle_events(&mut self) {
        for event in self.backend.poll() {
            self.conversations_dirty = true;
            self.invalidate_names();
            match event {
                Event::Link(status) => self.handle_link(status),
                Event::Me { id, name, about } => {
                    // Sent on every reconnect; only a new id or name changes rows.
                    if self.me.as_deref() != Some(id.as_str()) || self.me_name != name {
                        self.invalidate_message_layouts();
                    }
                    self.me = Some(id);
                    self.me_name = name;
                    self.me_about = about;
                }
                Event::Chats(mut chats) => {
                    // A snapshot read before EnsureChat ran lacks a chat just
                    // started here; the archive never drops one except by merging.
                    let started: Vec<Chat> = self
                        .chats
                        .iter()
                        .filter(|known| {
                            known.started_here
                                && !self.chat_aliases.contains_key(&known.id)
                                && !chats.iter().any(|chat| chat.id == known.id)
                        })
                        .cloned()
                        .collect();
                    chats.extend(started);
                    // Rows read only chat names; an unchanged snapshot keeps
                    // every settled row height.
                    let known: HashMap<&str, &str> = self
                        .chats
                        .iter()
                        .map(|chat| (chat.id.as_str(), chat.name.as_str()))
                        .collect();
                    if chats.len() != known.len()
                        || chats
                            .iter()
                            .any(|chat| known.get(chat.id.as_str()) != Some(&chat.name.as_str()))
                    {
                        self.invalidate_message_layouts();
                    }
                    for chat in &chats {
                        if chat.unread == 0 {
                            self.notifications.clear(&chat.id);
                        }
                    }
                    self.chats = chats;
                    if let Some(open) = self.open_chat.clone() {
                        if self.chat(&open).is_none() {
                            self.close_open_chat();
                        } else {
                            // Show archived messages immediately, including offline.
                            self.ensure_loaded(&open);
                        }
                    }
                }
                Event::ChatUpdated(chat) => self.handle_chat_updated(*chat),
                Event::Messages {
                    chat,
                    messages,
                    older,
                    complete,
                    requested,
                } => {
                    if !requested && self.chat_search.chat.as_ref() == Some(&chat) {
                        self.chat_search.refresh();
                    }
                    // Every row is already durable in SQLite. Do not recreate
                    // an evicted/unopened history for a background update.
                    let Some(conversation) =
                        self.conversations.get_mut(&chat).filter(|conversation| {
                            conversation.requested
                                || self.open_chat.as_deref() == Some(chat.as_str())
                        })
                    else {
                        continue;
                    };
                    let was_empty = conversation.messages.is_empty();
                    if older && !messages.is_empty() {
                        conversation.phone_delivered = true;
                    }
                    let replaced = requested
                        && !older
                        && std::mem::take(&mut conversation.replace_on_first_page);
                    if replaced {
                        // The composer's reply or edit target stays loaded.
                        let open = self.open_chat.as_deref() == Some(chat.as_str());
                        let targets = [&self.reply_to, &self.editing];
                        conversation.drop_rows_before(
                            messages.first().map(|m| m.timestamp),
                            |message| {
                                open && targets.iter().any(|t| t.as_deref() == Some(&message.id))
                            },
                        );
                    }
                    let page_start = messages.first().map(|m| (m.timestamp, m.id.clone()));
                    if replaced {
                        // A kept row older than the page starts a gap fill.
                        conversation.fill_gap_to = conversation
                            .messages
                            .first()
                            .filter(|kept| {
                                page_start
                                    .as_ref()
                                    .is_some_and(|start| kept.timestamp < start.0)
                            })
                            .map(|kept| kept.id.clone());
                    }
                    let loaded = conversation.messages.len();
                    conversation.merge(messages, older);
                    let grew = conversation.messages.len() > loaded;
                    if requested && !older {
                        conversation.loading_initial = false;
                        conversation.complete = complete;
                    } else if older {
                        conversation.loading_older = false;
                        conversation.complete = complete;
                    } else if was_empty {
                        conversation.complete = complete;
                    }
                    // Load the archive rows between a kept row and the page that
                    // replaced the window. Each chunk adjoins the loaded rows and
                    // must add some, so this ends at the kept row.
                    if (replaced || (older && requested))
                        && let Some(target) = conversation.fill_gap_to.clone()
                    {
                        let reached = conversation
                            .message(&target)
                            .zip(page_start.as_ref())
                            .is_none_or(|(kept, start)| kept.timestamp >= start.0);
                        if reached || !(replaced || grew) {
                            conversation.fill_gap_to = None;
                        } else if let Some(before) = page_start.clone() {
                            conversation.loading_older = true;
                            self.backend.send(Command::LoadUntil {
                                chat: chat.clone(),
                                id: target,
                                before,
                            });
                        }
                    }
                    // Request phone history when sync created a chat without messages.
                    let bare = !older && complete && conversation.messages.is_empty();
                    if self.open_chat.as_deref() == Some(chat.as_str()) {
                        if !older && (self.at_bottom || was_empty) {
                            self.scroll_to_bottom = true;
                        }
                        if bare {
                            self.fetch_older(&chat);
                        }
                        // After the first page, load toward a pending search anchor.
                        // A target further back than one chunk arrives over
                        // several contiguous chunks; each must add rows, so the
                        // chain ends at the target or the archive's start.
                        if (!older || (requested && grew))
                            && let Some(anchor) = self.scroll_anchor.clone()
                            && let Some(conversation) = self.conversations.get_mut(&chat)
                            && conversation.message(&anchor).is_none()
                            && !(older && conversation.complete)
                            && !conversation.loading_older
                            && let Some(oldest) = conversation.messages.first()
                        {
                            conversation.loading_older = true;
                            self.backend.send(Command::LoadUntil {
                                chat,
                                id: anchor,
                                before: (oldest.timestamp, oldest.id.clone()),
                            });
                        }
                    }
                }
                Event::WindowAround { .. } | Event::NewerMessages { .. } => {} // Only requested by the iPhone window.
                Event::ChatLoadFailed {
                    chat,
                    initial,
                    error,
                } => {
                    if let Some(conversation) = self.conversations.get_mut(&chat) {
                        if initial {
                            conversation.loading_initial = false;
                            conversation.requested = false;
                        } else {
                            conversation.loading_older = false;
                            conversation.fill_gap_to = None;
                        }
                    }
                    self.toast_error(error);
                }
                Event::SearchHits { query, messages } => {
                    if query == self.search.trim() {
                        self.search_hits = messages;
                    }
                }
                Event::ChatSearchHits {
                    chat,
                    request,
                    result,
                    truncated,
                } => {
                    self.chat_search.accept(&chat, request, result, truncated);
                }
                Event::Incoming { chat, message } => self.maybe_notify(&chat, &message),
                Event::CaughtUp => {}
                Event::Picked { chat, paths } => {
                    if self.open_chat.as_deref() == Some(chat.as_str()) {
                        self.stage_files(paths);
                    }
                }
                Event::MessageUpdated(message) => {
                    let message = *message;
                    if self.chat_search.chat.as_ref() == Some(&message.chat) {
                        // Receipts, reactions and downloads do not change what
                        // the search matches.
                        let searchable = |known: &Message| {
                            let mut content = known.content.clone();
                            if let (Some(media), Some(update)) =
                                (content.media_mut(), message.content.media())
                            {
                                media.state = update.state.clone();
                                media.path = update.path.clone();
                            }
                            content != message.content || known.timestamp != message.timestamp
                        };
                        let changed = match self
                            .conversations
                            .get(&message.chat)
                            .and_then(|conversation| conversation.message(&message.id))
                        {
                            Some(known) => searchable(known),
                            None => self
                                .chat_search
                                .hits
                                .iter()
                                .find(|hit| hit.id == message.id)
                                .is_none_or(searchable),
                        };
                        if changed {
                            self.chat_search.refresh();
                        }
                    }
                    if let Some(conversation) = self.conversations.get_mut(&message.chat)
                        && let Some(existing) = conversation.message_mut(&message.id)
                    {
                        let state = existing.content.media().map(|media| media.state.clone());
                        *existing = message;
                        if let (Some(state), Some(media)) = (state, existing.content.media_mut()) {
                            media.state = state;
                        }
                    }
                }
                Event::Contacts(contacts) => {
                    if contacts
                        .iter()
                        .any(|contact| self.contacts.get(&contact.id) != Some(contact))
                    {
                        self.invalidate_message_layouts();
                    }
                    for contact in contacts {
                        self.contacts.insert(contact.id.clone(), contact);
                    }
                }
                Event::ChatMerged { from, into } => self.merge_chat_identity(from, into),
                Event::Typing {
                    chat,
                    sender,
                    composing,
                } => {
                    let typers = self.typing.entry(chat).or_default();
                    typers.retain(|(who, _)| *who != sender);
                    if composing {
                        typers.push((sender, Instant::now()));
                    }
                }
                Event::Presence {
                    id,
                    online,
                    last_seen,
                } => {
                    self.presence.insert(id, Presence { online, last_seen });
                }
                Event::Avatar { id, full, path } => {
                    let previous = if full {
                        self.avatar_full_requests.remove(&id);
                        self.avatars_full.insert(id, path)
                    } else {
                        self.avatar_requests.remove(&id);
                        self.avatars.insert(id, path)
                    };
                    // Pictures are rewritten in place: a refresh, a change or a
                    // removal must not leave egui's decoded old image behind.
                    if let Some(Some(old)) = previous {
                        self.actions.push(Action::ForgetAvatar(old));
                    }
                }
                // Native iPhone upload tracking uses its own session/container.
                Event::Attachment { .. } => {}
                Event::Gifs { query, results } => {
                    if query == self.gif_query {
                        self.gif_pending = false;
                        match results {
                            Ok(results) => {
                                self.gif_results = results;
                                self.gif_error = None;
                            }
                            Err(error) => {
                                self.gif_results.clear();
                                self.gif_error = Some(error);
                            }
                        }
                    }
                }
                Event::Stickers {
                    saved,
                    packs,
                    recent,
                } => {
                    self.stickers_saved = saved;
                    self.sticker_packs = packs;
                    self.stickers = recent;
                    self.stickers_pending = false;
                }
                Event::MessageDeleted { chat, id } => {
                    if self.chat_search.chat.as_ref() == Some(&chat) {
                        self.chat_search.refresh();
                    }
                    if let Some(conversation) = self.conversations.get_mut(&chat) {
                        conversation.invalidate_row(&id);
                        conversation.messages.retain(|message| message.id != id);
                    }
                    if self.editing.as_deref() == Some(id.as_str()) {
                        self.editing = None;
                        self.composer.clear();
                    }
                }
                Event::Media {
                    chat,
                    message,
                    result,
                } => {
                    if let Ok(path) = &result {
                        self.actions.push(Action::RefreshVideoPoster(path.clone()));
                    }
                    self.handle_media(&chat, &message, result);
                }
                Event::Syncing(syncing) => {
                    if self.syncing && !syncing {
                        self.toast("History loaded");
                    }
                    self.syncing = syncing;
                    if !syncing {
                        self.sync_percent = None;
                    }
                }
                Event::SyncProgress(percent) => self.sync_percent = Some(percent),
                Event::OlderFetched { chat, more } => {
                    let conversation = self.conversations.entry(chat).or_default();
                    conversation.fetching_phone = false;
                    conversation.phone_exhausted = !more;
                    conversation.phone_answered = Some(Instant::now());
                    if conversation.phone_delivered {
                        conversation.phone_misses = 0;
                    } else {
                        conversation.phone_misses = (conversation.phone_misses + 1).min(7);
                    }
                    conversation.phone_delivered = false;
                    // Page the archive again after phone history arrives.
                    conversation.complete = false;
                }
                Event::ReceiptsPrivacy { disabled } => self.account_receipts_off = disabled,
                Event::ContactReady { id, name } => {
                    self.new_contact_pending = false;
                    if self.dialog == Some(Dialog::NewContact) {
                        self.dialog = None;
                    }
                    let name = name
                        .filter(|name| !name.is_empty())
                        .unwrap_or_else(|| crate::util::phone(&id));
                    self.actions.push(Action::StartChat { id, name });
                }
                Event::Info(message) => self.toast(message),
                Event::TikTok {
                    link,
                    video,
                    result,
                } => {
                    // A details-only answer must not end a video download in flight.
                    let superseded = !video
                        && matches!(
                            self.tiktok.get(&link),
                            Some(crate::tiktok::Load::Fetching { video: true, .. })
                        )
                        && result.as_ref().map_or(true, |clip| clip.video.is_none());
                    if !superseded {
                        let load = match result {
                            Ok(clip) => crate::tiktok::Load::Ready(clip),
                            Err(error) => crate::tiktok::Load::Failed(error),
                        };
                        self.tiktok.insert(link, load);
                    }
                }
                Event::UpdateAvailable { version, url } => {
                    let notice = crate::updates::Release { version, url };
                    if self.update.as_ref() != Some(&notice) {
                        self.toast(format!("Whatsapp {} is available", notice.version));
                    }
                    self.update = Some(notice);
                }
                Event::ContactFailed(message) => {
                    self.new_contact_pending = false;
                    self.toast_error(message);
                }
                Event::StickerImportFinished { error } => {
                    self.sticker_import_pending = false;
                    if let Some(error) = error {
                        self.toast_error(error);
                    }
                }
                Event::Error(message) => self.toast_error(message),
            }
        }
    }

    fn handle_link(&mut self, status: LinkStatus) {
        match &status {
            LinkStatus::Connected => {
                if matches!(self.link, LinkStatus::Disconnected { .. }) {
                    self.toast("Back online");
                }
                self.dialog = match self.dialog.take() {
                    Some(Dialog::PairWithPhone) => None,
                    other => other,
                };
                if let Some(open) = self.open_chat.clone() {
                    self.ensure_loaded(&open);
                }
            }
            LinkStatus::LoggedOut => {
                // Unlinking explains itself; drop staged work without a second toast.
                self.pending.clear();
                self.recording = None;
                // Also ends typing state, which would otherwise keep a 1 Hz repaint.
                self.close_open_chat();
                // Drafts belong to the unlinked account.
                self.drafts.clear();
                self.draft_mentions.clear();
                self.composer_mentions.clear();
                self.image_preview = None;
                self.notifications.clear_all();
                self.chats.clear();
                self.conversations.clear();
                self.contacts.clear();
                self.chat_aliases.clear();
                self.avatars.clear();
                self.toast_error("This device was unlinked from your phone");
            }
            LinkStatus::Failed(message) => self.toast_error(message.clone()),
            _ => {}
        }
        self.link = status;
    }

    fn invalidate_message_layouts(&mut self) {
        self.conversations_dirty = true;
        self.invalidate_names();
        for conversation in self.conversations.values_mut() {
            conversation.row_heights.clear();
            conversation.cached_bytes = None;
        }
    }

    fn handle_chat_updated(&mut self, chat: Chat) {
        if self
            .chat(&chat.id)
            .is_none_or(|known| known.name != chat.name)
        {
            self.invalidate_message_layouts();
        }
        let is_open =
            self.open_chat.as_deref() == Some(chat.id.as_str()) && self.page == Page::Chats;
        let mut chat = chat;
        if chat.unread == 0 {
            self.notifications.clear(&chat.id);
        }
        if is_open && chat.unread > 0 && self.window_focused && !self.window_hidden {
            chat.unread = 0;
            self.mark_read(&chat.id);
        }
        match self.chats.iter_mut().find(|known| known.id == chat.id) {
            Some(existing) => {
                // History sync found earlier messages on the phone after all.
                if existing.started_here
                    && !chat.started_here
                    && let Some(conversation) = self.conversations.get_mut(&chat.id)
                {
                    conversation.phone_exhausted = false;
                }
                *existing = chat;
            }
            None => self.chats.push(chat),
        }
        self.chats
            .sort_by_key(|chat| std::cmp::Reverse(chat.last_activity));
    }

    fn handle_media(&mut self, chat: &str, id: &str, result: Result<PathBuf, String>) {
        let Some(message) = self
            .conversations
            .get_mut(chat)
            .and_then(|conversation| conversation.message_mut(id))
        else {
            return;
        };
        let Some(media) = message.content.media_mut() else {
            return;
        };
        match result {
            Ok(path) => {
                media.path = Some(path);
                media.state = MediaState::Idle;
            }
            Err(error) => {
                // The worker already turned expired-media failures into the
                // notice; the text is never classified here.
                log::warn!("download failed: {error}");
                media.state = MediaState::Failed(error);
            }
        }
    }

    fn ensure_loaded(&mut self, chat: &str) {
        self.conversations_dirty = true;
        let conversation = self.conversations.entry(chat.to_owned()).or_default();
        conversation.last_viewed = Some(Instant::now());
        // The next view can add layout allocations even without message edits.
        conversation.cached_bytes = None;
        if !conversation.requested {
            conversation.requested = true;
            conversation.loading_initial = true;
            self.backend.send(Command::LoadChat {
                chat: chat.to_owned(),
                before: None,
            });
        }
    }

    pub fn load_older(&mut self, chat: &str) {
        let Some(conversation) = self.conversations.get_mut(chat) else {
            return;
        };
        if conversation.loading_older {
            return;
        }
        if conversation.messages.is_empty() {
            if conversation.complete {
                // The first try may have been offline or in the cooldown.
                self.fetch_older(chat);
            } else if conversation.requested && !conversation.loading_initial {
                // Phone history may have been archived since the empty page.
                conversation.loading_initial = true;
                self.backend.send(Command::LoadChat {
                    chat: chat.to_owned(),
                    before: None,
                });
            }
            return;
        }
        let Some(oldest) = conversation.messages.first() else {
            return;
        };
        if conversation.complete {
            self.fetch_older(chat);
            return;
        }
        conversation.loading_older = true;
        let before = (oldest.timestamp, oldest.id.clone());
        self.scroll_anchor = Some(oldest.id.clone());
        self.backend.send(Command::LoadChat {
            chat: chat.to_owned(),
            before: Some(before),
        });
    }

    /// Requests older phone history when available and outside the cooldown.
    pub fn fetch_older(&mut self, chat: &str) {
        let started_here = self.chat(chat).is_some_and(|known| known.started_here);
        let Some(conversation) = self.conversations.get_mut(chat) else {
            return;
        };
        if conversation.fetching_phone || conversation.phone_exhausted {
            return;
        }
        // Neither the archive nor history sync had this chat before it was
        // started here, so the phone has nothing older. It does not answer
        // such a request; asking would show a loading banner until timeout.
        if started_here {
            conversation.phone_exhausted = true;
            return;
        }
        // Back off after empty responses. Only a connected phone can answer.
        if !matches!(self.link, LinkStatus::Connected) {
            return;
        }
        let cooldown =
            (PHONE_COOLDOWN * 2u32.pow(conversation.phone_misses)).min(Duration::from_secs(600));
        if conversation
            .phone_answered
            .is_some_and(|answered| answered.elapsed() < cooldown)
        {
            return;
        }
        conversation.fetching_phone = true;
        self.scroll_anchor = conversation
            .messages
            .first()
            .map(|oldest| oldest.id.clone());
        self.backend.send(Command::FetchOlder(chat.to_owned()));
    }

    fn mark_read(&mut self, chat: &str) {
        self.notifications.clear(chat);
        if let Some(known) = self.chat_mut(chat) {
            known.unread = 0;
        }
        // Clear local unread state regardless of receipt settings.
        self.backend.send(Command::MarkRead {
            chat: chat.to_owned(),
            receipts: self.settings.send_read_receipts,
        });
    }

    fn open_chat(&mut self, id: ChatId) {
        let id = self.chat_aliases.get(&id).cloned().unwrap_or(id);
        if self.open_chat.as_deref() != Some(id.as_str()) {
            self.stop_video();
            self.chat_search.close();
            // An anchor names a message of the previous chat.
            self.scroll_anchor = None;
            if let Some(previous) = self.open_chat.take() {
                if let Some(conversation) = self.conversations.get_mut(&previous) {
                    // Its view may have added row measurements since the last visit.
                    conversation.cached_bytes = None;
                }
                let draft = std::mem::take(&mut self.composer);
                // Discard an unfinished edit instead of keeping it as a draft.
                if self.editing.take().is_some() || draft.trim().is_empty() {
                    self.drafts.remove(&previous);
                    self.draft_mentions.remove(&previous);
                    self.composer_mentions.clear();
                } else {
                    self.drafts.insert(previous.clone(), draft);
                    self.draft_mentions.insert(
                        previous.clone(),
                        std::mem::take(&mut self.composer_mentions),
                    );
                }
                self.stop_composing(&previous);
            }
            self.composer = self.drafts.remove(&id).unwrap_or_default();
            self.composer_mentions = self.draft_mentions.remove(&id).unwrap_or_default();
            self.reply_to = None;
            self.editing = None;
            self.discard_staged();
        }
        self.emoji_start = None;
        self.mention_start = None;
        self.open_chat = Some(id.clone());
        self.page = Page::Chats;
        self.scroll_to_bottom = true;
        self.at_bottom = true;
        self.focus_composer = true;
        self.ensure_loaded(&id);
        if self
            .conversations
            .get(&id)
            .is_some_and(|conversation| conversation.complete && conversation.messages.is_empty())
        {
            self.fetch_older(&id);
        }
        if self.chat(&id).is_some_and(|chat| chat.unread > 0) {
            self.mark_read(&id);
        }
        if self.settings.last_chat.as_deref() != Some(id.as_str()) {
            self.settings.last_chat = Some(id);
            self.mark_settings_dirty();
        }
    }

    /// Closes the open chat, keeping its draft and ending typing state.
    /// Staged attachments and a live recording belong to the open chat only.
    fn discard_staged(&mut self) {
        let had = !self.pending.is_empty() || self.recording.is_some();
        self.pending.clear();
        // Dropping the recorder stops the microphone, as CancelRecording does.
        self.recording = None;
        if had {
            self.toast("Unsent attachments discarded");
        }
    }

    fn close_open_chat(&mut self) {
        self.stop_video();
        self.chat_search.close();
        self.discard_staged();
        if let Some(chat) = self.open_chat.take() {
            self.stop_composing(&chat);
            let draft = std::mem::take(&mut self.composer);
            if self.editing.take().is_none() && !draft.trim().is_empty() {
                self.drafts.insert(chat.clone(), draft);
                self.draft_mentions
                    .insert(chat, std::mem::take(&mut self.composer_mentions));
            } else {
                self.composer_mentions.clear();
            }
        }
        self.reply_to = None;
        self.emoji_start = None;
        self.mention_start = None;
        self.scroll_anchor = None;
    }

    /// Returns keyboard focus to the open conversation when no search or
    /// overlay is active.
    fn refocus_composer(&mut self, ctx: &egui::Context) {
        let search_focused = ctx.memory(|memory| memory.has_focus(egui::Id::new("chat-search")));
        if self.page == Page::Chats
            && self.dialog.is_none()
            && self.picker.is_none()
            && self.recording.is_none()
            && self.open_chat.is_some()
            && self.image_preview.is_none()
            && self.video_preview.is_none()
            && self.chat_search.chat.is_none()
            && self.search.trim().is_empty()
            && !self.focus_search
            && !search_focused
        {
            self.focus_composer = true;
        }
    }

    /// Updates typing state after composer changes.
    pub fn note_keystroke(&mut self) {
        self.last_keystroke = Some(Instant::now());
        if !self.composing
            && self.settings.send_typing
            && let Some(chat) = self.open_chat.clone()
        {
            self.composing = true;
            self.backend.send(Command::Composing {
                chat,
                composing: true,
            });
        }
    }

    fn stop_composing(&mut self, chat: &str) {
        if self.composing {
            self.composing = false;
            self.backend.send(Command::Composing {
                chat: chat.to_owned(),
                composing: false,
            });
        }
        self.last_keystroke = None;
    }

    /// Sending while reading history keeps the reader's position.
    fn follow_outgoing(&mut self) {
        if self.at_bottom {
            self.scroll_to_bottom = true;
        }
    }

    /// Active composer text and saved drafts share the sidebar preview.
    pub fn draft_for(&self, chat: &str) -> Option<&str> {
        let draft = if self.open_chat.as_deref() == Some(chat) && self.editing.is_none() {
            Some(self.composer.as_str())
        } else {
            self.drafts.get(chat).map(String::as_str)
        };
        draft.map(str::trim).filter(|text| !text.is_empty())
    }

    pub fn scroll_from_trackpad(&self) -> bool {
        self.scroll_from_trackpad
    }

    fn send_text(&mut self, chat: ChatId, text: String, quoting: Option<String>) {
        let text = text.trim().to_owned();
        if text.is_empty() {
            return;
        }
        let (text, mentions) = self.encode_composer_mentions(&chat, text);
        self.emoji_start = None;
        self.mention_start = None;
        self.stop_composing(&chat);
        if let Some(id) = self.editing.take() {
            if let Some(message) = self
                .conversations
                .get_mut(&chat)
                .and_then(|conversation| conversation.message_mut(&id))
            {
                message.content = Content::text(text.clone());
                message.edited = true;
                message.mentions = mention_refs(&mentions);
            }
            self.backend.send(Command::EditText {
                chat,
                id,
                text,
                mentions,
            });
            return;
        }
        self.backend.send(Command::SendText {
            chat,
            text,
            quoting,
            mentions,
        });
        self.follow_outgoing();
    }

    /// Replaces selected display-name mentions with WhatsApp's `@user`
    /// tokens and returns the JIDs for message context.
    fn encode_composer_mentions(&mut self, chat: &str, mut text: String) -> (String, Vec<String>) {
        let participants = self
            .chat(chat)
            .map(|chat| chat.participants.clone())
            .unwrap_or_default();
        let selected = std::mem::take(&mut self.composer_mentions);
        let mut mentions = Vec::new();
        for mention in selected {
            if !participants.iter().any(|id| id == &mention.id) {
                continue;
            }
            let Some(user) = mention.id.split('@').next().filter(|user| !user.is_empty()) else {
                continue;
            };
            let shown = format!("@{}", mention.name);
            if let Some(at) = find_named_mention(&text, &shown) {
                text.replace_range(at..at + shown.len(), &format!("@{user}"));
                if !mentions.iter().any(|id| id == &mention.id) {
                    mentions.push(mention.id);
                }
            }
        }
        // Preserve mentions in an edited draft that already contains wire
        // tokens, even when it did not originate in this composer session.
        for id in participants {
            let Some(user) = id.split('@').next().filter(|user| !user.is_empty()) else {
                continue;
            };
            if contains_mention_token(&text, user) && !mentions.iter().any(|known| known == &id) {
                mentions.push(id);
            }
        }
        (text, mentions)
    }

    /// Adds files to the open chat's composer.
    fn stage_files(&mut self, paths: Vec<PathBuf>) {
        if self.open_chat.is_none() {
            self.toast_error("Open a chat first");
            return;
        }
        // Refuse rather than cancel, so the half-edited text is kept.
        if self.editing.is_some() {
            self.toast_error("Finish editing before adding attachments");
            return;
        }
        // Attachments cannot carry a quote, so drop the reply strip rather than
        // send an unquoted file under it.
        self.reply_to = None;
        for path in paths {
            self.pending.push(Pending::File(path));
        }
        self.focus_composer = true;
    }

    /// Sends pending files, attaching the caption to the first.
    fn send_pending(&mut self, chat: ChatId, caption: String) {
        let caption = caption.trim().to_owned();
        let (caption, mentions) = self.encode_composer_mentions(&chat, caption);
        let caption = Some(caption).filter(|text| !text.is_empty());
        let mut caption = caption;
        let mut mentions = mentions;
        self.emoji_start = None;
        self.mention_start = None;
        let mut files = Vec::new();
        for item in std::mem::take(&mut self.pending) {
            match item {
                Pending::Picture {
                    width,
                    height,
                    rgba,
                    source,
                    ..
                } => {
                    self.backend.send(Command::SendImage {
                        chat: chat.clone(),
                        width: width as u32,
                        height: height as u32,
                        rgba: std::sync::Arc::try_unwrap(rgba).unwrap_or_else(|arc| (*arc).clone()),
                        source,
                        caption: caption.take(),
                        mentions: std::mem::take(&mut mentions),
                    });
                }
                Pending::File(path) => files.push(path),
            }
        }
        if !files.is_empty() {
            self.backend.send(Command::SendFiles {
                chat,
                paths: files,
                caption: caption.take(),
                mentions,
            });
        }
        self.reply_to = None;
        self.follow_outgoing();
    }

    fn pump_search(&mut self, now: Instant, ctx: &egui::Context) {
        self.pump_chat_search(now, ctx);
        if let Some(due) = self.search_due {
            if now >= due {
                self.search_due = None;
                let query = self.search.trim().to_owned();
                if !query.is_empty() {
                    self.backend.send(Command::SearchMessages { query });
                }
            } else {
                ctx.request_repaint_after(due - now);
            }
        }
    }

    fn tick(&mut self, ctx: &egui::Context) {
        if let Some(result) = self.image_copy.as_ref().and_then(|job| job.try_recv().ok()) {
            self.image_copy = None;
            match result {
                Ok(image) => {
                    ctx.copy_image(image);
                    self.toast("Image copied");
                }
                Err(error) => self.toast_error(error),
            }
        }
        let now = Instant::now();
        self.pump_search(now, ctx);
        if self.composing
            && let Some(last) = self.last_keystroke
            && now.duration_since(last) > COMPOSING_TIMEOUT
            && let Some(chat) = self.open_chat.clone()
        {
            self.stop_composing(&chat);
        }
        for typers in self.typing.values_mut() {
            typers.retain(|(_, since)| now.duration_since(*since) < TYPING_TIMEOUT);
        }
        self.typing.retain(|_, typers| !typers.is_empty());
        self.toasts
            .retain(|toast| toast.created.elapsed() < Duration::from_millis(3200));
        if self.settings.check_for_updates
            && !self.backend.is_offline()
            && self
                .last_update_check
                .is_none_or(|at| at.elapsed() >= crate::updates::CHECK_INTERVAL)
        {
            self.last_update_check = Some(now);
            self.backend.send(Command::CheckForUpdates);
        }
        if self.settings_dirty && self.last_settings_save.elapsed() > Duration::from_secs(2) {
            self.save_settings();
        }
        if !self.typing.is_empty() || self.composing {
            ctx.request_repaint_after(Duration::from_secs(1));
        }
    }

    pub fn mark_settings_dirty(&mut self) {
        self.settings_dirty = true;
    }

    fn save_settings(&mut self) {
        self.settings_dirty = false;
        self.last_settings_save = Instant::now();
        if let Err(error) = self.settings.save(&self.dirs.settings_file()) {
            log::warn!("could not save settings: {error}");
        }
    }

    fn apply_theme(&mut self, ctx: &egui::Context) {
        let dark = match self.settings.theme {
            ThemeChoice::Dark => true,
            ThemeChoice::Light => false,
            ThemeChoice::System => ctx
                .input(|input| input.raw.system_theme)
                .is_none_or(|theme| theme == egui::Theme::Dark),
        };
        if self.applied_dark != Some(dark) {
            self.palette = if dark {
                Palette::dark()
            } else {
                Palette::light()
            };
            crate::theme::apply(ctx, &self.palette);
            self.applied_dark = Some(dark);
        }
        if !self.zoom_applied {
            ctx.set_zoom_factor(self.settings.zoom);
            self.zoom_applied = true;
        }
    }

    fn apply_actions(&mut self, ctx: &egui::Context) {
        let mut actions = std::mem::take(&mut self.actions);
        self.conversations_dirty |= !actions.is_empty();
        // Any action may rename someone (a started chat, a settings toggle).
        let applied = !actions.is_empty();
        while !actions.is_empty() {
            for action in actions.drain(..) {
                self.apply(action, ctx);
            }
            actions = std::mem::take(&mut self.actions);
        }
        if applied {
            self.invalidate_names();
        }
        self.trim_conversations(ctx);
    }

    fn apply(&mut self, action: Action, ctx: &egui::Context) {
        match action {
            Action::Open(page) => {
                let opens_chats = page == Page::Chats;
                if !opens_chats {
                    self.stop_video();
                }
                self.page = page;
                self.dialog = None;
                self.emoji_start = None;
                self.mention_start = None;
                if opens_chats {
                    self.refocus_composer(ctx);
                }
            }
            Action::OpenChat(id) => self.open_chat(id),
            Action::StartChat { id, name } => {
                let id = self.chat_aliases.get(&id).cloned().unwrap_or(id);
                if self.chat(&id).is_none() {
                    // The worker stores the same mark, so it survives restarts.
                    let mut chat = Chat::new(id.clone(), name.clone());
                    chat.started_here = true;
                    self.chats.push(chat);
                    self.backend.send(Command::EnsureChat {
                        chat: id.clone(),
                        name,
                    });
                }
                self.open_chat(id);
            }
            Action::OpenMessage { chat, message } => {
                self.open_chat(chat.clone());
                // Keep the search result, not the chat end, in view.
                self.scroll_to_bottom = false;
                self.at_bottom = false;
                self.scroll_anchor = Some(message.clone());
                let conversation = self.conversations.entry(chat.clone()).or_default();
                if conversation.message(&message).is_none()
                    && !conversation.loading_older
                    && let Some(oldest) = conversation.messages.first()
                {
                    // Load older archive pages toward the search result.
                    conversation.loading_older = true;
                    self.backend.send(Command::LoadUntil {
                        chat,
                        id: message,
                        before: (oldest.timestamp, oldest.id.clone()),
                    });
                }
            }
            Action::CloseChat => self.close_open_chat(),
            Action::SendText {
                chat,
                text,
                quoting,
            } => {
                self.send_text(chat, text, quoting);
                self.reply_to = None;
            }
            Action::Composing { chat, composing } => {
                if composing {
                    self.note_keystroke();
                } else {
                    self.stop_composing(&chat);
                }
            }
            Action::MarkRead(chat) => self.mark_read(&chat),
            Action::LoadOlder(chat) => self.load_older(&chat),
            Action::Download { chat, message } => {
                if let Some(media) = self
                    .conversations
                    .get_mut(&chat)
                    .and_then(|conversation| conversation.message_mut(&message))
                    .and_then(|message| message.content.media_mut())
                {
                    media.state = MediaState::Downloading;
                }
                self.backend.send(Command::Download { chat, message });
            }
            Action::PreviewImage(path) => {
                if crate::image_preview::can_preview_image(&path) && path.is_file() {
                    self.video.pause();
                    self.video_preview = None;
                    self.image_preview = Some(crate::image_preview::PreviewState::new(path));
                    self.dialog = None;
                    self.picker = None;
                    // egui drops the focus of widgets behind a modal only from
                    // the frame after it first shows; until then a focused
                    // composer would still take Enter and send the draft.
                    ctx.memory_mut(|memory| {
                        if let Some(focused) = memory.focused() {
                            memory.surrender_focus(focused);
                        }
                    });
                } else {
                    self.actions.push(Action::OpenFile(path));
                }
            }
            Action::ZoomImageIn => {
                if let Some(preview) = &mut self.image_preview {
                    preview.zoom_in();
                }
            }
            Action::ZoomImageOut => {
                if let Some(preview) = &mut self.image_preview {
                    preview.zoom_out();
                }
            }
            Action::ZoomImageBy(factor) => {
                if let Some(preview) = &mut self.image_preview {
                    preview.zoom_by(factor);
                }
            }
            Action::FitImage => {
                if let Some(preview) = &mut self.image_preview {
                    preview.fit();
                }
            }
            Action::ImageActualSize => {
                if let Some(preview) = &mut self.image_preview {
                    preview.actual_size();
                }
            }
            Action::CloseImagePreview => {
                self.image_preview = None;
                if self.chat_search.chat.is_some() {
                    self.chat_search.focus = true;
                }
                self.refocus_composer(ctx);
            }
            Action::OpenFile(path) => {
                if self
                    .video
                    .active()
                    .is_some_and(|active| active.path == path)
                {
                    self.video.pause();
                }
                match crate::open_policy::open_target(&path) {
                    crate::open_policy::OpenTarget::DefaultApp => {
                        if let Err(error) = open::that_detached(&path) {
                            self.toast_error(format!("Could not open {}: {error}", path.display()));
                        }
                    }
                    // A received file keeps the extension its sender chose, so
                    // a type that can run something is never launched from a
                    // click in a chat.
                    crate::open_policy::OpenTarget::Reveal => {
                        match crate::open_policy::reveal(&path) {
                            Ok(()) => self.toast(
                                "Shown in Finder. Whatsapp only opens pictures, video, \
                                 audio and common documents itself.",
                            ),
                            Err(error) => self.toast_error(format!(
                                "Could not show {} in Finder: {error}",
                                path.display()
                            )),
                        }
                    }
                }
            }
            // The headless context has no platform output to open a link.
            Action::OpenUrl(url) if self.window_hidden => {
                if let Err(error) = open::that_detached(&url) {
                    self.toast_error(format!("Could not open the link: {error}"));
                }
            }
            Action::OpenUrl(url) => ctx.open_url(egui::OpenUrl::new_tab(url)),
            Action::CopyImage(path) => {
                if self.image_copy.is_none() {
                    let (send, receive) = std::sync::mpsc::channel();
                    self.image_copy = Some(receive);
                    let ctx = ctx.clone();
                    std::thread::spawn(move || {
                        let _ = send.send(crate::image_preview::clipboard_image(&path));
                        ctx.request_repaint();
                    });
                }
            }
            Action::CopyText(text) => {
                ctx.copy_text(text);
                self.toast("Copied");
            }
            Action::Reply(id) => {
                // Attachments cannot carry a quote; ignore Reply while any are staged.
                if self.pending.is_empty() {
                    self.reply_to = Some(id);
                }
                self.focus_composer = true;
            }
            Action::CancelReply => self.reply_to = None,
            Action::Forward {
                from_chat,
                message,
                to_chat,
            } => {
                self.backend.send(Command::Forward {
                    from_chat,
                    message,
                    to_chat,
                });
                self.dialog = None;
                self.forward_search.clear();
            }
            // An edit cannot carry attachments; ignore Edit while any are staged.
            Action::Edit(_) if !self.pending.is_empty() => self.focus_composer = true,
            Action::Edit(id) => {
                let text = self
                    .open_chat
                    .as_deref()
                    .and_then(|chat| self.conversations.get(chat))
                    .and_then(|conversation| conversation.message(&id))
                    .and_then(|message| match &message.content {
                        Content::Text { text, .. } => Some(text.clone()),
                        _ => None,
                    });
                if let Some(text) = text {
                    self.editing = Some(id);
                    self.reply_to = None;
                    self.composer = text;
                    self.composer_mentions.clear();
                    self.emoji_start = None;
                    self.mention_start = None;
                    self.focus_composer = true;
                }
            }
            Action::CancelEdit => {
                if self.editing.take().is_some() {
                    self.composer.clear();
                    self.composer_mentions.clear();
                    self.emoji_start = None;
                    self.mention_start = None;
                }
            }
            Action::DeleteForEveryone(id) => {
                if let Some(chat) = self.open_chat.clone() {
                    if let Some(message) = self
                        .conversations
                        .get_mut(&chat)
                        .and_then(|conversation| conversation.message_mut(&id))
                    {
                        message.content = Content::Revoked;
                    }
                    self.backend.send(Command::Revoke { chat, id });
                }
            }
            Action::DeleteForMe(id) => {
                if let Some(chat) = self.open_chat.clone() {
                    if let Some(conversation) = self.conversations.get_mut(&chat) {
                        conversation.invalidate_row(&id);
                        conversation.messages.retain(|message| message.id != id);
                    }
                    self.backend.send(Command::DeleteLocal { chat, id });
                }
            }
            Action::Attach => {
                if let Some(chat) = self.open_chat.clone() {
                    self.backend.send(Command::PickFiles(chat));
                }
            }
            Action::SendFiles(paths) => self.stage_files(paths),
            Action::SendPending { chat, caption } => self.send_pending(chat, caption),
            Action::RemovePending(index) => {
                if index < self.pending.len() {
                    self.pending.remove(index);
                }
            }
            Action::ClearPending => self.pending.clear(),
            Action::PlayVoice { message, path } => self.play_voice(message, path),
            Action::PlayVideo { chat, message } => self.play_video(chat, message, None, false),
            Action::PreviewVideo { chat, message } => {
                self.play_video(chat, message, None, true);
                if self.video_preview.is_some() {
                    // Protect the draft before egui first lays out the modal.
                    ctx.memory_mut(|memory| {
                        if let Some(focused) = memory.focused() {
                            memory.surrender_focus(focused);
                        }
                    });
                }
            }
            Action::CloseVideoPreview => {
                self.video_preview = None;
                self.video_to_play = None;
                if self.chat_search.chat.is_some() {
                    self.chat_search.focus = true;
                }
                self.refocus_composer(ctx);
            }
            Action::RefreshVideoPoster(path) => ctx.forget_image(&crate::video_poster::uri(&path)),
            Action::ForgetAvatar(path) => {
                ctx.forget_image(&crate::ui::conversation::file_uri(&path));
            }
            Action::PauseVideo { chat, message } => {
                if self.video.for_message(&chat, &message).is_some() {
                    self.video.pause();
                }
            }
            Action::SeekVideo {
                chat,
                message,
                fraction,
            } => self.video.seek(&chat, &message, fraction),
            Action::MuteVideo { chat, message } => self.video.toggle_mute(&chat, &message),
            Action::LoadTikTok { link } => {
                let in_flight = self
                    .tiktok
                    .values()
                    .filter(|load| matches!(load, crate::tiktok::Load::Fetching { .. }))
                    .count();
                if self
                    .settings
                    .inline_sites()
                    .allows(crate::tiktok::Site::of(&link))
                    && !self.tiktok.contains_key(&link)
                    && in_flight < TIKTOK_FETCHES
                {
                    self.request_tiktok(link, self.settings.auto_download);
                }
            }
            Action::PlayTikTok {
                chat,
                message,
                link,
            } => self.play_video(chat, message, Some(&link), false),
            Action::SeekVoice {
                message,
                path,
                fraction,
            } => {
                self.video.pause();
                self.video_to_play = None;
                if let Err(error) = self.player.seek(&message, &path, fraction) {
                    self.toast_error(error);
                }
            }
            Action::StartRecording => {
                if self.open_chat.is_some() && self.recording.is_none() {
                    self.video.pause();
                    self.video_to_play = None;
                    self.recording = Some(Recorder::start(self.waker.clone()));
                }
            }
            Action::CancelRecording => {
                self.recording = None;
                self.refocus_composer(ctx);
            }
            Action::SendRecording => {
                self.send_recording();
                self.refocus_composer(ctx);
            }
            Action::SetMuted(chat, until) => {
                if let Some(known) = self.chat_mut(&chat) {
                    known.muted_until = until;
                }
                self.backend.send(Command::SetMuted(chat, until));
            }
            Action::TogglePicker(tab) => {
                self.emoji_start = None;
                self.mention_start = None;
                if self.picker == Some(tab) {
                    self.picker = None;
                    self.refocus_composer(ctx);
                } else {
                    self.picker = Some(tab);
                    self.picker_search.clear();
                    self.picker_focus = tab == PickerTab::Emoji;
                    self.emoji_selected = 0;
                    if tab == PickerTab::Stickers {
                        self.stickers_pending = self.stickers.is_empty()
                            && self.stickers_saved.is_empty()
                            && self.sticker_packs.is_empty();
                        self.backend.send(Command::RecentStickers);
                    }
                    if tab == PickerTab::Gifs && self.gif_results.is_empty() {
                        self.actions.push(Action::SearchGifs(String::new()));
                    }
                }
            }
            Action::ClosePicker => {
                self.picker = None;
                self.refocus_composer(ctx);
            }
            Action::InsertEmoji(emoji) => {
                self.insert_in_composer(ctx, &emoji);
                self.remember_emoji(&emoji);
                self.focus_composer = true;
            }
            Action::InsertEmojiCompletion { emoji, start, end } => {
                let starts_with_colon = start
                    .checked_add(1)
                    .is_some_and(|after| self.composer.get(start..after) == Some(":"));
                if starts_with_colon
                    && start <= end
                    && self.composer.is_char_boundary(start)
                    && self.composer.is_char_boundary(end)
                {
                    self.composer.replace_range(start..end, &emoji);
                    let cursor = self.composer[..start].chars().count() + emoji.chars().count();
                    self.set_composer_cursor(ctx, cursor);
                    self.remember_emoji(&emoji);
                    self.focus_composer = true;
                }
                self.emoji_start = None;
            }
            Action::CloseEmojiSuggestions => {
                self.emoji_start = None;
                self.focus_composer = true;
            }
            Action::InsertMention {
                id,
                name,
                start,
                end,
            } => {
                let member = self.current_chat().is_some_and(|chat| {
                    chat.is_group() && chat.participants.iter().any(|known| known == &id)
                });
                let mention_at = start
                    .checked_add(1)
                    .is_some_and(|after| self.composer.get(start..after) == Some("@"));
                if member
                    && start <= end
                    && self.composer.is_char_boundary(start)
                    && self.composer.is_char_boundary(end)
                    && mention_at
                {
                    let mention = format!("@{name}");
                    let inserted = format!("{mention} ");
                    self.composer.replace_range(start..end, &inserted);
                    self.composer_mentions.push(ComposerMention { id, name });
                    let cursor = self.composer[..start + inserted.len()].chars().count();
                    self.set_composer_cursor(ctx, cursor);
                    self.focus_composer = true;
                }
                self.emoji_start = None;
                self.mention_start = None;
            }
            Action::CloseMentions => self.mention_start = None,
            Action::SaveSticker(path) => {
                self.backend.send(Command::SaveSticker { path });
                self.toast("Sticker saved");
            }
            Action::ForgetSticker(path) => {
                ctx.forget_image(&crate::sticker_still::uri(&path));
                self.backend.send(Command::ForgetSticker { path });
            }
            Action::ImportStickerUrl(url) => {
                self.sticker_import_pending = true;
                self.sticker_link.clear();
                self.backend.send(Command::ImportStickerUrl { url });
            }
            Action::PickStickerArchive => {
                self.sticker_import_pending = true;
                self.backend.send(Command::PickStickerArchive);
            }
            Action::DeleteStickerPack(dir) => {
                for sticker in self
                    .sticker_packs
                    .iter()
                    .filter(|pack| pack.dir == dir)
                    .flat_map(|pack| &pack.stickers)
                {
                    ctx.forget_image(&crate::sticker_still::uri(sticker));
                }
                self.backend.send(Command::DeleteStickerPack { dir });
            }
            Action::SendSticker(path) => {
                if let Some(chat) = self.open_chat.clone() {
                    self.backend.send(Command::SendSticker { chat, path });
                    self.picker = None;
                    self.follow_outgoing();
                    self.refocus_composer(ctx);
                }
            }
            Action::SearchGifs(query) => {
                self.gif_query = query.clone();
                self.gif_pending = true;
                self.gif_error = None;
                self.backend.send(Command::SearchGifs {
                    query,
                    key: self.settings.effective_giphy_key().unwrap_or_default(),
                });
            }
            Action::SendGif(gif) => {
                if let Some(chat) = self.open_chat.clone() {
                    self.toast("Sending GIF…");
                    self.backend.send(Command::SendGif { chat, gif });
                    self.picker = None;
                    self.follow_outgoing();
                    self.refocus_composer(ctx);
                }
            }
            Action::PasteImage {
                width,
                height,
                rgba,
                source,
            } => {
                // Stage the files so the user can add a caption.
                if self.open_chat.is_some() && self.editing.is_some() {
                    self.toast_error("Finish editing before adding attachments");
                } else if self.open_chat.is_some() {
                    self.reply_to = None;
                    self.pending.push(Pending::Picture {
                        width,
                        height,
                        rgba: std::sync::Arc::new(rgba),
                        source,
                        texture: None,
                    });
                    self.focus_composer = true;
                }
            }
            Action::React {
                chat,
                message,
                emoji,
            } => self.backend.send(Command::React {
                chat,
                message,
                emoji,
            }),
            Action::SetArchived(chat, archived) => {
                if let Some(known) = self.chat_mut(&chat) {
                    known.archived = archived;
                }
                if archived && self.open_chat.as_deref() == Some(chat.as_str()) {
                    self.actions.push(Action::CloseChat);
                }
                self.backend.send(Command::SetArchived(chat, archived));
            }
            Action::SetPinned(chat, pinned) => {
                if let Some(known) = self.chat_mut(&chat) {
                    known.pinned = pinned;
                }
                self.backend.send(Command::SetPinned(chat, pinned));
            }
            Action::ShowDialog(dialog) => {
                self.emoji_start = None;
                self.mention_start = None;
                if matches!(&dialog, Dialog::Forward { .. }) {
                    self.forward_search.clear();
                }
                if dialog == Dialog::PairWithPhone {
                    self.pair_phone.clear();
                }
                if dialog == Dialog::NewContact {
                    self.new_contact_phone.clear();
                    self.new_contact_name.clear();
                    self.new_contact_last.clear();
                    self.new_contact_pending = false;
                }
                self.contact_edit = None;
                self.dialog = Some(dialog);
            }
            Action::CloseDialog => {
                self.dialog = None;
                self.forward_search.clear();
                self.contact_edit = None;
                self.refocus_composer(ctx);
            }
            Action::EditContact(prefill) => {
                self.contact_edit = Some(crate::util::split_name(&prefill));
            }
            Action::SaveContact { id, first, last } => {
                self.contact_edit = None;
                let (full_name, first_name) = compose_name(&first, &last);
                let Some(full_name) = full_name else {
                    return;
                };
                self.backend.send(Command::SaveContact {
                    id,
                    full_name,
                    first_name,
                    to_phone: self.settings.save_contacts_to_phone,
                });
            }
            Action::NewContact { phone, first, last } => {
                self.new_contact_pending = true;
                let (full_name, first_name) = compose_name(&first, &last);
                self.backend.send(Command::NewContact {
                    phone,
                    full_name,
                    first_name,
                    to_phone: self.settings.save_contacts_to_phone,
                });
            }
            Action::ToggleSidebar => {
                if self.sidebar_visible
                    && self.chat_search.chat.is_some()
                    && !crate::ui::shows_sidebar(self, ctx)
                {
                    self.chat_search.close();
                } else {
                    self.sidebar_visible = !self.sidebar_visible;
                }
            }
            Action::OpenChatSearch => {
                if let Some(chat) = self.open_chat.clone() {
                    if self.chat_search.chat.as_ref() != Some(&chat) {
                        self.chat_search.close();
                        self.chat_search.chat = Some(chat);
                    }
                    self.page = Page::Chats;
                    self.chat_search.focus = true;
                    self.focus_composer = false;
                    self.focus_search = false;
                }
            }
            Action::CloseChatSearch => {
                self.chat_search.close();
                self.refocus_composer(ctx);
            }
            Action::SearchChat(query) => {
                self.chat_search.query = query;
                self.chat_search.changed();
                self.pump_chat_search(Instant::now(), ctx);
            }
            Action::SearchChatDay(day) => {
                self.chat_search.day = day;
                self.chat_search.changed();
                self.pump_chat_search(Instant::now(), ctx);
            }
            Action::StepChatSearch(step) => {
                if let Some(id) = self.chat_search.step(step) {
                    self.actions.push(Action::ScrollTo(id));
                }
            }
            Action::FocusSettingsSearch => {
                self.focus_settings_search = true;
                self.focus_composer = false;
            }
            // AppKit menus intercept Cmd+F before egui receives it. Resolve
            // both paths here so Find always follows the visible page.
            Action::Find => {
                if self.image_preview.is_none() && self.video_preview.is_none() {
                    let action = match self.page {
                        Page::Settings => Action::FocusSettingsSearch,
                        Page::Chats if self.open_chat.is_some() => Action::OpenChatSearch,
                        _ => Action::FocusSearch,
                    };
                    self.apply(action, ctx);
                }
            }
            Action::FocusSearch => {
                if self.image_preview.is_some() || self.video_preview.is_some() {
                    return;
                }
                self.chat_search.close();
                self.sidebar_visible = true;
                self.page = Page::Chats;
                self.focus_composer = false;
                self.focus_search = true;
                self.emoji_start = None;
                self.mention_start = None;
            }
            Action::FocusComposer => {
                self.focus_search = false;
                self.focus_composer = true;
            }
            Action::ScrollToBottom => self.scroll_to_bottom = true,
            Action::ScrollTo(id) => {
                self.scroll_to_bottom = false;
                let Some(chat) = self.open_chat.clone() else {
                    return;
                };
                let conversation = self.conversations.entry(chat.clone()).or_default();
                if conversation.message(&id).is_none()
                    && !conversation.loading_older
                    && let Some(oldest) = conversation.messages.first()
                {
                    // Load older archive pages toward the target.
                    conversation.loading_older = true;
                    self.backend.send(Command::LoadUntil {
                        chat,
                        id: id.clone(),
                        before: (oldest.timestamp, oldest.id.clone()),
                    });
                }
                self.scroll_anchor = Some(id);
            }
            Action::Search(text) => {
                self.search = text;
                let query = self.search.trim().to_owned();
                self.search_hits.clear();
                self.search_due =
                    (!query.is_empty()).then(|| Instant::now() + Duration::from_millis(180));
                self.pump_search(Instant::now(), ctx);
            }
            Action::SettingsChanged => self.mark_settings_dirty(),
            Action::ZoomBy(delta) => {
                if self.video_preview.is_some() {
                    return;
                }
                if let Some(preview) = &mut self.image_preview {
                    if delta > 0.0 {
                        preview.zoom_in();
                    } else if delta < 0.0 {
                        preview.zoom_out();
                    }
                    return;
                }
                self.settings.zoom = (self.settings.zoom + delta).clamp(0.6, 2.0);
                self.zoom_applied = false;
                self.mark_settings_dirty();
            }
            Action::ResetZoom => {
                if self.video_preview.is_some() {
                    return;
                }
                if let Some(preview) = &mut self.image_preview {
                    preview.fit();
                    return;
                }
                self.settings.zoom = 1.0;
                self.zoom_applied = false;
                self.mark_settings_dirty();
            }
            Action::PairWithPhone(phone) => {
                let digits: String = phone.chars().filter(char::is_ascii_digit).collect();
                if digits.len() < 7 {
                    self.toast_error(
                        "Enter the phone number with its country code, using digits only",
                    );
                } else {
                    self.backend.send(Command::PairWithPhone(digits));
                }
            }
            Action::Unlink => {
                self.dialog = None;
                self.backend.send(Command::Unlink);
            }
            Action::Reconnect => self.backend.send(Command::Reconnect),
            Action::Quit => {
                self.quit_requested = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            Action::ShowWindow => {
                if self.window_hidden {
                    // The headless loop in `main` will create the window.
                    self.wants_show = true;
                } else {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
                    #[cfg(target_os = "macos")]
                    crate::macos::activate();
                    ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
                }
            }
            Action::HideWindow => {
                if self.tray.is_some() {
                    self.hide_intent = true;
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
            }
            // Route through the configured window-close behavior.
            Action::CloseWindow => ctx.send_viewport_cmd(egui::ViewportCommand::Close),
        }
    }

    pub fn toast(&mut self, message: impl Into<String>) {
        self.push_toast(message.into(), ToastKind::Info);
    }

    pub fn toast_error(&mut self, message: impl Into<String>) {
        let message = message.into();
        log::warn!("{message}");
        self.push_toast(message, ToastKind::Error);
    }

    /// Keeps the newest four toasts, oldest first as `ui::toasts` draws them.
    fn push_toast(&mut self, message: String, kind: ToastKind) {
        const LIMIT: usize = 4;
        // A repeated message moves to the newest slot instead of stacking.
        self.toasts
            .retain(|toast| !(toast.kind == kind && toast.message == message));
        if self.toasts.len() >= LIMIT {
            self.toasts.drain(..self.toasts.len() + 1 - LIMIT);
        }
        self.toasts.push(Toast {
            message,
            kind,
            created: Instant::now(),
        });
    }

    /// Processes app state shared by windowed and headless modes.
    pub fn background_frame(&mut self, ctx: &egui::Context) {
        // Events are drained before frame_ui observes focus. Losing focus in
        // this frame must take effect before an incoming chat update can read it.
        if self.window_hidden || ctx.input(|input| input.viewport().focused) == Some(false) {
            self.window_focused = false;
        }
        // egui does not track a Dock minimize on macOS.
        #[cfg(target_os = "macos")]
        let minimized = !self.window_hidden && crate::macos::window_minimized();
        #[cfg(not(target_os = "macos"))]
        let minimized = ctx.input(|input| input.viewport().minimized) == Some(true);
        self.handle_tray(minimized);
        #[cfg(target_os = "macos")]
        self.actions
            .extend(crate::macos::drain(ctx, self.window_hidden, minimized));
        self.handle_control_commands();
        self.handle_notification_opens();
        self.handle_events();
        crate::animation::maintain(ctx);
        self.tick(ctx);
        self.tick_audio();
        self.tick_video(ctx);
        self.apply_actions(ctx);
    }

    /// Next deadline while there is no window. Backend and AppKit events wake
    /// the loop immediately; periodic UI polling is unnecessary while idle.
    pub fn background_wait(&self) -> Duration {
        let now = Instant::now();
        let mut wait = Duration::from_secs(60 * 60);
        let mut until = |deadline: Instant| {
            wait = wait.min(deadline.saturating_duration_since(now));
        };
        if self.settings_dirty {
            until(self.last_settings_save + Duration::from_secs(2));
        }
        if let Some(due) = self.search_due {
            until(due);
        }
        if self.composing
            && self.open_chat.is_some()
            && let Some(last) = self.last_keystroke
        {
            until(last + COMPOSING_TIMEOUT);
        }
        for (_, since) in self.typing.values().flatten() {
            until(*since + TYPING_TIMEOUT);
        }
        for toast in &self.toasts {
            until(toast.created + Duration::from_millis(3200));
        }
        if self.settings.check_for_updates && !self.backend.is_offline() {
            until(
                self.last_update_check
                    .map_or(now, |last| last + crate::updates::CHECK_INTERVAL),
            );
        }
        if self.player.is_playing() || self.recording.as_ref().is_some_and(Recorder::is_live) {
            wait = wait.min(Duration::from_millis(40));
        }
        wait
    }

    /// Polls audio state and schedules repaints while it changes.
    fn tick_audio(&mut self) {
        if let Err(error) = self.player.poll() {
            self.toast_error(error);
        }
        if let Some(error) = self.recording.as_ref().and_then(Recorder::failure) {
            self.recording = None;
            self.toast_error(format!("Could not record: {error}"));
        }
        if self
            .recording
            .as_mut()
            .is_some_and(Recorder::take_early_stop)
        {
            self.toast("Recording stopped. Send or discard it.");
        }
        if self.player.is_playing() || self.recording.as_ref().is_some_and(Recorder::is_live) {
            self.waker.wake_after(Duration::from_millis(23));
        }
    }

    /// Plays or pauses audio and sends the first played receipt when needed.
    fn play_voice(&mut self, message: String, path: PathBuf) {
        self.video.pause();
        self.video_to_play = None;
        if let Err(error) = self.player.toggle(&message, &path) {
            self.toast_error(error);
            return;
        }
        self.tell_played(message);
    }

    fn stop_video(&mut self) {
        self.video.stop();
        self.video_to_play = None;
        self.video_preview = None;
    }

    /// Whether a video in `chat` may start now; explains a recording.
    fn may_play_video(&mut self, chat: &ChatId) -> bool {
        if self.open_chat.as_ref() != Some(chat)
            || self.page != Page::Chats
            || self.window_hidden
            || self.image_preview.is_some()
            || self.dialog.is_some()
        {
            return false;
        }
        if self.recording.is_some() {
            self.toast("Finish recording before playing a video");
            return false;
        }
        true
    }

    fn play_video(
        &mut self,
        chat: ChatId,
        message: String,
        expected_link: Option<&str>,
        expand: bool,
    ) {
        use crate::tiktok::Load;
        if !self.may_play_video(&chat) {
            return;
        }
        let Some(row) = self
            .conversations
            .get(&chat)
            .and_then(|c| c.message(&message))
        else {
            return;
        };
        let link = self.tiktok_link(row);
        if expected_link.is_some() && link.as_deref() != expected_link {
            return;
        }
        let (path, downloading) = if let Some(link) = &link {
            let load = self.tiktok.get(link);
            let downloading = matches!(load, Some(Load::Fetching { video: true, .. }));
            // Photo posts keep their own paging and image viewer.
            if let Some(clip) = load.and_then(Load::clip).filter(|clip| clip.is_photos()) {
                if !expand
                    && !downloading
                    && (!clip.complete() || clip.photos.iter().any(|path| !path.is_file()))
                {
                    self.request_tiktok(link.clone(), true);
                }
                return;
            }
            let path = match load {
                Some(Load::Ready(clip)) => clip.video.clone().filter(|path| path.is_file()),
                _ => None,
            };
            (path, downloading)
        } else if let Content::Video {
            media, gif: false, ..
        } = &row.content
        {
            (
                media.path.clone(),
                matches!(media.state, MediaState::Downloading),
            )
        } else {
            return;
        };
        let target = VideoTarget {
            chat,
            message,
            link,
        };
        if expand {
            self.video_preview = Some(target.clone());
            self.picker = None;
            self.focus_composer = false;
        }
        if let Some(path) = path {
            self.video_to_play = None;
            self.player.stop();
            // The first click may have paused this player. Resume it when
            // expanding, but never toggle an already playing video or replace it.
            if expand
                && self
                    .video
                    .for_message(&target.chat, &target.message)
                    .is_some_and(|active| active.path == path && active.is_playing())
            {
                return;
            }
            if let Err(error) = self.video.toggle(&target.chat, &target.message, &path) {
                self.toast_error(error);
            }
        } else {
            self.video.stop();
            if !downloading {
                if let Some(link) = &target.link {
                    self.request_tiktok(link.clone(), true);
                } else {
                    self.actions.push(Action::Download {
                        chat: target.chat.clone(),
                        message: target.message.clone(),
                    });
                }
            }
            self.video_to_play = Some(target);
        }
    }

    /// The TikTok or Facebook link a message plays in place, while that site
    /// is switched on.
    pub fn tiktok_link(&self, row: &Message) -> Option<String> {
        match &row.content {
            Content::Text { text, .. } => {
                crate::tiktok::find_playable(text, self.settings.inline_sites())
            }
            _ => None,
        }
    }

    fn request_tiktok(&mut self, link: String, video: bool) {
        // Keep showing what an earlier fetch found while this one runs.
        let known = self
            .tiktok
            .get(&link)
            .and_then(crate::tiktok::Load::clip)
            .cloned();
        self.tiktok
            .insert(link.clone(), crate::tiktok::Load::Fetching { video, known });
        self.backend.send(Command::FetchTikTok {
            link,
            video,
            background: false,
        });
    }

    fn tick_video(&mut self, ctx: &egui::Context) {
        if self.window_hidden
            || self.page != Page::Chats
            || ctx.input(|input| input.viewport().minimized) == Some(true)
        {
            self.stop_video();
            return;
        }
        if self.image_preview.is_some() || self.dialog.is_some() {
            self.video.pause();
            self.video_to_play = None;
            self.video_preview = None;
        }
        if self
            .video_preview
            .as_ref()
            .is_some_and(|target| target.row(self).is_none())
        {
            self.stop_video();
            return;
        }
        if let Some(target) = self.video_to_play.take()
            && let Some(row) = target.row(self)
        {
            if let Some(link) = &target.link {
                match self.tiktok.get(link) {
                    Some(crate::tiktok::Load::Fetching { video: true, .. }) => {
                        self.video_to_play = Some(target);
                    }
                    Some(crate::tiktok::Load::Ready(clip)) if clip.video.is_some() => {
                        self.actions.push(Action::PlayTikTok {
                            chat: target.chat,
                            message: target.message,
                            link: link.clone(),
                        });
                    }
                    _ => {}
                }
            } else if let Some(media) = row.content.media()
                && !matches!(media.state, MediaState::Failed(_))
            {
                if media.path.is_some() {
                    self.actions.push(Action::PlayVideo {
                        chat: target.chat,
                        message: target.message,
                    });
                } else {
                    self.video_to_play = Some(target);
                }
            }
        }
        if let Some(active) = self.video.active() {
            let valid = self.open_chat.as_ref() == Some(&active.chat)
                && self.conversations.get(&active.chat).and_then(|conversation| conversation.message(&active.message))
                    .is_some_and(|row| match &row.content {
                        Content::Video { media, gif: false, .. } => media.path.as_ref() == Some(&active.path),
                        _ => self.tiktok_link(row).and_then(|link| self.tiktok.get(&link)).is_some_and(|load| {
                            matches!(load, crate::tiktok::Load::Ready(clip) if clip.video.as_ref() == Some(&active.path))
                        }),
                    });
            if !valid {
                self.stop_video();
                return;
            }
        }
        self.video.poll(ctx);
    }

    fn tell_played(&mut self, message: String) {
        let Some(chat) = self.open_chat.clone() else {
            return;
        };
        if self.played_told.contains(&message) {
            return;
        }
        let Some(row) = self
            .conversations
            .get(&chat)
            .and_then(|conversation| conversation.message(&message))
        else {
            return;
        };
        if row.from_me {
            return;
        }
        let sender = row.sender.clone();
        self.played_told.insert(message.clone());
        self.backend.send(Command::MarkPlayed {
            chat,
            message,
            sender,
            receipts: self.settings.send_read_receipts,
        });
    }

    /// Stops and sends a recording unless it is under one second.
    fn send_recording(&mut self) {
        let Some(recorder) = self.recording.take() else {
            return;
        };
        let Some(chat) = self.open_chat.clone() else {
            return;
        };
        match recorder.finish() {
            Ok(samples) if samples.len() < crate::voice::RATE as usize / 2 => {}
            Ok(samples) => {
                let quoting = self.reply_to.take();
                self.backend.send(Command::SendVoice {
                    chat,
                    samples,
                    quoting,
                });
            }
            Err(error) => self.toast_error(format!("Could not record: {error}")),
        }
    }

    pub fn frame_ui(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        let ctx = &ctx;
        self.copy_rows
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clear();
        *self
            .selection_view
            .lock()
            .unwrap_or_else(|p| p.into_inner()) = None;
        self.apply_theme(ctx);
        let focused = ctx.input(|input| input.viewport().focused.unwrap_or(true));
        let regained_focus = focused && !self.window_focused;
        // Mark messages received while hidden as read on window return.
        if regained_focus
            && self.page == Page::Chats
            && let Some(open) = self.open_chat.clone()
            && self.chat(&open).is_some_and(|chat| chat.unread > 0)
        {
            self.mark_read(&open);
        }
        if regained_focus {
            self.refocus_composer(ctx);
        }
        self.window_focused = focused;
        // Close the window and continue headless when background mode is enabled.
        if ctx.input(|input| input.viewport().close_requested())
            && !self.quit_requested
            && self.hides_to_tray()
        {
            self.hide_intent = true;
        }
        self.lock_scroll_axis(ctx);
        self.take_drops_and_pastes(ctx);
        crate::ui::show(self, ui);
        self.apply_actions(ctx);
        if !self.toasts.is_empty() {
            ctx.request_repaint_after(Duration::from_millis(100));
        }
    }

    /// Inserts text at the composer cursor or end.
    fn insert_in_composer(&mut self, ctx: &egui::Context, text: &str) {
        let id = egui::Id::new("composer-text");
        let at = egui::TextEdit::load_state(ctx, id)
            .and_then(|state| state.cursor.char_range())
            .map(|range| range.primary.index.0)
            .unwrap_or_else(|| self.composer.chars().count());
        let at = at.min(self.composer.chars().count());
        let byte = self
            .composer
            .char_indices()
            .nth(at)
            .map_or(self.composer.len(), |(byte, _)| byte);
        self.composer.insert_str(byte, text);
        self.set_composer_cursor(ctx, at + text.chars().count());
    }

    fn set_composer_cursor(&self, ctx: &egui::Context, at: usize) {
        let id = egui::Id::new("composer-text");
        if let Some(mut state) = egui::TextEdit::load_state(ctx, id) {
            state
                .cursor
                .set_char_range(Some(egui::text::CCursorRange::one(
                    egui::text::CCursor::new(at),
                )));
            egui::TextEdit::store_state(ctx, id, state);
        }
    }

    fn remember_emoji(&mut self, emoji: &str) {
        self.settings.recent_emoji.retain(|known| known != emoji);
        self.settings.recent_emoji.insert(0, emoji.to_owned());
        self.settings.recent_emoji.truncate(36);
        self.mark_settings_dirty();
    }

    /// Handles dropped files and pasted attachments for the open chat.
    fn take_drops_and_pastes(&mut self, ctx: &egui::Context) {
        self.take_drops_and_pastes_with(ctx, clipboard_attachment);
    }

    fn take_drops_and_pastes_with(
        &mut self,
        ctx: &egui::Context,
        read_clipboard: impl FnOnce(bool) -> Option<Action>,
    ) {
        if self.image_preview.is_some() || self.video_preview.is_some() {
            self.dropping = false;
            return;
        }
        let (dropped, hovering, paste, text_paste) = ctx.input(|input| {
            let dropped: Vec<PathBuf> = input
                .raw
                .dropped_files
                .iter()
                .map(|file| file.path().to_path_buf())
                .collect();
            let hovering = !input.raw.hovered_files.is_empty();
            let text_paste = input
                .events
                .iter()
                .any(|event| matches!(event, egui::Event::Paste(_)));
            (dropped, hovering, wants_paste(input), text_paste)
        });
        self.dropping = hovering && self.open_chat.is_some();
        if !dropped.is_empty() {
            self.actions.push(Action::SendFiles(dropped));
        }
        // Handle attachments only when the composer or no field has focus.
        let composing = ctx.memory(|memory| {
            memory.has_focus(egui::Id::new("composer-text")) || memory.focused().is_none()
        });
        if (paste || text_paste)
            && composing
            && self.open_chat.is_some()
            && let Some(attachment) = read_clipboard(paste)
        {
            if matches!(
                attachment,
                Action::SendFiles(_)
                    | Action::PasteImage {
                        source: Some(_),
                        ..
                    }
            ) {
                // Finder supplies a filename as text as well as the file URL,
                // and Safari a copied image's address. Suppress it before
                // TextEdit can make it a caption, including on platforms that
                // stage the attachment on key-up instead.
                ctx.input_mut(|input| {
                    input
                        .events
                        .retain(|event| !matches!(event, egui::Event::Paste(_)));
                });
            }
            if paste {
                self.actions.push(attachment);
            }
        }
    }

    /// Locks trackpad scrolling to one axis, scales Linux deltas, and adds glide.
    fn lock_scroll_axis(&mut self, ctx: &egui::Context) {
        let (raw, from_trackpad, ended) = ctx.input(|input| {
            let mut sum = egui::Vec2::ZERO;
            let mut pointish = false;
            let mut ended = false;
            for event in &input.events {
                if let egui::Event::MouseWheel {
                    unit, delta, phase, ..
                } = event
                {
                    sum += *delta;
                    pointish |= *unit == egui::MouseWheelUnit::Point;
                    ended |= matches!(phase, egui::TouchPhase::End | egui::TouchPhase::Cancel);
                }
            }
            (sum, pointish, ended)
        });
        let now = Instant::now();
        if raw != egui::Vec2::ZERO {
            self.scroll_from_trackpad = from_trackpad;
        }
        let trackpad_here = cfg!(target_os = "linux") && self.scroll_from_trackpad;
        if trackpad_here {
            ctx.input_mut(|input| input.smooth_scroll_delta *= TRACKPAD_SCALE);
        }
        if trackpad_here && raw != egui::Vec2::ZERO {
            self.glide = None;
            self.scroll_accum += raw * TRACKPAD_SCALE;
            self.scroll_history
                .add(ctx.input(|input| input.time), self.scroll_accum);
            self.scroll_last_event = Some(now);
            ctx.request_repaint_after(Duration::from_millis(60));
        } else if raw != egui::Vec2::ZERO || ctx.input(|input| input.pointer.any_down()) {
            self.glide = None;
            self.scroll_history.clear();
            self.scroll_last_event = None;
        }
        let quiet = self
            .scroll_last_event
            .is_some_and(|at| now.duration_since(at).as_secs_f32() > 0.15);
        if ended || quiet {
            let mut velocity = self.scroll_history.velocity().unwrap_or(egui::Vec2::ZERO);
            if let Some((axis, _)) = self.scroll_lock {
                match axis {
                    ScrollAxis::Horizontal => velocity.y = 0.0,
                    ScrollAxis::Vertical => velocity.x = 0.0,
                }
            }
            self.glide = (velocity.length() > GLIDE_START).then_some(velocity);
            self.scroll_history.clear();
            self.scroll_accum = egui::Vec2::ZERO;
            self.scroll_last_event = None;
        }
        if let Some(velocity) = self.glide {
            if raw == egui::Vec2::ZERO {
                let dt = ctx.input(|input| input.stable_dt).clamp(0.001, 0.05);
                ctx.input_mut(|input| input.smooth_scroll_delta += velocity * dt);
                let slower = velocity * (-dt / GLIDE_DECAY).exp();
                self.glide = (slower.length() > GLIDE_STOP).then_some(slower);
            }
            ctx.request_repaint();
        }
        let held = self
            .scroll_lock
            .filter(|(_, at)| now.duration_since(*at) < SCROLL_GESTURE_GAP)
            .map(|(axis, _)| axis);
        let moved = raw != egui::Vec2::ZERO;
        let axis = match held {
            Some(axis) => axis,
            None if moved && raw.x.abs() > raw.y.abs() * 1.2 => ScrollAxis::Horizontal,
            None if moved => ScrollAxis::Vertical,
            None => {
                self.scroll_lock = None;
                return;
            }
        };
        if moved {
            self.scroll_lock = Some((axis, now));
        }
        ctx.input_mut(|input| match axis {
            ScrollAxis::Horizontal => input.smooth_scroll_delta.y = 0.0,
            ScrollAxis::Vertical => input.smooth_scroll_delta.x = 0.0,
        });
    }

    pub fn save_state(&mut self) {
        if self.settings_dirty {
            self.save_settings();
        }
    }

    pub fn shutdown(&mut self) {
        self.save_state();
        self.backend.shutdown();
    }
}

/// The menu-bar toggle: a closed or minimized window is shown, a visible one hidden.
pub(crate) fn show_hide(hidden: bool, minimized: bool) -> Action {
    if hidden || minimized {
        Action::ShowWindow
    } else {
        Action::HideWindow
    }
}

/// Builds WhatsApp's full and short contact names. A first name is required.
fn compose_name(first: &str, last: &str) -> (Option<String>, Option<String>) {
    let first = first.trim();
    let last = last.trim();
    if first.is_empty() && last.is_empty() {
        return (None, None);
    }
    let full = if last.is_empty() {
        first.to_owned()
    } else if first.is_empty() {
        last.to_owned()
    } else {
        format!("{first} {last}")
    };
    let short = (!first.is_empty()).then(|| first.to_owned());
    (Some(full), short)
}

fn contains_mention_token(text: &str, user: &str) -> bool {
    let token = format!("@{user}");
    let mut rest = text;
    while let Some(at) = rest.find(&token) {
        let after = &rest[at + token.len()..];
        if after
            .chars()
            .next()
            .is_none_or(|character| !character.is_ascii_digit())
        {
            return true;
        }
        rest = &rest[at + 1..];
    }
    false
}

fn find_named_mention(text: &str, token: &str) -> Option<usize> {
    text.match_indices(token).find_map(|(at, _)| {
        let after = &text[at + token.len()..];
        after
            .chars()
            .next()
            .is_none_or(|character| !character.is_alphanumeric())
            .then_some(at)
    })
}

fn mention_refs(ids: &[String]) -> Vec<crate::model::MentionRef> {
    ids.iter()
        .filter_map(|id| {
            let user = id.split('@').next()?.to_owned();
            (!user.is_empty()).then(|| crate::model::MentionRef {
                user,
                id: id.clone(),
            })
        })
        .collect()
}

/// macOS's native menu emits `Paste` even when the clipboard has no text.
/// Its Cmd+V key release must not paste the same attachment again. Elsewhere,
/// egui-winit emits `Paste` only for text, so image paste needs the key release.
pub fn wants_paste(input: &egui::InputState) -> bool {
    input.events.iter().any(|event| {
        if cfg!(target_os = "macos") {
            matches!(event, egui::Event::Paste(_))
        } else {
            matches!(
                event,
                egui::Event::Key {
                    key: egui::Key::V,
                    pressed: false,
                    modifiers,
                    ..
                } if modifiers.command
            )
        }
    })
}

/// Copied files take precedence over Finder's rendered file-icon image.
fn clipboard_attachment(include_image: bool) -> Option<Action> {
    let mut clipboard = arboard::Clipboard::new().ok()?;
    let files = clipboard.get().file_list().unwrap_or_default();
    attachment_from_clipboard(files, || {
        let image = include_image
            .then(|| clipboard.get_image().ok())
            .flatten()?;
        let html = clipboard.get().html().ok();
        let text = clipboard.get_text().ok();
        Some((image, copied_animation(html.as_deref(), text.as_deref())))
    })
}

fn attachment_from_clipboard(
    files: Vec<PathBuf>,
    image: impl FnOnce() -> Option<(arboard::ImageData<'static>, Option<String>)>,
) -> Option<Action> {
    if !files.is_empty() {
        return Some(Action::SendFiles(files));
    }
    let (image, source) = image()?;
    if image.width == 0 || image.height == 0 {
        return None;
    }
    Some(Action::PasteImage {
        width: image.width,
        height: image.height,
        rgba: image.bytes.into_owned(),
        source,
    })
}

/// A browser's Copy Image puts only the first frame of a GIF on the clipboard.
/// Chromium and Firefox name the original in a lone `<img>` tag, Safari as
/// plain text. Only an HTTPS GIF or WebP qualifies; the worker fetches it when
/// the picture is sent and keeps the still unless it animates.
fn copied_animation(html: Option<&str>, text: Option<&str>) -> Option<String> {
    html.and_then(lone_image_source)
        .or_else(|| text.map(|text| text.trim().to_owned()))
        .filter(|url| is_animation_url(url))
}

fn lone_image_source(html: &str) -> Option<String> {
    // ASCII lowercasing keeps byte offsets, so indexes apply to both.
    let lower = html.to_ascii_lowercase();
    let mut images = lower.match_indices("<img");
    let (start, _) = images.next()?;
    if images.next().is_some() || markup_has_text(html) {
        return None; // a copied selection of the page, not one image
    }
    let end = start + lower[start..].find('>')?;
    let (tag, lower_tag) = (&html[start..end], &lower[start..end]);
    let (at, _) = lower_tag
        .match_indices("src=")
        .find(|(at, _)| lower_tag[..*at].ends_with(char::is_whitespace))?;
    let value = &tag[at + 4..];
    let value = match value.chars().next()? {
        quote @ ('"' | '\'') => value[1..].split(quote).next()?,
        _ => value.split(char::is_whitespace).next()?,
    };
    Some(
        value
            .replace("&quot;", "\"")
            .replace("&#39;", "'")
            .replace("&#x27;", "'")
            .replace("&lt;", "<")
            .replace("&gt;", ">")
            .replace("&amp;", "&"),
    )
}

fn markup_has_text(html: &str) -> bool {
    let mut in_tag = false;
    html.chars().any(|character| match character {
        '<' => {
            in_tag = true;
            false
        }
        '>' => {
            in_tag = false;
            false
        }
        _ => !in_tag && !character.is_whitespace(),
    })
}

fn is_animation_url(url: &str) -> bool {
    let Some(rest) = url.strip_prefix("https://") else {
        return false;
    };
    if url.len() > 2048 || url.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return false;
    }
    let address = rest.split(['?', '#']).next().unwrap_or(rest);
    let Some((host, path)) = address.split_once('/') else {
        return false;
    };
    let path = path.to_ascii_lowercase();
    !host.is_empty() && (path.ends_with(".gif") || path.ends_with(".webp"))
}

/// Whether a staged web picture is labelled as a GIF; WebP is often still.
pub fn is_gif_source(source: &str) -> bool {
    let address = source.split(['?', '#']).next().unwrap_or(source);
    address.to_ascii_lowercase().ends_with(".gif")
}

impl Delivery {
    /// Whether an outgoing message is still pending.
    pub fn in_flight(self) -> bool {
        matches!(self, Delivery::Pending)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Content;

    fn app() -> App {
        let root = std::env::temp_dir().join(format!("whatsapp-app-{}", std::process::id()));
        App::headless(AppDirs::under(&root), Settings::default()).0
    }

    fn paste_release() -> egui::Event {
        egui::Event::Key {
            key: egui::Key::V,
            physical_key: None,
            pressed: false,
            repeat: false,
            modifiers: egui::Modifiers::COMMAND,
        }
    }

    fn paste_frame(
        app: &mut App,
        ctx: &egui::Context,
        events: Vec<egui::Event>,
        clipboard: impl FnOnce(bool) -> Option<Action>,
    ) -> Vec<egui::Event> {
        ctx.begin_pass(egui::RawInput {
            events,
            ..Default::default()
        });
        app.take_drops_and_pastes_with(ctx, clipboard);
        app.apply_actions(ctx);
        let remaining = ctx.input(|input| input.events.clone());
        ctx.end_pass().textures_delta.clear();
        remaining
    }

    #[test]
    fn clipboard_files_win_over_their_icon_image_and_keep_original_names() {
        let files = vec![
            PathBuf::from("/tmp/Trip café.pdf"),
            PathBuf::from("/tmp/tickets.pdf"),
        ];
        let attachment = attachment_from_clipboard(files.clone(), || {
            panic!("a copied PDF must never decode or send its Finder icon")
        });
        assert!(matches!(attachment, Some(Action::SendFiles(paths)) if paths == files));
    }

    #[test]
    fn clipboard_screenshot_fallback_preserves_pixels() {
        let attachment = attachment_from_clipboard(Vec::new(), || {
            Some((
                arboard::ImageData {
                    width: 2,
                    height: 1,
                    bytes: std::borrow::Cow::Owned(vec![200; 8]),
                },
                None,
            ))
        });
        assert!(
            matches!(attachment, Some(Action::PasteImage { width: 2, height: 1, rgba, source: None }) if rgba == vec![200; 8])
        );
        assert!(attachment_from_clipboard(Vec::new(), || None).is_none());
    }

    #[test]
    fn a_browser_copied_gif_keeps_the_address_of_its_original() {
        let tenor = "https://media1.tenor.com/m/ln5FZ0SixssAAAAd/corner-sit.gif";
        // Chromium: a lone tag with an escaped address and alt text.
        let chrome = "<meta charset='utf-8'><img src=\"https://media.example/a.gif?w=1&amp;h=2\" alt=\"a &quot;deer&quot; &gt; corner\"/>";
        assert_eq!(
            copied_animation(Some(chrome), None).as_deref(),
            Some("https://media.example/a.gif?w=1&h=2")
        );
        let firefox = format!(
            "<html><body>\n<!--StartFragment--><IMG alt='x' SRC='{tenor}'><!--EndFragment-->\n</body></html>"
        );
        assert_eq!(
            copied_animation(Some(&firefox), None).as_deref(),
            Some(tenor)
        );
        // Safari names the original as plain text.
        assert_eq!(
            copied_animation(None, Some(&format!(" {tenor}\n"))).as_deref(),
            Some(tenor)
        );
        assert_eq!(
            copied_animation(None, Some("https://i.example/Loop.WEBP#t")).as_deref(),
            Some("https://i.example/Loop.WEBP#t")
        );
    }

    #[test]
    fn only_a_lone_https_gif_or_webp_counts_as_a_copied_animation() {
        let image = |src: &str| format!("<meta charset='utf-8'><img src=\"{src}\"/>");
        for rejected in [
            image("https://media.example/photo.png"),
            image("http://media.example/loop.gif"),
            image("data:image/gif;base64,R0lGODlh"),
            image("https:///loop.gif"),
            image("https://media.example/loop.gif.html"),
            // A copied selection of the page, not one image.
            format!("<p>Look</p>{}", image("https://media.example/loop.gif")),
            format!(
                "{}{}",
                image("https://media.example/a.gif"),
                image("https://media.example/b.gif")
            ),
            "<img data-src=\"https://media.example/loop.gif\">".to_owned(),
        ] {
            assert_eq!(copied_animation(Some(&rejected), None), None, "{rejected}");
        }
        assert_eq!(
            copied_animation(None, Some("see https://x.example/a.gif")),
            None
        );
        assert_eq!(copied_animation(None, None), None);
        assert!(is_gif_source("https://x.example/A.GIF?size=2"));
        assert!(!is_gif_source("https://x.example/a.webp"));
    }

    #[test]
    fn a_copied_gif_address_never_becomes_the_caption() {
        let mut app = app();
        app.open_chat = Some("fixture@lid".into());
        let ctx = egui::Context::default();
        let source = "https://media.example/loop.gif";
        let remaining = paste_frame(
            &mut app,
            &ctx,
            vec![egui::Event::Paste(source.into()), paste_release()],
            |_| {
                Some(Action::PasteImage {
                    width: 2,
                    height: 1,
                    rgba: vec![200; 8],
                    source: Some(source.into()),
                })
            },
        );
        assert!(
            !remaining
                .iter()
                .any(|event| matches!(event, egui::Event::Paste(_)))
        );
        assert!(matches!(
            app.pending.as_slice(),
            [Pending::Picture { source: Some(found), .. }] if found == source
        ));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn picture_paste_does_not_repeat_when_the_shortcut_key_is_released() {
        let mut app = app();
        app.open_chat = Some("fixture@lid".into());
        let ctx = egui::Context::default();
        let clipboard = |_| {
            Some(Action::PasteImage {
                width: 2,
                height: 1,
                rgba: vec![200; 8],
                source: None,
            })
        };
        // The native menu handles Cmd+V first. Winit forwards the physical
        // key release later, often in a separate frame.
        paste_frame(
            &mut app,
            &ctx,
            vec![egui::Event::Paste(String::new()), paste_release()],
            clipboard,
        );
        assert_eq!(app.pending.len(), 1);
        paste_frame(&mut app, &ctx, vec![paste_release()], clipboard);
        assert_eq!(app.pending.len(), 1, "one shortcut must add one picture");

        // Deliberately pasting the same clipboard again must still work,
        // including Edit > Paste without any keyboard event.
        for expected in 2..=3 {
            paste_frame(
                &mut app,
                &ctx,
                vec![egui::Event::Paste(String::new())],
                clipboard,
            );
            assert_eq!(app.pending.len(), expected);
            paste_frame(&mut app, &ctx, vec![paste_release()], |_| {
                panic!("the physical key release must not read the clipboard again")
            });
            assert_eq!(app.pending.len(), expected);
        }
    }

    #[test]
    fn copied_pdf_suppresses_filename_and_stages_once_per_shortcut() {
        let mut app = app();
        app.open_chat = Some("fixture@lid".into());
        app.composer = "My caption".into();
        let ctx = egui::Context::default();
        let path = PathBuf::from("/tmp/Trip café.pdf");
        let remaining = paste_frame(
            &mut app,
            &ctx,
            vec![egui::Event::Paste("Trip café.pdf".into())],
            |include_image| {
                assert_eq!(include_image, cfg!(target_os = "macos"));
                Some(Action::SendFiles(vec![path.clone()]))
            },
        );
        assert!(
            !remaining
                .iter()
                .any(|event| matches!(event, egui::Event::Paste(_)))
        );
        assert_eq!(app.pending.len(), usize::from(cfg!(target_os = "macos")));
        let mut release_reads = 0;
        paste_frame(&mut app, &ctx, vec![paste_release()], |include_image| {
            release_reads += 1;
            assert!(include_image);
            Some(Action::SendFiles(vec![path.clone()]))
        });
        assert_eq!(release_reads, usize::from(!cfg!(target_os = "macos")));
        assert!(matches!(app.pending.as_slice(), [Pending::File(found)] if found == &path));
        assert_eq!(app.composer, "My caption");
    }

    #[test]
    fn menu_paste_stages_multiple_documents_without_a_filename_caption() {
        let mut app = app();
        app.open_chat = Some("fixture@lid".into());
        let ctx = egui::Context::default();
        let files = vec![PathBuf::from("/tmp/one.pdf"), PathBuf::from("/tmp/two.pdf")];
        let remaining = paste_frame(
            &mut app,
            &ctx,
            vec![
                egui::Event::Paste("one.pdf\ntwo.pdf".into()),
                paste_release(),
            ],
            |_| Some(Action::SendFiles(files.clone())),
        );
        assert!(
            !remaining
                .iter()
                .any(|event| matches!(event, egui::Event::Paste(_)))
        );
        assert_eq!(app.pending.len(), 2);
        for (item, path) in app.pending.iter().zip(&files) {
            assert!(matches!(item, Pending::File(found) if found == path));
        }
        assert!(app.composer.is_empty());
    }

    #[test]
    fn text_paste_and_other_text_fields_keep_their_normal_behavior() {
        let mut app = app();
        app.open_chat = Some("fixture@lid".into());
        let ctx = egui::Context::default();
        let remaining = paste_frame(
            &mut app,
            &ctx,
            vec![
                egui::Event::Paste("https://example.com/trip.pdf".into()),
                paste_release(),
            ],
            |_| None,
        );
        assert!(remaining.iter().any(|event| matches!(event, egui::Event::Paste(text) if text == "https://example.com/trip.pdf")));
        ctx.memory_mut(|memory| memory.request_focus(egui::Id::new("search")));
        let remaining = paste_frame(
            &mut app,
            &ctx,
            vec![egui::Event::Paste("Trip.pdf".into()), paste_release()],
            |_| panic!("search fields must not inspect attachment clipboard data"),
        );
        assert!(
            remaining
                .iter()
                .any(|event| matches!(event, egui::Event::Paste(text) if text == "Trip.pdf"))
        );
        assert!(app.pending.is_empty());
    }

    #[test]
    fn sending_a_reply_keeps_older_messages_in_view() {
        let mut app = app();
        let (backend, mut commands) = Backend::recording();
        app.backend = backend;
        let chat = "fixture@s.whatsapp.net";
        app.open_chat = Some(chat.into());
        app.at_bottom = false;
        app.scroll_to_bottom = false;

        app.apply(
            Action::SendText {
                chat: chat.into(),
                text: "Reply fixture".into(),
                quoting: Some("older-message".into()),
            },
            &egui::Context::default(),
        );

        assert!(!app.scroll_to_bottom, "the older position stays selected");
        assert!(!app.at_bottom, "sending does not pretend the view moved");
        assert!(
            std::iter::from_fn(|| commands.try_recv().ok()).any(|command| matches!(
                command,
                Command::SendText { quoting: Some(id), .. } if id == "older-message"
            ))
        );

        app.at_bottom = true;
        app.scroll_to_bottom = false;
        app.apply(
            Action::SendText {
                chat: chat.into(),
                text: "Latest fixture".into(),
                quoting: None,
            },
            &egui::Context::default(),
        );

        assert!(
            app.scroll_to_bottom,
            "a reader at the newest edge keeps following outgoing messages"
        );
        assert!(app.at_bottom);
    }

    #[test]
    fn draft_previews_follow_the_composer_and_do_not_show_edits() {
        let mut app = app();
        app.drafts.insert("saved".into(), "  Later 🌍  ".into());
        app.open_chat = Some("active".into());
        app.composer = "Current draft".into();
        assert_eq!(app.draft_for("saved"), Some("Later 🌍"));
        assert_eq!(app.draft_for("active"), Some("Current draft"));
        app.editing = Some("old-message".into());
        assert_eq!(app.draft_for("active"), None);
        app.drafts.insert("empty".into(), "\n  ".into());
        assert_eq!(app.draft_for("empty"), None);
    }

    #[test]
    fn background_wait_has_no_fast_idle_timer_and_respects_pending_work() {
        let mut app = app();
        assert_eq!(app.background_wait(), Duration::from_secs(3600));
        app.composing = true;
        app.last_keystroke = Some(Instant::now() - COMPOSING_TIMEOUT);
        assert_eq!(
            app.background_wait(),
            Duration::from_secs(3600),
            "no chat cannot keep an expired composing timer alive"
        );
        app.composing = false;
        app.search_due = Some(Instant::now() + Duration::from_millis(180));
        assert!(app.background_wait() <= Duration::from_millis(180));
        app.search_due = None;
        app.typing
            .insert("chat".into(), vec![("peer".into(), Instant::now())]);
        assert!(app.background_wait() <= TYPING_TIMEOUT);
        app.typing.clear();
        app.last_settings_save = Instant::now() - Duration::from_secs(3);
        app.settings_dirty = true;
        assert_eq!(app.background_wait(), Duration::ZERO);
    }

    #[test]
    fn a_recording_that_stops_on_its_own_is_kept_and_reported_once() {
        let mut app = app();
        app.recording = Some(Recorder::rehearsal());
        assert!(app.background_wait() <= Duration::from_millis(40));
        app.recording = Some(Recorder::stopped_with(vec![0.0; 96_000]));
        app.tick_audio();
        app.tick_audio();
        let recording = app.recording.as_ref().expect("kept for Send or Discard");
        assert!(!recording.is_live());
        let stopped = app
            .toasts
            .iter()
            .filter(|toast| toast.message == "Recording stopped. Send or discard it.")
            .count();
        assert_eq!(stopped, 1);
        assert!(
            app.background_wait() > Duration::from_millis(40),
            "a stopped recording needs no fast polling"
        );
    }

    #[test]
    fn a_closed_window_does_not_read_new_messages_in_the_last_chat() {
        let mut app = app();
        let mut chat = Chat::new("peer@s.whatsapp.net".into(), "Peer".into());
        app.open_chat = Some(chat.id.clone());
        app.window_focused = true;
        app.window_gone();
        assert!(!app.window_focused);
        chat.unread = 2;
        app.handle_chat_updated(chat.clone());
        assert_eq!(app.chat(&chat.id).unwrap().unread, 2);
        // Focus left over from a window callback is insufficient while hidden.
        app.window_focused = true;
        app.handle_chat_updated(chat.clone());
        assert_eq!(app.chat(&chat.id).unwrap().unread, 2);
        app.window_hidden = false;
        app.handle_chat_updated(chat.clone());
        assert_eq!(app.chat(&chat.id).unwrap().unread, 0);
    }

    #[test]
    fn losing_focus_takes_effect_before_processing_an_incoming_chat_update() {
        let root = std::env::temp_dir().join("whatsapp-focus-test");
        let (mut app, events) = App::headless(AppDirs::under(&root), Settings::default());
        let mut chat = Chat::new("peer@s.whatsapp.net".into(), "Peer".into());
        chat.unread = 1;
        app.open_chat = Some(chat.id.clone());
        app.window_focused = true;
        events
            .send(Event::ChatUpdated(Box::new(chat.clone())))
            .unwrap();
        let ctx = egui::Context::default();
        let mut input = egui::RawInput::default();
        input
            .viewports
            .get_mut(&egui::ViewportId::ROOT)
            .unwrap()
            .focused = Some(false);
        let mut output = ctx.run_ui(input, |ui| app.background_frame(ui.ctx()));
        output.textures_delta.clear();
        assert_eq!(app.chat(&chat.id).unwrap().unread, 1);
    }

    #[test]
    fn the_menu_bar_toggle_restores_a_minimized_window() {
        assert!(matches!(show_hide(false, false), Action::HideWindow));
        assert!(matches!(show_hide(true, false), Action::ShowWindow));
        assert!(matches!(show_hide(false, true), Action::ShowWindow));
    }

    #[test]
    fn showing_a_live_window_restores_it_before_focusing() {
        let mut app = app();
        let ctx = egui::Context::default();
        app.actions.push(Action::ShowWindow);
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            app.apply_actions(ui.ctx());
        });
        output.textures_delta.clear();
        let commands = &output.viewport_output[&egui::ViewportId::ROOT].commands;
        let restore = commands
            .iter()
            .position(|command| *command == egui::ViewportCommand::Minimized(false));
        let focus = commands
            .iter()
            .position(|command| *command == egui::ViewportCommand::Focus);
        assert!(restore.is_some() && restore < focus, "{commands:?}");
        assert!(!app.wants_show);
    }

    #[test]
    fn read_receipt_preference_applies_to_both_reading_and_voice_playback() {
        let mut app = app();
        let (backend, mut commands) = Backend::recording();
        app.backend = backend;
        let chat = "peer@s.whatsapp.net";
        app.open_chat = Some(chat.into());
        app.conversations
            .entry(chat.into())
            .or_default()
            .merge(vec![message(chat, "voice", 100)], false);
        app.settings.send_read_receipts = false;
        app.mark_read(chat);
        assert!(matches!(
            commands.try_recv().unwrap(),
            Command::MarkRead {
                receipts: false,
                ..
            }
        ));
        app.tell_played("voice".into());
        assert!(matches!(
            commands.try_recv().unwrap(),
            Command::MarkPlayed {
                receipts: false,
                ..
            }
        ));
        app.settings.send_read_receipts = true;
        app.played_told.clear();
        app.tell_played("voice".into());
        assert!(matches!(
            commands.try_recv().unwrap(),
            Command::MarkPlayed { receipts: true, .. }
        ));
    }

    #[test]
    fn a_chat_started_here_does_not_ask_the_phone_for_history() {
        let root = std::env::temp_dir().join(format!("whatsapp-app-{}", std::process::id()));
        let (mut app, events) = App::headless(AppDirs::under(&root), Settings::default());
        let ctx = egui::Context::default();
        app.link = LinkStatus::Connected;
        let synced = "synced@s.whatsapp.net";
        let fresh = "fresh@s.whatsapp.net";
        app.chats.push(Chat::new(synced.into(), "Synced".into()));
        for (action, chat) in [
            (Action::OpenChat(synced.into()), synced),
            (
                Action::StartChat {
                    id: fresh.into(),
                    name: "Fresh".into(),
                },
                fresh,
            ),
        ] {
            app.apply(action, &ctx);
            events
                .send(Event::Messages {
                    chat: chat.into(),
                    messages: Vec::new(),
                    older: false,
                    complete: true,
                    requested: true,
                })
                .unwrap();
            app.handle_events();
        }
        assert!(
            app.conversations[synced].fetching_phone,
            "a synced chat without messages still asks the phone"
        );
        assert!(app.chat(fresh).unwrap().started_here);
        assert!(!app.conversations[fresh].fetching_phone);

        // After a restart the archive's mark, not session state, keeps the
        // short chat from asking for history before its first message.
        let mut restarted = App::headless(AppDirs::under(&root), Settings::default()).0;
        restarted.link = LinkStatus::Connected;
        let mut stored = Chat::new(fresh.into(), "Fresh".into());
        stored.started_here = true;
        restarted.chats.push(stored.clone());
        let mut sent = message(fresh, "first", 100);
        sent.from_me = true;
        let conversation = restarted.conversations.entry(fresh.into()).or_default();
        conversation.merge(vec![sent], false);
        conversation.complete = true;
        restarted.load_older(fresh);
        assert!(
            !restarted.conversations[fresh].fetching_phone,
            "no loading banner above the first message of a chat started here"
        );

        // History sync can show the phone had earlier messages after all.
        stored.started_here = false;
        restarted.handle_chat_updated(stored);
        restarted.load_older(fresh);
        assert!(restarted.conversations[fresh].fetching_phone);
    }

    #[test]
    fn a_distant_jump_target_keeps_loading_contiguous_chunks_until_it_arrives() {
        let root = std::env::temp_dir().join(format!("whatsapp-app-{}", std::process::id()));
        let (mut app, events) = App::headless(AppDirs::under(&root), Settings::default());
        app.backend.record_demo_commands();
        let chat = "jump@s.whatsapp.net";
        let rows = |range: std::ops::Range<i64>| {
            range
                .map(|n| message(chat, &n.to_string(), n))
                .collect::<Vec<_>>()
        };
        app.chats.push(Chat::new(chat.into(), "Jump".into()));
        app.open_chat = Some(chat.into());
        let conversation = app.conversations.entry(chat.into()).or_default();
        conversation.requested = true;
        conversation.merge(rows(500..560), false);
        conversation.loading_older = true;
        app.scroll_anchor = Some("0".into());
        let older = |messages: Vec<Message>| Event::Messages {
            chat: chat.into(),
            messages,
            older: true,
            complete: false,
            requested: true,
        };
        let load_untils = |app: &App| {
            app.backend
                .take_demo_commands()
                .into_iter()
                .filter_map(|command| match command {
                    Command::LoadUntil { id, before, .. } => Some((id, before)),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };

        // A chunk that stops short of the target asks for the next one.
        events.send(older(rows(300..500))).unwrap();
        app.handle_events();
        assert_eq!(
            load_untils(&app),
            [("0".to_owned(), (300, "300".to_owned()))]
        );
        assert!(app.conversations[chat].loading_older);

        // Once the target is loaded, the chain stops.
        events.send(older(rows(0..300))).unwrap();
        app.handle_events();
        assert!(load_untils(&app).is_empty());
        assert!(!app.conversations[chat].loading_older);

        // An empty chunk (target not archived) never repeats the request.
        app.scroll_anchor = Some("missing".into());
        app.conversations.get_mut(chat).unwrap().loading_older = true;
        events.send(older(Vec::new())).unwrap();
        app.handle_events();
        assert!(load_untils(&app).is_empty());
    }

    #[test]
    fn unchanged_names_keep_settled_row_heights() {
        let root = std::env::temp_dir().join(format!("whatsapp-app-{}", std::process::id()));
        let (mut app, events) = App::headless(AppDirs::under(&root), Settings::default());
        let chat = "peer@s.whatsapp.net";
        app.chats.push(Chat::new(chat.into(), "Peer".into()));
        app.me = Some("me@s.whatsapp.net".into());
        app.me_name = Some("Me".into());
        let contact = Contact {
            id: chat.into(),
            push_name: Some("Peer".into()),
            ..Default::default()
        };
        app.contacts.insert(chat.into(), contact.clone());
        let mut conversation = Conversation::default();
        conversation.merge(vec![message(chat, "a", 1), message(chat, "b", 2)], false);
        app.conversations.insert(chat.into(), conversation);
        let settle = |app: &mut App| {
            let heights = &mut app.conversations.get_mut(chat).unwrap().row_heights;
            heights.set("a", None, 20.0);
            heights.set("a", None, 20.0);
        };
        let settled = |app: &App| app.conversations[chat].row_heights.get("a", None).is_some();
        let deliver = |app: &mut App, event: Event| {
            events.send(event).unwrap();
            app.handle_events();
        };

        settle(&mut app);
        let same = app.chats.clone();
        deliver(&mut app, Event::Chats(same.clone()));
        assert!(settled(&app), "an identical chat list keeps row heights");
        let mut renamed = same;
        renamed[0].name = "Renamed".into();
        deliver(&mut app, Event::Chats(renamed));
        assert!(!settled(&app), "a renamed chat lays rows out again");

        settle(&mut app);
        let me = |name: &str| Event::Me {
            id: "me@s.whatsapp.net".into(),
            name: Some(name.into()),
            about: None,
        };
        deliver(&mut app, me("Me"));
        assert!(
            settled(&app),
            "a reconnect with the same identity keeps rows"
        );
        deliver(&mut app, me("New me"));
        assert!(!settled(&app));

        settle(&mut app);
        deliver(&mut app, Event::Contacts(vec![contact.clone()]));
        assert!(settled(&app), "an identical contact keeps rows");
        let mut changed = contact;
        changed.push_name = Some("Pat".into());
        deliver(&mut app, Event::Contacts(vec![changed]));
        assert!(!settled(&app));
    }

    #[test]
    fn receipts_keep_the_chat_search_results_and_selection() {
        let root = std::env::temp_dir().join(format!("whatsapp-app-{}", std::process::id()));
        let (mut app, events) = App::headless(AppDirs::under(&root), Settings::default());
        app.backend.record_demo_commands();
        let ctx = egui::Context::default();
        let chat = "peer@s.whatsapp.net";
        let loaded = message(chat, "a", 1);
        let mut conversation = Conversation::default();
        conversation.merge(vec![loaded.clone()], false);
        app.conversations.insert(chat.into(), conversation);
        app.chat_search.chat = Some(chat.into());
        app.chat_search.query = "a".into();
        app.chat_search.hits = vec![loaded.clone(), message(chat, "b", 2)];
        app.chat_search.selected = Some(1);

        let mut read = loaded.clone();
        read.status = Delivery::Read;
        read.reactions.push(crate::model::Reaction {
            sender: chat.into(),
            from_me: false,
            emoji: "👍".into(),
            sent_at: 0,
        });
        let mut unloaded = message(chat, "b", 2);
        unloaded.status = Delivery::Delivered;
        for update in [read, unloaded] {
            events
                .send(Event::MessageUpdated(Box::new(update)))
                .unwrap();
        }
        app.handle_events();
        app.pump_chat_search(Instant::now() + Duration::from_secs(1), &ctx);
        assert_eq!(app.chat_search.hits.len(), 2);
        assert_eq!(app.chat_search.selected, Some(1));
        assert!(!app.chat_search.pending);
        assert!(
            app.backend.take_demo_commands().is_empty(),
            "a receipt does not search again"
        );

        let mut edited = loaded;
        edited.content = Content::text("a, edited");
        events
            .send(Event::MessageUpdated(Box::new(edited)))
            .unwrap();
        app.handle_events();
        app.pump_chat_search(Instant::now() + Duration::from_secs(1), &ctx);
        assert_eq!(app.chat_search.selected, Some(1), "results stay meanwhile");
        assert!(matches!(
            app.backend.take_demo_commands().as_slice(),
            [Command::SearchChat { .. }]
        ));
    }

    #[test]
    fn switching_chats_drops_the_previous_chats_scroll_anchor() {
        let mut app = app();
        let ctx = egui::Context::default();
        app.link = LinkStatus::Connected;
        let first = "first@s.whatsapp.net";
        let second = "second@s.whatsapp.net";
        app.chats.push(Chat::new(first.into(), "First".into()));
        app.chats.push(Chat::new(second.into(), "Second".into()));
        app.apply(Action::OpenChat(first.into()), &ctx);
        let conversation = app.conversations.get_mut(first).unwrap();
        conversation.merge(vec![message(first, "oldest", 1)], false);
        conversation.loading_initial = false;
        conversation.complete = true;
        app.fetch_older(first);
        assert_eq!(app.scroll_anchor.as_deref(), Some("oldest"));

        app.apply(Action::OpenChat(second.into()), &ctx);
        assert!(app.scroll_anchor.is_none());

        app.scroll_anchor = Some("oldest".into());
        app.apply(Action::CloseChat, &ctx);
        assert!(app.scroll_anchor.is_none());
    }

    #[test]
    fn a_chat_list_without_the_open_chat_closes_it_like_the_user_would() {
        let root = std::env::temp_dir().join(format!("whatsapp-app-{}", std::process::id()));
        let (mut app, events) = App::headless(AppDirs::under(&root), Settings::default());
        let ctx = egui::Context::default();
        let other = Chat::new("other@s.whatsapp.net".into(), "Other".into());
        let listed = Chat::new("listed@s.whatsapp.net".into(), "Listed".into());
        app.chats.push(other.clone());
        app.chats.push(listed.clone());

        // A snapshot read before EnsureChat ran keeps the new chat open.
        let fresh = "fresh@s.whatsapp.net";
        app.apply(
            Action::StartChat {
                id: fresh.into(),
                name: "Fresh".into(),
            },
            &ctx,
        );
        events
            .send(Event::Chats(vec![other.clone(), listed.clone()]))
            .unwrap();
        app.handle_events();
        assert_eq!(app.open_chat.as_deref(), Some(fresh));
        assert!(app.chat(fresh).is_some_and(|chat| chat.started_here));

        // A chat that really left the list closes with its draft kept.
        app.apply(Action::OpenChat(listed.id.clone()), &ctx);
        app.composer = "draft fixture".into();
        app.composing = true;
        app.reply_to = Some("quoted".into());
        events.send(Event::Chats(vec![other])).unwrap();
        app.handle_events();
        assert!(app.open_chat.is_none());
        assert_eq!(app.drafts[&listed.id], "draft fixture");
        assert!(!app.composing, "typing state ends with the chat");
        assert!(app.reply_to.is_none());

        app.open_chat = Some(fresh.into());
        app.composing = true;
        app.composer = "typed before unlinking".into();
        app.handle_link(LinkStatus::LoggedOut);
        assert!(app.open_chat.is_none());
        assert!(!app.composing, "unlinking leaves no typing repaint behind");
        assert!(
            app.drafts.is_empty(),
            "drafts do not carry over to the next linked account"
        );
    }

    #[test]
    fn an_empty_chat_asks_again_after_going_online_or_a_phone_timeout() {
        let mut app = app();
        let (backend, mut commands) = Backend::recording();
        app.backend = backend;
        let ctx = egui::Context::default();
        let chat = "bare@s.whatsapp.net";
        app.chats.push(Chat::new(chat.into(), "Bare".into()));
        app.link = LinkStatus::Starting;
        app.conversations.insert(
            chat.into(),
            Conversation {
                requested: true,
                complete: true,
                ..Default::default()
            },
        );
        app.apply(Action::LoadOlder(chat.into()), &ctx);
        assert!(
            commands.try_recv().is_err(),
            "only a connected phone answers"
        );
        app.link = LinkStatus::Connected;
        app.apply(Action::LoadOlder(chat.into()), &ctx);
        assert!(matches!(commands.try_recv().unwrap(), Command::FetchOlder(id) if id == chat));
        assert!(app.conversations[chat].fetching_phone);
        assert!(app.scroll_anchor.is_none());

        // A phone timeout pages the archive again, where a late answer lands.
        let conversation = app.conversations.get_mut(chat).unwrap();
        conversation.fetching_phone = false;
        conversation.complete = false;
        app.apply(Action::LoadOlder(chat.into()), &ctx);
        assert!(matches!(
            commands.try_recv().unwrap(),
            Command::LoadChat { chat: id, before: None } if id == chat
        ));
        assert!(app.conversations[chat].loading_initial);
        app.apply(Action::LoadOlder(chat.into()), &ctx);
        assert!(commands.try_recv().is_err(), "one local query at a time");

        // A failed first read is retried by reopening, not every frame.
        let conversation = app.conversations.get_mut(chat).unwrap();
        conversation.loading_initial = false;
        conversation.requested = false;
        app.apply(Action::LoadOlder(chat.into()), &ctx);
        assert!(commands.try_recv().is_err());
    }

    fn message(chat: &str, id: &str, timestamp: i64) -> Message {
        Message {
            id: id.into(),
            chat: chat.into(),
            sender: chat.into(),
            sender_name: None,
            from_me: false,
            timestamp,
            content: Content::text(id),
            status: Delivery::None,
            delivered_at: None,
            read_at: None,
            quoted: None,
            reactions: Vec::new(),
            edited: false,
            mentions: Vec::new(),
            forwarded: false,
            thumbnail: None,
        }
    }

    const TIKTOK: &str = "https://vm.tiktok.com/ZN8H4ATbe/";

    fn app_with_tiktok() -> (App, std::sync::mpsc::Sender<Event>) {
        let root = std::env::temp_dir().join(format!("whatsapp-app-{}", std::process::id()));
        let (mut app, events) = App::headless(AppDirs::under(&root), Settings::default());
        app.backend.record_demo_commands();
        let mut row = message("fixture", "link", 1);
        row.content = Content::Text {
            text: format!("watch {TIKTOK} lol"),
            preview: None,
        };
        app.open_chat = Some("fixture".into());
        app.conversations
            .entry("fixture".into())
            .or_default()
            .messages
            .push(row);
        (app, events)
    }

    fn tiktok_fetches(app: &App) -> Vec<(String, bool)> {
        app.backend
            .take_demo_commands()
            .into_iter()
            .filter_map(|command| match command {
                Command::FetchTikTok { link, video, .. } => Some((link, video)),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn tiktok_links_are_fetched_once_a_few_at_a_time_and_only_while_switched_on() {
        let (mut app, _events) = app_with_tiktok();
        let ctx = egui::Context::default();
        let load = |link: &str| Action::LoadTikTok { link: link.into() };
        app.settings.tiktok_inline = false;
        app.apply(load(TIKTOK), &ctx);
        assert!(tiktok_fetches(&app).is_empty());
        app.settings.tiktok_inline = true;
        app.settings.auto_download = false;
        app.apply(load(TIKTOK), &ctx);
        app.apply(load(TIKTOK), &ctx);
        assert_eq!(tiktok_fetches(&app), [(TIKTOK.to_owned(), false)]);
        app.apply(load("https://vm.tiktok.com/Second/"), &ctx);
        app.apply(load("https://vm.tiktok.com/Third/"), &ctx);
        assert_eq!(
            tiktok_fetches(&app),
            [("https://vm.tiktok.com/Second/".to_owned(), false)],
            "at most two fetches run at once"
        );
    }

    #[test]
    fn facebook_links_follow_their_own_switch() {
        const REEL: &str = "https://www.facebook.com/share/r/1A8CG3PxhJ/";
        let (mut app, _events) = app_with_tiktok();
        let ctx = egui::Context::default();
        app.settings.auto_download = false;
        app.settings.facebook_inline = false;
        app.apply(Action::LoadTikTok { link: REEL.into() }, &ctx);
        assert!(tiktok_fetches(&app).is_empty());
        app.settings.facebook_inline = true;
        app.settings.tiktok_inline = false;
        app.apply(Action::LoadTikTok { link: REEL.into() }, &ctx);
        assert_eq!(tiktok_fetches(&app), [(REEL.to_owned(), false)]);
        let mut row = message("fixture", "reel", 2);
        row.content = Content::Text {
            text: format!("{TIKTOK} then {REEL}"),
            preview: None,
        };
        assert_eq!(
            app.tiktok_link(&row).as_deref(),
            Some(REEL),
            "a switched-off TikTok gives way to the Facebook link"
        );
        app.settings.facebook_inline = false;
        assert_eq!(app.tiktok_link(&row), None);
    }

    #[test]
    fn playing_a_tiktok_downloads_it_and_plays_once_the_video_arrives() {
        let (mut app, events) = app_with_tiktok();
        let ctx = egui::Context::default();
        app.settings.auto_download = false;
        app.apply(
            Action::LoadTikTok {
                link: TIKTOK.into(),
            },
            &ctx,
        );
        let play = Action::PlayTikTok {
            chat: "fixture".into(),
            message: "link".into(),
            link: TIKTOK.into(),
        };
        app.apply(play.clone(), &ctx);
        app.apply(play.clone(), &ctx);
        assert_eq!(
            tiktok_fetches(&app),
            [(TIKTOK.to_owned(), false), (TIKTOK.to_owned(), true)],
            "a second click must not duplicate the download"
        );
        // The earlier details-only answer must not end the video download.
        let clip = crate::tiktok::Clip {
            author: "someone".into(),
            ..Default::default()
        };
        events
            .send(Event::TikTok {
                link: TIKTOK.into(),
                video: false,
                result: Ok(clip.clone()),
            })
            .unwrap();
        app.handle_events();
        app.tick_video(&ctx);
        assert!(app.actions.is_empty());
        assert_eq!(
            app.tiktok[TIKTOK],
            crate::tiktok::Load::Fetching {
                video: true,
                known: None,
            }
        );
        events
            .send(Event::TikTok {
                link: TIKTOK.into(),
                video: true,
                result: Ok(crate::tiktok::Clip {
                    video: Some(PathBuf::from("/tmp/tiktok-fixture.mp4")),
                    ..clip
                }),
            })
            .unwrap();
        app.handle_events();
        app.tick_video(&ctx);
        assert_eq!(app.actions, vec![play]);
        app.actions.clear();
        app.tick_video(&ctx);
        assert!(app.actions.is_empty(), "it plays once");
    }

    #[test]
    fn a_linked_preview_shares_the_download_and_stays_bound_to_the_clicked_post() {
        let ctx = egui::Context::default();
        let (mut app, _events) = app_with_tiktok();
        let preview = Action::PreviewVideo {
            chat: "fixture".into(),
            message: "link".into(),
        };
        app.apply(
            Action::PlayTikTok {
                chat: "fixture".into(),
                message: "link".into(),
                link: TIKTOK.into(),
            },
            &ctx,
        );
        app.apply(preview.clone(), &ctx);
        app.tick_video(&ctx);
        assert_eq!(tiktok_fetches(&app), [(TIKTOK.to_owned(), true)]);
        assert!(app.video_preview.is_some() && app.video_to_play.is_some());
        app.apply(Action::CloseVideoPreview, &ctx);
        assert!(app.video_preview.is_none() && app.video_to_play.is_none());

        app.apply(preview.clone(), &ctx);
        let other = "https://vm.tiktok.com/Other/";
        app.conversations
            .get_mut("fixture")
            .unwrap()
            .message_mut("link")
            .unwrap()
            .content = Content::Text {
            text: other.into(),
            preview: None,
        };
        app.tiktok.insert(
            other.into(),
            crate::tiktok::Load::Fetching {
                video: true,
                known: None,
            },
        );
        app.tick_video(&ctx);
        assert!(app.video_preview.is_none() && app.video_to_play.is_none());

        // A short link can turn out to be a photo post after the double-click.
        app.apply(preview.clone(), &ctx);
        assert!(app.video_preview.is_some());
        app.tiktok.insert(
            other.into(),
            crate::tiktok::Load::Ready(crate::tiktok::Clip {
                photo_sizes: vec![[360, 640]],
                ..Default::default()
            }),
        );
        app.tick_video(&ctx);
        app.apply(preview, &ctx);
        assert!(app.video_preview.is_none() && app.video_to_play.is_none());
        assert!(app.actions.is_empty() && tiktok_fetches(&app).is_empty());
    }

    #[test]
    fn a_failed_tiktok_or_switching_it_off_cancels_pending_playback() {
        for switch_off in [false, true] {
            let (mut app, events) = app_with_tiktok();
            let ctx = egui::Context::default();
            app.apply(
                Action::PlayTikTok {
                    chat: "fixture".into(),
                    message: "link".into(),
                    link: TIKTOK.into(),
                },
                &ctx,
            );
            assert!(app.video_to_play.is_some());
            if switch_off {
                app.settings.tiktok_inline = false;
            } else {
                events
                    .send(Event::TikTok {
                        link: TIKTOK.into(),
                        video: true,
                        result: Err("This TikTok is private or was removed".into()),
                    })
                    .unwrap();
                app.handle_events();
                assert_eq!(
                    app.tiktok[TIKTOK],
                    crate::tiktok::Load::Failed("This TikTok is private or was removed".into())
                );
            }
            app.tick_video(&ctx);
            assert!(app.video_to_play.is_none() && app.actions.is_empty());
        }
    }

    fn app_with_undownloaded_video() -> App {
        let mut app = app();
        let mut row = message("fixture", "video", 1);
        row.content = Content::Video {
            media: crate::model::Media {
                mime: "video/mp4".into(),
                size: 100,
                width: Some(640),
                height: Some(360),
                path: None,
                state: MediaState::Idle,
            },
            caption: None,
            seconds: Some(6),
            gif: false,
        };
        app.open_chat = Some("fixture".into());
        app.conversations
            .entry("fixture".into())
            .or_default()
            .messages
            .push(row);
        app
    }

    #[test]
    fn video_download_starts_playback_only_after_an_explicit_play_request() {
        let mut app = app_with_undownloaded_video();
        let ctx = egui::Context::default();
        let (backend, mut commands) = Backend::recording();
        app.backend = backend;
        let play = Action::PlayVideo {
            chat: "fixture".into(),
            message: "video".into(),
        };
        app.apply(play.clone(), &ctx);
        app.apply_actions(&ctx);
        assert!(
            matches!(commands.try_recv().unwrap(), Command::Download { chat, message } if chat == "fixture" && message == "video")
        );
        app.apply(play.clone(), &ctx);
        app.apply_actions(&ctx);
        assert!(
            commands.try_recv().is_err(),
            "a second click must not duplicate the download"
        );
        app.conversations
            .get_mut("fixture")
            .unwrap()
            .message_mut("video")
            .unwrap()
            .content
            .media_mut()
            .unwrap()
            .path = Some(PathBuf::from("/tmp/video-fixture.mp4"));
        app.tick_video(&ctx);
        assert_eq!(app.actions, vec![play]);
        app.actions.clear();
        app.tick_video(&ctx);
        assert!(
            app.actions.is_empty(),
            "a cached or automatic download must not autoplay again"
        );
    }

    #[test]
    fn leaving_the_chat_or_a_failed_download_cancels_pending_video_playback() {
        for cancel in 0..4 {
            let mut app = app_with_undownloaded_video();
            let ctx = egui::Context::default();
            app.apply(
                Action::PlayVideo {
                    chat: "fixture".into(),
                    message: "video".into(),
                },
                &ctx,
            );
            app.apply_actions(&ctx);
            match cancel {
                0 => app.apply(Action::OpenChat("another-chat".into()), &ctx),
                1 => app.apply(Action::Open(Page::Settings), &ctx),
                2 => app.window_gone(),
                _ => {
                    app.conversations
                        .get_mut("fixture")
                        .unwrap()
                        .message_mut("video")
                        .unwrap()
                        .content
                        .media_mut()
                        .unwrap()
                        .state = MediaState::Failed("fixture failure".into());
                }
            }
            app.tick_video(&ctx);
            assert!(app.video_to_play.is_none());
            assert!(
                !app.actions
                    .iter()
                    .any(|action| matches!(action, Action::PlayVideo { .. }))
            );
        }
    }

    #[test]
    fn expanding_a_downloading_video_reuses_the_request_and_closing_cancels_autoplay() {
        let mut app = app_with_undownloaded_video();
        let ctx = egui::Context::default();
        let (backend, mut commands) = Backend::recording();
        app.backend = backend;
        app.apply(
            Action::PlayVideo {
                chat: "fixture".into(),
                message: "video".into(),
            },
            &ctx,
        );
        app.apply_actions(&ctx);
        assert!(matches!(
            commands.try_recv().unwrap(),
            Command::Download { .. }
        ));
        app.apply(
            Action::PreviewVideo {
                chat: "fixture".into(),
                message: "video".into(),
            },
            &ctx,
        );
        app.apply_actions(&ctx);
        assert!(commands.try_recv().is_err());
        assert_eq!(
            app.video_preview,
            Some(VideoTarget {
                chat: "fixture".into(),
                message: "video".into(),
                link: None
            })
        );
        app.apply(Action::CloseVideoPreview, &ctx);
        assert!(app.video_preview.is_none() && app.video_to_play.is_none());
        app.conversations
            .get_mut("fixture")
            .unwrap()
            .message_mut("video")
            .unwrap()
            .content
            .media_mut()
            .unwrap()
            .path = Some("/tmp/video-fixture.mp4".into());
        app.tick_video(&ctx);
        assert!(
            app.actions.is_empty(),
            "closing during a download must cancel autoplay"
        );
    }

    #[test]
    fn expanded_video_closes_on_navigation_hiding_or_message_removal() {
        let ctx = egui::Context::default();
        for cancel in 0..4 {
            let mut app = app_with_undownloaded_video();
            app.apply(
                Action::PreviewVideo {
                    chat: "fixture".into(),
                    message: "video".into(),
                },
                &ctx,
            );
            app.apply_actions(&ctx);
            assert!(app.video_preview.is_some());
            match cancel {
                0 => app.apply(Action::OpenChat("another-chat".into()), &ctx),
                1 => app.apply(Action::Open(Page::Settings), &ctx),
                2 => app.window_gone(),
                _ => {
                    app.conversations
                        .get_mut("fixture")
                        .unwrap()
                        .message_mut("video")
                        .unwrap()
                        .content = Content::Revoked
                }
            }
            app.tick_video(&ctx);
            assert!(app.video_preview.is_none());
            assert!(app.video_to_play.is_none());
        }
    }

    #[test]
    fn image_preview_opens_zooms_fits_and_closes() {
        let ctx = egui::Context::default();
        let mut app = app();
        let file = tempfile::NamedTempFile::with_suffix(".png").unwrap();
        std::fs::write(file.path(), b"not a real image").unwrap();

        app.apply(Action::PreviewImage(file.path().to_owned()), &ctx);
        let preview = app.image_preview.as_ref().expect("preview opens");
        assert_eq!(preview.path(), file.path());
        assert!(preview.is_fit());

        app.apply(Action::ZoomImageIn, &ctx);
        assert_eq!(app.image_preview.as_ref().unwrap().zoom(), 1.25);
        let app_zoom = app.settings.zoom;
        app.apply(Action::ZoomBy(0.1), &ctx);
        assert_eq!(app.image_preview.as_ref().unwrap().zoom(), 1.5625);
        assert_eq!(
            app.settings.zoom, app_zoom,
            "native menu zoom belongs to the preview"
        );
        app.apply(Action::ResetZoom, &ctx);
        assert!(app.image_preview.as_ref().unwrap().is_fit());
        app.apply(Action::Find, &ctx);
        app.apply(Action::FocusSearch, &ctx);
        assert!(!app.focus_search && app.chat_search.chat.is_none());
        app.apply(Action::FitImage, &ctx);
        assert!(app.image_preview.as_ref().unwrap().is_fit());

        app.image_preview.as_mut().unwrap().zoom_in();
        app.apply(Action::CloseImagePreview, &ctx);
        assert!(app.image_preview.is_none());
        assert!(app.dialog.is_none());
    }

    #[test]
    fn unsupported_media_falls_back_to_the_external_opener() {
        let ctx = egui::Context::default();
        let mut app = app();
        let file = tempfile::NamedTempFile::with_suffix(".heic").unwrap();
        std::fs::write(file.path(), b"not a real image").unwrap();

        app.apply(Action::PreviewImage(file.path().to_owned()), &ctx);

        assert!(
            app.image_preview.is_none(),
            "no preview for unsupported media"
        );
        assert!(
            app.actions
                .iter()
                .any(|action| matches!(action, Action::OpenFile(path) if path == file.path())),
            "the external opener is queued instead"
        );
    }

    #[test]
    fn conversations_merge_pages_without_duplicates() {
        let mut conversation = Conversation::default();
        conversation.merge(vec![message("c", "b", 2), message("c", "c", 3)], false);
        conversation.merge(vec![message("c", "a", 1), message("c", "b", 2)], true);
        let ids: Vec<&str> = conversation
            .messages
            .iter()
            .map(|m| m.id.as_str())
            .collect();
        assert_eq!(ids, vec!["a", "b", "c"]);
        conversation.merge(vec![message("c", "c", 3)], false);
        assert_eq!(conversation.messages.len(), 3);
    }

    #[test]
    fn a_search_hit_opens_its_chat_at_the_message() {
        let mut app = app();
        let ctx = egui::Context::default();
        let chat = "1@s.whatsapp.net";
        app.chats.push(Chat::new(chat.into(), "Ada".into()));
        let conversation = Conversation {
            requested: true,
            complete: true,
            messages: vec![message(chat, "old", 10)],
            ..Default::default()
        };
        app.conversations.insert(chat.into(), conversation);
        app.apply(
            Action::OpenMessage {
                chat: chat.into(),
                message: "old".into(),
            },
            &ctx,
        );
        assert_eq!(app.open_chat.as_deref(), Some(chat));
        assert_eq!(app.scroll_anchor.as_deref(), Some("old"));
        assert!(!app.scroll_to_bottom, "aims at the hit, not the end");
    }

    #[test]
    fn search_waits_for_typing_to_settle_and_cancels_on_clear() {
        let mut app = app();
        let (backend, mut commands) = Backend::recording();
        app.backend = backend;
        let ctx = egui::Context::default();
        app.apply(Action::Search("eng".into()), &ctx);
        app.apply(Action::Search("engine".into()), &ctx);
        assert!(commands.try_recv().is_err());
        app.pump_search(Instant::now() + Duration::from_secs(1), &ctx);
        assert!(
            matches!(commands.try_recv().unwrap(), Command::SearchMessages { query } if query == "engine")
        );
        assert!(commands.try_recv().is_err());
        app.apply(Action::Search("cancel".into()), &ctx);
        app.apply(Action::Search(String::new()), &ctx);
        app.pump_search(Instant::now() + Duration::from_secs(1), &ctx);
        assert!(commands.try_recv().is_err());
    }

    #[test]
    fn clearing_the_search_clears_its_hits() {
        let mut app = app();
        let ctx = egui::Context::default();
        app.search_hits.push(message("1@s.whatsapp.net", "m", 1));
        app.apply(Action::Search(String::new()), &ctx);
        assert!(app.search_hits.is_empty());
    }

    #[test]
    fn staging_attachments_drops_the_reply_target() {
        let mut app = app();
        app.open_chat = Some("491700000001@s.whatsapp.net".into());
        app.reply_to = Some("m1".into());
        app.stage_files(vec![PathBuf::from("/tmp/a.txt")]);
        assert!(app.reply_to.is_none());
        assert_eq!(app.pending.len(), 1);
    }

    #[test]
    fn only_their_own_results_end_contact_and_sticker_import_waits() {
        let root = std::env::temp_dir().join(format!("whatsapp-app-{}", std::process::id()));
        let (mut app, events) = App::headless(AppDirs::under(&root), Settings::default());
        app.new_contact_pending = true;
        app.sticker_import_pending = true;
        events.send(Event::Error("unrelated".into())).unwrap();
        events
            .send(Event::Stickers {
                saved: Vec::new(),
                packs: Vec::new(),
                recent: Vec::new(),
            })
            .unwrap();
        app.handle_events();
        assert!(app.new_contact_pending);
        assert!(app.sticker_import_pending);

        events.send(Event::ContactFailed("x".into())).unwrap();
        events
            .send(Event::StickerImportFinished { error: None })
            .unwrap();
        app.handle_events();
        assert!(!app.new_contact_pending);
        assert!(!app.sticker_import_pending);
    }

    #[test]
    fn toasts_keep_the_newest_four_and_fold_repeats() {
        let mut app = app();
        for n in 1..=6 {
            if n % 2 == 0 {
                app.toast_error(format!("error {n}"));
            } else {
                app.toast(format!("info {n}"));
            }
        }
        let shown: Vec<_> = app.toasts.iter().map(|t| t.message.as_str()).collect();
        assert_eq!(shown, ["info 3", "error 4", "info 5", "error 6"]);

        app.toasts.clear();
        for _ in 0..3 {
            app.toast_error("Not connected to WhatsApp");
        }
        app.toast("Copied");
        let shown: Vec<_> = app.toasts.iter().map(|t| t.message.as_str()).collect();
        assert_eq!(shown, ["Not connected to WhatsApp", "Copied"]);
    }

    #[test]
    fn switching_chats_discards_staged_attachments() {
        let mut app = app();
        app.chats
            .push(Chat::new("1@s.whatsapp.net".into(), "Ada".into()));
        app.chats
            .push(Chat::new("2@s.whatsapp.net".into(), "Bob".into()));
        app.open_chat("1@s.whatsapp.net".into());
        app.stage_files(vec![PathBuf::from("/tmp/a.txt")]);
        app.open_chat("1@s.whatsapp.net".into());
        assert_eq!(app.pending.len(), 1, "reopening the same chat keeps them");
        assert!(app.toasts.is_empty());

        app.open_chat("2@s.whatsapp.net".into());
        assert!(app.pending.is_empty());
        assert_eq!(
            app.toasts.last().map(|toast| toast.message.as_str()),
            Some("Unsent attachments discarded")
        );
    }

    #[test]
    fn closing_the_chat_or_unlinking_discards_staged_attachments() {
        let mut app = app();
        let ctx = egui::Context::default();
        app.chats
            .push(Chat::new("1@s.whatsapp.net".into(), "Ada".into()));
        app.open_chat("1@s.whatsapp.net".into());
        app.stage_files(vec![PathBuf::from("/tmp/a.txt")]);
        app.apply(Action::CloseChat, &ctx);
        assert!(app.pending.is_empty());

        app.open_chat("1@s.whatsapp.net".into());
        app.stage_files(vec![PathBuf::from("/tmp/a.txt")]);
        app.toasts.clear();
        app.handle_link(LinkStatus::LoggedOut);
        assert!(app.pending.is_empty());
        assert_eq!(app.toasts.len(), 1, "only the unlink notice");
    }

    #[test]
    fn editing_and_staged_attachments_exclude_each_other() {
        let mut app = app();
        let ctx = egui::Context::default();
        let chat = "491700000001@s.whatsapp.net";
        app.open_chat = Some(chat.into());
        let mut own = message(chat, "m1", 1);
        own.from_me = true;
        let mut conversation = Conversation::default();
        conversation.merge(vec![own], false);
        app.conversations.insert(chat.into(), conversation);

        app.stage_files(vec![PathBuf::from("/tmp/a.txt")]);
        app.apply(Action::Edit("m1".into()), &ctx);
        assert!(app.editing.is_none());
        assert!(app.composer.is_empty());

        app.pending.clear();
        app.apply(Action::Edit("m1".into()), &ctx);
        assert_eq!(app.editing.as_deref(), Some("m1"));
        app.stage_files(vec![PathBuf::from("/tmp/a.txt")]);
        app.apply(
            Action::PasteImage {
                width: 1,
                height: 1,
                rgba: vec![0; 4],
                source: None,
            },
            &ctx,
        );
        assert!(app.pending.is_empty());
        assert_eq!(app.editing.as_deref(), Some("m1"));
        assert_eq!(app.composer, "m1");
        assert!(
            app.toasts
                .iter()
                .any(|toast| toast.message == "Finish editing before adding attachments")
        );
    }

    #[test]
    fn replying_is_ignored_while_attachments_are_staged() {
        let mut app = app();
        let ctx = egui::Context::default();
        app.open_chat = Some("491700000001@s.whatsapp.net".into());
        app.stage_files(vec![PathBuf::from("/tmp/a.txt")]);
        app.apply(Action::Reply("m1".into()), &ctx);
        assert!(app.reply_to.is_none());
    }

    #[test]
    fn matching_contacts_are_people_not_yet_talked_to() {
        let mut app = app();
        app.me = Some("490000000000@s.whatsapp.net".into());
        let contact = |id: &str, name: &str| crate::model::Contact {
            id: id.into(),
            full_name: Some(name.into()),
            push_name: None,
        };
        // Exclude contacts that already have chats.
        app.contacts.insert(
            "491700000001@s.whatsapp.net".into(),
            contact("491700000001@s.whatsapp.net", "Ada Lovelace"),
        );
        app.chats.push(Chat::new(
            "491700000001@s.whatsapp.net".into(),
            "Ada Lovelace".into(),
        ));
        // Include contacts without chats.
        app.contacts.insert(
            "491700000002@s.whatsapp.net".into(),
            contact("491700000002@s.whatsapp.net", "Adele Goldberg"),
        );
        // Exclude groups and our own id.
        app.contacts
            .insert("12345@g.us".into(), contact("12345@g.us", "Adventurers"));
        app.contacts.insert(
            "490000000000@s.whatsapp.net".into(),
            contact("490000000000@s.whatsapp.net", "Adah Me"),
        );
        app.search = "ad".into();
        let names: Vec<&str> = app
            .matching_contacts()
            .iter()
            .filter_map(|contact| contact.display_name())
            .collect();
        assert_eq!(names, vec!["Adele Goldberg"]);
        // Match phone-number digits.
        app.search = "491700000002".into();
        assert_eq!(app.matching_contacts().len(), 1);
        app.search = String::new();
        assert!(app.matching_contacts().is_empty());
    }

    #[test]
    fn visible_chats_pin_first_and_filter() {
        let mut app = app();
        let mut a = Chat::new("1@s.whatsapp.net".into(), "Ada".into());
        a.last_activity = 10;
        let mut b = Chat::new("2@s.whatsapp.net".into(), "Bob".into());
        b.last_activity = 20;
        let mut c = Chat::new("3@s.whatsapp.net".into(), "Cy".into());
        c.last_activity = 5;
        c.pinned = true;
        let mut d = Chat::new("4@s.whatsapp.net".into(), "Dee".into());
        d.archived = true;
        app.chats = vec![b, a, c, d];
        let names: Vec<&str> = app
            .visible_chats()
            .iter()
            .map(|chat| chat.name.as_str())
            .collect();
        assert_eq!(names, vec!["Cy", "Bob", "Ada"]);
        app.search = "ad".into();
        let names: Vec<&str> = app
            .visible_chats()
            .iter()
            .map(|chat| chat.name.as_str())
            .collect();
        assert_eq!(names, vec!["Ada"]);
        app.search.clear();
        app.show_archived = true;
        assert_eq!(app.visible_chat_indices(), vec![3]);
        app.search = "dEe".into();
        app.show_archived = false;
        assert_eq!(
            app.visible_chat_indices(),
            vec![3],
            "search includes archived chats"
        );
        app.search = "2".into();
        assert_eq!(
            app.visible_chat_indices(),
            vec![0],
            "phone search is preserved"
        );
        app.search.clear();
        app.chats[1].last_activity = 20;
        assert_eq!(
            app.visible_chat_indices(),
            vec![2, 0, 1],
            "equal timestamps keep their order"
        );
    }

    #[test]
    fn our_own_chat_is_found_as_me_and_by_our_name() {
        let mut app = app();
        app.me = Some("15550001111@s.whatsapp.net".into());
        app.me_name = Some("Erlin".into());
        app.chats = vec![
            Chat::new("15550001111@s.whatsapp.net".into(), "You".into()),
            Chat::new("1@s.whatsapp.net".into(), "Meti".into()),
            Chat::new("2@s.whatsapp.net".into(), "Bob".into()),
        ];
        let found = |app: &mut App, query: &str| {
            app.search = query.into();
            app.visible_chats()
                .iter()
                .map(|chat| chat.name.clone())
                .collect::<Vec<_>>()
        };
        assert_eq!(found(&mut app, "you"), vec!["You"]);
        assert_eq!(found(&mut app, " ME "), vec!["You", "Meti"]);
        assert_eq!(found(&mut app, "erl"), vec!["You"]);
        assert_eq!(found(&mut app, "bob"), vec!["Bob"]);
        // Only our own chat answers to "me" or our name.
        app.me = Some("9@s.whatsapp.net".into());
        assert_eq!(found(&mut app, "erlin"), Vec::<String>::new());
        assert_eq!(found(&mut app, "me"), vec!["Meti"]);
    }

    #[test]
    fn opening_a_chat_keeps_drafts_apart() {
        let mut app = app();
        app.chats
            .push(Chat::new("1@s.whatsapp.net".into(), "Ada".into()));
        app.chats
            .push(Chat::new("2@s.whatsapp.net".into(), "Bob".into()));
        app.open_chat("1@s.whatsapp.net".into());
        app.composer = "hello ada".into();
        app.open_chat("2@s.whatsapp.net".into());
        assert_eq!(app.composer, "");
        app.open_chat("1@s.whatsapp.net".into());
        assert_eq!(app.composer, "hello ada");
        assert_eq!(app.settings.last_chat.as_deref(), Some("1@s.whatsapp.net"));
    }

    #[test]
    fn selected_mentions_become_wire_tokens_and_context_jids() {
        let mut app = app();
        let chat_id = "123@g.us";
        let member = "491702222222@s.whatsapp.net";
        let mut chat = Chat::new(chat_id.into(), "Group".into());
        chat.participants.push(member.into());
        app.chats.push(chat);
        app.composer_mentions.push(ComposerMention {
            id: member.into(),
            name: "Mira Example".into(),
        });

        let (text, mentions) = app.encode_composer_mentions(chat_id, "hello @Mira Example".into());

        assert_eq!(text, "hello @491702222222");
        assert_eq!(mentions, vec![member]);
    }

    #[test]
    fn existing_wire_mentions_survive_an_edit() {
        let mut app = app();
        let chat_id = "123@g.us";
        let member = "491702222222@s.whatsapp.net";
        let mut chat = Chat::new(chat_id.into(), "Group".into());
        chat.participants.push(member.into());
        app.chats.push(chat);

        let (text, mentions) = app.encode_composer_mentions(chat_id, "still @491702222222!".into());

        assert_eq!(text, "still @491702222222!");
        assert_eq!(mentions, vec![member]);
    }

    #[test]
    fn editing_a_selected_name_drops_its_mention() {
        let mut app = app();
        let chat_id = "123@g.us";
        let member = "491702222222@s.whatsapp.net";
        let mut chat = Chat::new(chat_id.into(), "Group".into());
        chat.participants.push(member.into());
        app.chats.push(chat);
        app.composer_mentions.push(ComposerMention {
            id: member.into(),
            name: "Mira".into(),
        });

        let (text, mentions) = app.encode_composer_mentions(chat_id, "hello @Miranda".into());

        assert_eq!(text, "hello @Miranda");
        assert!(mentions.is_empty());
    }

    #[test]
    fn returning_to_a_conversation_refocuses_the_composer() {
        let mut app = app();
        let ctx = egui::Context::default();
        app.open_chat = Some("1@s.whatsapp.net".into());
        app.page = Page::Settings;

        app.apply(Action::Open(Page::Chats), &ctx);

        assert!(app.focus_composer);
    }

    #[test]
    fn recreating_the_window_refocuses_the_composer() {
        let mut app = app();
        let ctx = egui::Context::default();
        app.open_chat = Some("1@s.whatsapp.net".into());

        app.attach(&ctx);

        assert!(app.focus_composer);
    }

    #[test]
    fn returning_to_a_conversation_does_not_interrupt_search() {
        let mut app = app();
        let ctx = egui::Context::default();
        app.open_chat = Some("1@s.whatsapp.net".into());
        app.page = Page::Settings;
        app.search = "ada".into();

        app.apply(Action::Open(Page::Chats), &ctx);

        assert!(!app.focus_composer);

        app.search.clear();
        ctx.memory_mut(|memory| memory.request_focus(egui::Id::new("chat-search")));
        app.dialog = Some(Dialog::About);
        app.apply(Action::CloseDialog, &ctx);
        assert!(!app.focus_composer);
    }

    #[test]
    fn names_fall_back_from_contacts_to_phones() {
        let mut app = app();
        app.contacts.insert(
            "1@s.whatsapp.net".into(),
            Contact {
                id: "1@s.whatsapp.net".into(),
                full_name: Some("Ada".into()),
                push_name: None,
            },
        );
        assert_eq!(app.display_name("1@s.whatsapp.net"), "Ada");
        assert_eq!(
            app.display_name("393331234567@s.whatsapp.net"),
            "+39 333 123 456 7"
        );
        assert_eq!(app.display_name("42@lid"), "Unknown");
        app.contacts.insert(
            "42@lid".into(),
            Contact {
                id: "42@lid".into(),
                full_name: None,
                push_name: Some("Bob".into()),
            },
        );
        assert_eq!(app.display_name("42@lid"), "~Bob");
        app.me = Some("42@lid".into());
        assert_eq!(app.display_name("42@lid"), "You");
    }
}

#[cfg(test)]
mod name_tests {
    use super::*;
    use crate::model::{Contact, Content, Delivery, MentionRef};

    fn app() -> App {
        let root = std::env::temp_dir().join(format!("whatsapp-names-{}", std::process::id()));
        let (mut app, _events) = App::headless(AppDirs::under(&root), Settings::default());
        app.me = Some("15550001111@s.whatsapp.net".into());
        app.me_name = Some("Carmine".into());
        app.contacts.insert(
            "1@s.whatsapp.net".into(),
            Contact {
                id: "1@s.whatsapp.net".into(),
                full_name: Some("Ada Lovelace".into()),
                push_name: Some("Ada".into()),
            },
        );
        app.contacts.insert(
            "2@s.whatsapp.net".into(),
            Contact {
                id: "2@s.whatsapp.net".into(),
                full_name: None,
                push_name: Some("Bob".into()),
            },
        );
        app
    }

    #[test]
    fn the_setting_picks_the_source_and_the_other_fills_in() {
        let mut app = app();
        assert_eq!(app.display_name("1@s.whatsapp.net"), "Ada Lovelace");
        assert_eq!(app.display_name("2@s.whatsapp.net"), "~Bob");
        app.settings.names_from_contacts = false;
        assert_eq!(app.display_name("1@s.whatsapp.net"), "Ada");
        assert_eq!(app.display_name("2@s.whatsapp.net"), "Bob");
        assert_eq!(
            app.display_name_or("3@s.whatsapp.net", Some("Cy")),
            "Cy",
            "a name the message carried, for someone unknown"
        );
    }

    #[test]
    fn member_names_are_cached_until_an_event_or_setting_changes_them() {
        let root = std::env::temp_dir().join(format!("whatsapp-members-{}", std::process::id()));
        let (mut app, events) = App::headless(AppDirs::under(&root), Settings::default());
        let named = self::app();
        app.me = named.me.clone();
        app.contacts = named.contacts.clone();
        let mut group = Chat::new("g@g.us".into(), "Group".into());
        group.participants = vec![
            "15550001111@s.whatsapp.net".into(),
            "3@s.whatsapp.net".into(),
            "1@s.whatsapp.net".into(),
            "2@s.whatsapp.net".into(),
        ];
        app.chats.push(group.clone());

        let first = app.member_names(&group);
        assert_eq!(first.list, app.participant_list(&group));
        assert_eq!(first.subtitle, app.participant_names(&group));
        assert_eq!(
            first.subtitle,
            format!("Ada, Bob, {}, You", crate::util::phone("3"))
        );
        assert!(
            std::sync::Arc::ptr_eq(&first, &app.member_names(&group)),
            "a frame without events reuses the resolved names"
        );

        events
            .send(Event::Contacts(vec![Contact {
                id: "3@s.whatsapp.net".into(),
                full_name: Some("Cyd Charisse".into()),
                push_name: None,
            }]))
            .unwrap();
        app.handle_events();
        let renamed = app.member_names(&group);
        assert!(!std::sync::Arc::ptr_eq(&first, &renamed));
        assert_eq!(renamed.subtitle, "Ada, Bob, Cyd, You");
        assert_eq!(
            app.mention_candidates(&group, "cy"),
            vec![("3@s.whatsapp.net".to_owned(), "Cyd Charisse".to_owned())]
        );

        app.settings.names_from_contacts = false;
        let public = app.member_names(&group);
        assert_eq!(public.subtitle, app.participant_names(&group));
        assert!(public.list.iter().any(|(_, name)| name == "Ada"));
        assert_eq!(app.member_names.len(), 1, "stale entries are dropped");
    }

    #[test]
    fn member_order_ignores_case_and_the_profile_name_marker() {
        let mut app = app();
        for (id, name) in [("4", "bea"), ("5", "Al"), ("6", "carl"), ("7", "Bea")] {
            app.contacts.insert(
                format!("{id}@s.whatsapp.net"),
                Contact {
                    id: format!("{id}@s.whatsapp.net"),
                    full_name: None,
                    push_name: Some(name.into()),
                },
            );
        }
        let mut group = Chat::new("g@g.us".into(), "Group".into());
        group.participants = ["4", "5", "1", "6", "7", "2"]
            .iter()
            .map(|id| format!("{id}@s.whatsapp.net"))
            .collect();
        let names: Vec<String> = app
            .participant_list(&group)
            .into_iter()
            .map(|(_, name)| name)
            .collect();
        assert_eq!(
            names,
            ["Ada Lovelace", "~Al", "~bea", "~Bea", "~Bob", "~carl"],
            "stable for equal keys"
        );
        assert_eq!(
            app.participant_names(&group),
            "Ada, Al, bea, Bea, Bob, carl"
        );
    }

    #[test]
    fn unsaved_direct_chats_prefer_the_number_but_keep_profile_name_choice() {
        let mut app = app();
        let chat = Chat::new("2@s.whatsapp.net".into(), "~Bob".into());
        assert_eq!(app.chat_title(&chat), crate::util::phone("2"));
        let saved = Chat::new("1@s.whatsapp.net".into(), "old name".into());
        assert_eq!(app.chat_title(&saved), "Ada Lovelace");
        app.settings.names_from_contacts = false;
        assert_eq!(app.chat_title(&chat), "Bob");
        assert_eq!(app.chat_title(&saved), "Ada");
    }

    #[test]
    fn mentions_use_our_own_name_and_previews_resolve_tokens() {
        let app = app();
        assert_eq!(app.mention_name("15550001111@s.whatsapp.net"), "Carmine");
        assert_eq!(app.display_name("15550001111@s.whatsapp.net"), "You");
        assert_eq!(
            app.resolve_mention_tokens("palestra oggi? @15550001111 e @1 ?"),
            "palestra oggi? @Carmine e @1 ?",
            "a short number is not a mention"
        );
        let mut message = Message {
            id: "m".into(),
            chat: "1@s.whatsapp.net".into(),
            sender: "1@s.whatsapp.net".into(),
            sender_name: None,
            from_me: false,
            timestamp: 0,
            content: Content::text("ciao @15550001111"),
            status: Delivery::None,
            delivered_at: None,
            read_at: None,
            quoted: None,
            reactions: Vec::new(),
            edited: false,
            mentions: vec![MentionRef {
                user: "15550001111".into(),
                id: "15550001111@s.whatsapp.net".into(),
            }],
            forwarded: false,
            thumbnail: None,
        };
        assert_eq!(app.message_text(&message), "ciao @Carmine");
        message.content = Content::text("Edited: @987654321012345 thanks 🙌");
        message.edited = true;
        message.mentions = vec![MentionRef {
            user: "987654321012345".into(),
            id: "1@s.whatsapp.net".into(),
        }];
        assert_eq!(
            app.message_text(&message),
            "Edited: @Ada Lovelace thanks 🙌"
        );
    }

    #[test]
    fn replaced_or_removed_avatar_forgets_the_old_image() {
        let root = std::env::temp_dir().join(format!("whatsapp-app-{}", std::process::id()));
        let (mut app, events) = App::headless(AppDirs::under(&root), Settings::default());
        let path = PathBuf::from("/tmp/avatars/peer.jpg");
        let forgets = |app: &App| {
            app.actions
                .iter()
                .filter(|action| matches!(action, Action::ForgetAvatar(old) if *old == path))
                .count()
        };
        let avatar = |path: Option<PathBuf>| Event::Avatar {
            id: "peer@s.whatsapp.net".into(),
            full: false,
            path,
        };
        events.send(avatar(Some(path.clone()))).unwrap();
        app.handle_events();
        assert_eq!(forgets(&app), 0, "the first picture has nothing to forget");
        events.send(avatar(Some(path.clone()))).unwrap();
        app.handle_events();
        assert_eq!(forgets(&app), 1, "a rewrite of the same file reloads it");
        events.send(avatar(None)).unwrap();
        app.handle_events();
        assert_eq!(forgets(&app), 2, "a removal drops the old image too");
        events.send(avatar(Some(path.clone()))).unwrap();
        app.handle_events();
        assert_eq!(forgets(&app), 2);
    }
}
