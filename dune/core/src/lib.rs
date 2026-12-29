//! Desktop compatibility layer. The Dune host owns the window and inbox.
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

use clap::Parser;
use paint::Hooks;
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

#[derive(Parser)]
#[command(
    name = "whatsapp",
    version,
    about = "Native WhatsApp companion for Apple Silicon"
)]
struct Options {
    #[command(subcommand)]
    command: Option<whatsapp::agent::CliCommand>,
    #[arg(long,default_value="metal",value_parser=["metal","open-gl"])]
    renderer: String,
    #[arg(short, long)]
    verbose: bool,
    #[arg(long)]
    demo: bool,
    #[arg(long)]
    demo_macos: bool,
    #[arg(long)]
    demo_size: Option<String>,
    #[arg(long)]
    demo_page: Option<String>,
    #[arg(long)]
    demo_shot: Option<std::path::PathBuf>,
    #[arg(long)]
    demo_shot_delay: Option<u64>,
}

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
    if cfg!(feature = "fixture") { 138 } else { 137 }
}

// Invoked before the host starts AppKit. The read-only archive agent and
// explicitly requested renderer-recovery path never construct a Dune window.
#[unsafe(no_mangle)]
pub extern "C" fn wa_prepare(text: whatsapp::desktop_text::Engine) -> u32 {
    if !whatsapp::desktop_text::install(text) {
        return 70;
    }
    let args = std::env::args().skip(1).collect::<Vec<_>>();
    let demo = args
        .iter()
        .take_while(|a| a.as_str() != "agent")
        .any(|a| a == "--demo" || a.starts_with("--demo-"));
    if cfg!(feature = "fixture") != demo && args.first().is_none_or(|s| s != "agent") {
        return 64;
    }
    if !args.iter().any(|s| s == "agent")
        && (args
            .windows(2)
            .any(|pair| pair[0] == "--renderer" && pair[1] == "open-gl")
            || args.iter().any(|a| {
                a == "--renderer=open-gl"
                    || a.starts_with("--demo-tour")
                    || a.starts_with("--demo-benchmark")
            }))
    {
        if cfg!(feature = "fixture")
            && !args.iter().any(|a| {
                a == "--demo" || a == "--demo-tour" || a == "--demo-benchmark" || a == "--demo-shot"
            })
        {
            return 64;
        }
        return u32::from(whatsapp::recovery::run().is_err());
    }
    let options = Options::parse();
    // Headless reads bypass this library. Clap remains authoritative for
    // diagnostics. Never turn an unrecognized headless invocation into a GUI.
    if options.command.is_some() {
        return 64;
    }
    if demo != cfg!(feature = "fixture") {
        return 64;
    }
    #[cfg(feature = "fixture")]
    if options.demo_page.as_deref() == Some("dune-history-db") {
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
    #[cfg(feature = "fixture")]
    if options.demo_page.as_deref() == Some("dune-preview") {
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
        let page = Options::parse().demo_page;
        if page.as_deref() == Some("dune-markup") {
            whatsapp::markup::verify();
            whatsapp::transcript::verify();
            whatsapp::desktop_text::verify();
            whatsapp::ui::conversation::host::verify(layout);
        }
        whatsapp::demo::apply_flags(&mut app, page.as_deref());
        match page.as_deref() {
            Some("shortcuts,dune-enter") => app.settings.enter_sends = false,
            Some("chat-search,dune-keys") => {
                // Repeat a known local hit to exercise scrolling without
                // loading more history or triggering an archive lookup.
                let sample = app.chat_search.hits.first().unwrap().clone();
                app.chat_search.hits = vec![sample; 24];
            }
            Some("dune-suggestions") => replay::verify_picker(layout, &dir),
            Some("dune-inbox") => {
                App::verify_directory();
                whatsapp::ui::chats::verify_inbox();
            }
            Some("dune-media") => {
                whatsapp::animation::diagnostics::check_playback();
                whatsapp::ui::conversation::host::verify_cards();
                replay::media(layout, &dir);
                whatsapp::demo::apply_flags(&mut app, Some("tiktok-photos"));
            }
            Some("dune-sheets") => {
                whatsapp::ui::dialogs::verify_sheets();
                app.dialog = Some(whatsapp::model::Dialog::Forward {
                    chat: app.open_chat.clone().unwrap(),
                    message: "ada-link".into(),
                });
            }
            Some("dune-paging") => App::verify_paging(&dir),
            Some("dune-window") => replay::verify_window(layout, &dir),
            Some("dune-copy") => replay::verify_copy(layout, &dir),
            Some("dune-drops") => replay::verify_drops(hooks.drop_policy, &dir),
            Some("dune-controls") => {
                replay::verify(layout, &dir);
                app.actions.push(Action::Reply("ada-link".into()));
            }
            Some("dune-edit") => app.actions.push(Action::Edit("ada-link".into())),
            Some("dune-read-only") => {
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
    // The left pane is a Dune view. The existing chat component is rendered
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
