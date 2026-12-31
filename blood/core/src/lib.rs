//! Desktop compatibility layer. The Blood host owns the window and inbox.
//! Existing App actions, background loop and rich conversation renderer share
//! one state object and one worker for the entire lifetime of the process.
//! No protocol types or pairing strings cross the ABI. Text processing uses
//! borrowed scratch buffers for a single layout or copy operation.
mod catalog;
mod conversation;
mod events;
mod inbox;
mod paint;
mod preferences;
#[cfg(feature = "fixture")]
mod replay;

use paint::Hooks;
use serde::Deserialize;
use serde_json::{Value as V, json};
use std::{
    cell::RefCell,
    time::{Duration, Instant},
};
use whatsapp::{
    app::App,
    backend::Waker,
    model::{Action, Dialog, Page},
    paths::AppDirs,
    settings::Settings,
    single_instance,
};

#[derive(Deserialize)]
struct Launch {
    fixture: bool,
    recovery: bool,
    #[serde(flatten)]
    options: whatsapp::recovery::Cli,
}

#[cfg(feature = "fixture")]
static PAGE: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
#[cfg(not(feature = "fixture"))]
static VERBOSE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();

struct Session {
    app: App,
    ctx: egui::Context,
    waker: Waker,
    _guard: Option<single_instance::Guard>,
    pending: egui::RawInput,
    hooks: Hooks,
    layout: whatsapp::ui::conversation::host::ConversationLayout,
    visible: bool,
    sidebar: bool,
    blocked: bool,
    details: bool,
    contacts: Vec<String>,
    state: V,
    refresh: Instant,
    deferred_refresh: bool,
    dirty: bool,
    focused: bool,
    launched: Instant,
    #[cfg(feature = "fixture")]
    _fixture: std::sync::mpsc::Sender<whatsapp::backend::Event>,
}
thread_local!(static DESKTOP: RefCell<Option<Session>>=const{RefCell::new(None)});

fn borrowed(f: impl FnOnce(&mut Session)) {
    DESKTOP.with(|slot| {
        if let Ok(mut slot) = slot.try_borrow_mut()
            && let Some(desktop) = slot.as_mut()
        {
            f(desktop);
        }
    });
}

#[unsafe(no_mangle)]
pub extern "C" fn wa_abi() -> u32 {
    if cfg!(feature = "fixture") { 142 } else { 141 }
}

/// Called before AppKit starts. The host selects the core and supplies
/// a fully parsed launch plan. Help and agent commands never reach here.
///
/// # Safety
/// The host borrows a readable launch buffer for the duration of this call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn wa_prepare(
    text: whatsapp::desktop_text::Engine,
    worker: whatsapp::backend::desktop::Engine,
    data: *const u8,
    len: usize,
) -> u32 {
    if data.is_null() || len == 0 || len > isize::MAX as usize {
        return 64;
    }
    // SAFETY: The synchronous host owns the buffer until wa_prepare returns.
    let bytes = unsafe { std::slice::from_raw_parts(data, len) };
    let Ok(Launch {
        fixture,
        recovery,
        options,
    }) = serde_json::from_slice(bytes)
    else {
        return 64;
    };
    if fixture != cfg!(feature = "fixture") || (recovery && fixture != options.offline()) {
        return 64;
    }
    if !whatsapp::backend::desktop::install(worker) {
        return 70;
    }
    #[cfg(feature = "fixture")]
    if !recovery && options.demo_page.as_deref() == Some("blood-history-db") {
        return match whatsapp::archive::history::compare() {
            Ok(result) => {
                println!("{result}");
                0
            }
            Err(error) => {
                eprintln!("Offline history comparison failed: {error}");
                1
            }
        };
    }
    if !whatsapp::desktop_text::install(text) {
        return 70;
    }
    if recovery {
        return u32::from(whatsapp::recovery::run_with(options).is_err());
    }
    #[cfg(feature = "fixture")]
    if options.demo_page.as_deref() == Some("blood-preview") {
        return match whatsapp::animation::diagnostics::compare_playback() {
            Ok(result) => {
                println!("{result}");
                0
            }
            Err(error) => {
                eprintln!("Offline preview check failed: {error}");
                1
            }
        };
    }
    #[cfg(feature = "fixture")]
    let _ = PAGE.set(options.demo_page);
    #[cfg(not(feature = "fixture"))]
    let _ = VERBOSE.set(options.verbose);
    255
}

#[unsafe(no_mangle)]
pub extern "C" fn wa_start(hooks: Hooks) -> u32 {
    let Some(engine) = whatsapp::desktop_text::current() else {
        return 70;
    };
    let layout = engine.layout;
    if DESKTOP.with(|slot| slot.borrow().is_some()) {
        return 1;
    }
    let waker = Waker::default();
    #[cfg(feature = "fixture")]
    let (mut app, guard, events) = {
        let dir = std::env::temp_dir().join(format!(
            "whatsapp-demo-{}-{}",
            std::process::id(),
            jiff::Timestamp::now().as_nanosecond()
        ));
        if std::fs::create_dir(&dir).is_err() {
            return 1;
        }
        let dirs = AppDirs::under(&dir);
        if dirs.ensure().is_err() {
            return 1;
        }
        let (mut app, events) = App::headless(dirs, Settings::default());
        whatsapp::demo::populate(&mut app);
        let page = PAGE.get().cloned().flatten();
        if page.as_deref() == Some("blood-markup") {
            whatsapp::markup::verify();
            whatsapp::transcript::verify();
            whatsapp::desktop_text::verify();
            whatsapp::ui::conversation::host::verify(layout);
        }
        whatsapp::demo::apply_flags(&mut app, page.as_deref());
        match page.as_deref() {
            Some("shortcuts,blood-enter") => app.settings.enter_sends = false,
            Some("chat-search,blood-keys") => {
                // Repeat a known local hit to exercise scrolling without
                // loading more history or triggering an archive lookup.
                let sample = app.chat_search.hits.first().unwrap().clone();
                app.chat_search.hits = vec![sample; 24];
            }
            Some("blood-suggestions") => replay::verify_picker(layout, &dir),
            Some("blood-inbox") => {
                App::verify_directory();
                whatsapp::ui::chats::verify_inbox();
            }
            Some("blood-media") => {
                whatsapp::animation::diagnostics::check_playback();
                whatsapp::ui::conversation::host::verify_cards();
                replay::media(layout, &dir);
                whatsapp::demo::apply_flags(&mut app, Some("tiktok-photos"));
            }
            Some("blood-sheets") => {
                whatsapp::ui::dialogs::verify_sheets();
                app.dialog = Some(whatsapp::model::Dialog::Forward {
                    chat: app.open_chat.clone().unwrap(),
                    message: "ada-link".into(),
                });
            }
            Some("blood-paging") => App::verify_paging(&dir),
            Some("blood-window") => replay::verify_window(layout, &dir),
            Some("blood-copy") => replay::verify_copy(layout, &dir),
            Some("blood-drops") => replay::verify_drops(hooks.drop_policy, &dir),
            Some("blood-controls") => {
                replay::verify(layout, &dir);
                app.actions.push(Action::Reply("ada-link".into()));
            }
            Some("blood-edit") => app.actions.push(Action::Edit("ada-link".into())),
            Some("blood-read-only") => {
                let id = app.open_chat.as_ref().unwrap();
                app.chats
                    .iter_mut()
                    .find(|chat| &chat.id == id)
                    .unwrap()
                    .read_only = true;
            }
            _ => {}
        }
        (app, None, events)
    };
    #[cfg(not(feature = "fixture"))]
    let (mut app, guard) = {
        let guard = match single_instance::acquire(&waker) {
            single_instance::Outcome::Only(guard) => guard,
            single_instance::Outcome::Surfaced => return 2,
        };
        let dirs = AppDirs::discover();
        if dirs
            .adopt_previous_names()
            .and_then(|_| dirs.ensure())
            .is_err()
        {
            return 1;
        }
        whatsapp::recovery::init_desktop(&dirs, VERBOSE.get().copied().unwrap_or(false), false);
        let settings = Settings::load(&dirs.settings_file());
        let mut app = App::new(
            &waker,
            dirs,
            settings,
            whatsapp::app::AppOptions { tray: true },
        );
        app.set_remote_control(&guard);
        (app, Some(guard))
    };
    let ctx = egui::Context::default();
    let wake = hooks.wake;
    ctx.set_request_repaint_callback(move |info| {
        wake(info.delay.as_millis().min(u64::MAX as u128) as u64)
    });
    waker.attach(&ctx);
    app.attach(&ctx);
    // The left pane is a Blood view. The existing chat component is rendered
    // into the remaining rectangle and always sees a collapsed stock sidebar.
    let sidebar = app.sidebar_visible;
    app.sidebar_visible = false;
    let desktop = Session {
        app,
        ctx,
        waker,
        _guard: guard,
        pending: Default::default(),
        hooks,
        layout,
        sidebar,
        visible: true,
        blocked: false,
        details: false,
        contacts: Vec::new(),
        state: V::Null,
        refresh: Instant::now(),
        deferred_refresh: false,
        dirty: true,
        focused: false,
        launched: Instant::now(),
        #[cfg(feature = "fixture")]
        _fixture: events,
    };
    DESKTOP.with(|slot| *slot.borrow_mut() = Some(desktop));
    0
}

#[unsafe(no_mangle)]
pub extern "C" fn wa_stop() {
    DESKTOP.with(|slot| {
        if let Some(mut s) = slot.borrow_mut().take() {
            s.waker.detach();
            s.app.window_gone();
            s.app.shutdown();
        }
    });
}

#[unsafe(no_mangle)]
pub extern "C" fn wa_step(width: f32, height: f32, scale: f32, flags: u32) {
    if width < 1. || height < 1. || scale < 1. {
        return;
    }
    borrowed(|s| s.step(width, height, scale, flags));
}
impl Session {
    fn step(&mut self, width: f32, height: f32, scale: f32, flags: u32) {
        let visible = flags & 1 != 0;
        let focused = flags & 2 != 0;
        if visible != self.visible {
            if visible {
                self.waker.attach(&self.ctx);
                self.app.attach(&self.ctx);
            } else {
                self.app.window_gone();
                self.waker.detach();
            }
            self.visible = visible;
        }
        let mut raw = std::mem::take(&mut self.pending);
        raw.focused = focused;
        raw.max_texture_side = Some(8192);
        let zoom = self.ctx.zoom_factor();
        raw.screen_rect = Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(width, height) / zoom,
        ));
        raw.time = Some(self.launched.elapsed().as_secs_f64());
        raw.system_theme = Some(if flags & 4 != 0 {
            egui::Theme::Dark
        } else {
            egui::Theme::Light
        });
        if self.focused != focused {
            self.focused = focused;
            raw.events.push(egui::Event::WindowFocused(focused));
        }
        let viewport = raw.viewports.get_mut(&egui::ViewportId::ROOT).unwrap();
        viewport.native_pixels_per_point = Some(scale);
        viewport.focused = Some(focused);
        viewport.fullscreen = Some(flags & 8 != 0);
        viewport.minimized = Some(!visible);
        let logic = self.ctx.run_logic(&raw, |ctx| {
            whatsapp::animation::wake_on_time(ctx);
            self.app.background_frame(ctx);
        });
        self.hooks.platform(logic.platform_output);
        for commands in logic.viewport_commands.values() {
            self.hooks.window(commands);
        }
        self.navigation();
        if visible {
            let regions = if flags & 32 != 0 {
                whatsapp::ui::Hosted::Page
            } else if flags & 16 != 0 {
                whatsapp::ui::Hosted::Conversation(self.layout)
            } else {
                whatsapp::ui::Hosted::None
            };
            whatsapp::ui::host_regions(&self.ctx, regions);
            let output = self.ctx.run_ui(raw, |ui| self.app.frame_ui(ui));
            // Process texture deltas even on host-rendered pages. A dialog
            // can take over this same Metal surface on the next frame.
            self.hooks.draw(&self.ctx, output);
            self.navigation();
        } else {
            (self.hooks.wake)(self.app.background_wait().as_millis().min(500) as u64);
        }
        if self.dirty || Instant::now() >= self.refresh {
            self.hooks.emit(json!({"kind":"catalog"}));
            self.refresh = Instant::now() + Duration::from_millis(160);
            self.dirty = false;
            self.deferred_refresh = false;
        } else if visible && !self.deferred_refresh {
            self.deferred_refresh = true;
            (self.hooks.wake)(
                self.refresh
                    .saturating_duration_since(Instant::now())
                    .as_millis() as u64
                    + 1,
            );
        }
    }
    fn navigation(&mut self) {
        if self.app.quit_requested {
            self.hooks.emit(json!({"kind":"quit"}));
        }
        if self.app.hide_intent {
            self.hooks.emit(json!({"kind":"hide"}));
        }
        if self.app.wants_show {
            self.app.wants_show = false;
            self.hooks.emit(json!({"kind":"show"}));
        }
        if self.details && self.app.page != Page::Settings {
            self.app.settings_search.clear();
            self.details = false;
        }
        if self.app.focus_settings_search && !self.details {
            self.app.focus_settings_search = false;
            self.hooks.emit(json!({"kind":"findPreferences"}));
        }
        if self.app.focus_search {
            self.app.focus_search = false;
            self.sidebar = true;
            self.hooks.emit(json!({"kind":"find"}));
            self.dirty = true;
        } else if self.app.sidebar_visible {
            self.sidebar = !self.sidebar;
            self.dirty = true;
        }
        self.app.sidebar_visible = false;
        let blocked = self.app.dialog.is_some()
            || self.app.image_preview.is_some()
            || self.app.video_preview.is_some();
        if self.blocked != blocked {
            self.blocked = blocked;
            self.dirty = true;
        }
    }
}
