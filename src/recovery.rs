//! Recovery renderer and diagnostics shared with the packaged Blood client.

use crate::{app, backend, paths, settings, single_instance};

#[cfg(any(feature = "standalone", test))]
use clap::Parser;

// env_logger uses target prefixes: `whatsapp=info` also matches the protocol
// crate `whatsapp_rust`. Keep its potentially sensitive diagnostics at warn.
const DEFAULT_LOG_FILTER: &str = "warn,whatsapp=info,whatsapp_rust=warn";

/// A fast, native WhatsApp client.
#[derive(Debug)]
#[cfg_attr(not(feature = "standalone"), derive(serde::Deserialize))]
#[cfg_attr(any(feature = "standalone", test), derive(Parser))]
#[cfg_attr(
    any(feature = "standalone", test),
    command(name = "whatsapp", version, about)
)]
pub struct Cli {
    #[cfg(feature = "standalone")]
    #[cfg_attr(any(feature = "standalone", test), command(subcommand))]
    command: Option<crate::agent::CliCommand>,
    /// Native rendering backend: Metal in a build with --features metal,
    /// otherwise OpenGL. `open-gl` stays available in either build.
    #[cfg_attr(
        any(feature = "standalone", test),
        arg(long, value_enum, default_value_t)
    )]
    #[cfg_attr(not(feature = "standalone"), serde(skip))]
    renderer: crate::renderer::Backend,
    /// Log more from the WhatsApp library.
    #[cfg_attr(any(feature = "standalone", test), arg(short, long))]
    pub verbose: bool,

    /// Start with offline sample chats.
    #[cfg(feature = "demo")]
    #[cfg_attr(any(feature = "standalone", test), arg(long))]
    demo: bool,

    /// Prepare an offline, scripted tour. Press Space to play or replay it.
    #[cfg(feature = "demo")]
    #[cfg_attr(
        any(feature = "standalone", test),
        arg(long, conflicts_with = "demo_page")
    )]
    demo_tour: bool,

    /// Start the tour automatically after this many milliseconds.
    #[cfg(feature = "demo")]
    #[cfg_attr(
        any(feature = "standalone", test),
        arg(long, requires = "demo_tour", value_name = "MS")
    )]
    demo_tour_delay: Option<u64>,

    /// Save pointer and shortcut timing for video captions (demo tour only).
    #[cfg(feature = "demo")]
    #[cfg_attr(
        any(feature = "standalone", test),
        arg(long, requires = "demo_tour", value_name = "PATH")
    )]
    demo_tour_events: Option<std::path::PathBuf>,

    /// Preview macOS content layout on another platform (demo only).
    #[cfg(feature = "demo")]
    #[cfg_attr(any(feature = "standalone", test), arg(long, requires = "demo"))]
    demo_macos: bool,

    /// Demo view: `chat`, `empty`, `settings`, `login`,
    /// `pair`, `shortcuts`, `about`, `info`, `mention`, `light`, `video`, or a comma-separated
    /// mix such as `chat,light`.
    #[cfg(feature = "demo")]
    #[cfg_attr(any(feature = "standalone", test), arg(long))]
    pub demo_page: Option<String>,

    /// Save the demo window as a PNG and exit. Implies `--demo`.
    #[cfg(feature = "demo")]
    #[cfg_attr(any(feature = "standalone", test), arg(long, value_name = "PATH"))]
    demo_shot: Option<std::path::PathBuf>,

    /// Measure continuous repaint of the offline demo, save JSON and exit.
    #[cfg(feature = "demo")]
    #[cfg_attr(any(feature = "standalone", test), arg(long, value_name = "PATH", conflicts_with_all = ["demo_shot", "demo_tour"]))]
    demo_benchmark: Option<std::path::PathBuf>,

    /// Disable offscreen row skipping for offline benchmark comparisons.
    #[cfg(feature = "demo")]
    #[cfg_attr(any(feature = "standalone", test), arg(long, requires = "demo"))]
    demo_full_layout: bool,

    /// Scroll the offline conversation during a benchmark.
    #[cfg(feature = "demo")]
    #[cfg_attr(
        any(feature = "standalone", test),
        arg(long, requires = "demo_benchmark")
    )]
    demo_benchmark_scroll: bool,
    /// Screenshot window size as WxH logical points.
    #[cfg_attr(any(feature = "standalone", test), arg(long, value_name = "WxH"))]
    demo_size: Option<String>,

    /// Delay before taking the screenshot, in milliseconds.
    #[cfg(feature = "demo")]
    #[cfg_attr(
        any(feature = "standalone", test),
        arg(long, value_name = "MS", default_value_t = 1500)
    )]
    demo_shot_delay: u64,
}

/// Initialize session diagnostics and fonts after the single-instance guard
/// and profile migration, before attaching the worker. Archive CLI commands
/// never initialize a desktop session.
pub fn init_desktop(dirs: &paths::AppDirs, verbose: bool, demo: bool) {
    let default_filter = if verbose {
        "info,whatsapp=debug,whatsapp_rust=debug,wacore=debug"
    } else {
        DEFAULT_LOG_FILTER
    };
    let mut logger =
        env_logger::Builder::from_env(env_logger::Env::default().default_filter_or(default_filter));
    // Write desktop-session logs to disk. Demo runs use stderr so they do not
    // replace a live session's log.
    if !demo {
        match std::fs::File::create(dirs.log_file()) {
            Ok(file) => {
                logger.target(env_logger::Target::Pipe(Box::new(Tee(file))));
            }
            Err(error) => eprintln!("not keeping a log file: {error}"),
        }
    }
    let _ = logger.try_init();
    log_panics(dirs.panic_log());
    crate::system_fonts::preload();
}

/// Parse arguments only in the standalone Cargo application.
#[cfg(feature = "standalone")]
pub fn run() -> eframe::Result<()> {
    let mut cli = Cli::parse();
    // Agent reads never start a linked session, change read receipts, migrate
    // storage, touch the app log or participate in the GUI instance guard.
    if let Some(command) = cli.command.take() {
        if crate::agent::run_cli(command).is_err() {
            std::process::exit(1);
        }
        return Ok(());
    }
    run_with(cli)
}

impl Cli {
    /// Detached renderer sessions may never open a linked account.
    pub fn offline(&self) -> bool {
        #[cfg(feature = "demo")]
        return self.demo
            || self.demo_shot.is_some()
            || self.demo_tour
            || self.demo_benchmark.is_some();
        #[cfg(not(feature = "demo"))]
        false
    }
}

/// Open the explicit recovery renderer with the host's validated settings.
pub fn run_with(cli: Cli) -> eframe::Result<()> {
    #[cfg(feature = "demo")]
    let launched = std::time::Instant::now();
    let waker = backend::Waker::default();
    let demo = cli.offline();
    // Keep one linked instance. Demo runs do not participate.
    let instance = if demo {
        None
    } else {
        match single_instance::acquire(&waker) {
            single_instance::Outcome::Only(guard) => Some(guard),
            single_instance::Outcome::Surfaced => {
                eprintln!("Whatsapp is already running; asked it to show its window");
                return Ok(());
            }
        }
    };
    // Keep offline demos separate from the fork's linked account and settings.
    let dirs = if demo {
        paths::AppDirs::under(&std::env::temp_dir().join(format!(
            "whatsapp-demo-{}-{}",
            std::process::id(),
            jiff::Timestamp::now().as_millisecond(),
        )))
    } else {
        paths::AppDirs::discover()
    };
    // Move the whole previous profile before creating any new directories, so
    // session keys, archive and SQLite WAL files stay together. Fail closed if
    // migration cannot finish instead of silently starting an empty account.
    if !demo {
        dirs.adopt_previous_names()
            .map_err(|error| eframe::Error::AppCreation(Box::new(error)))?;
    }
    dirs.ensure()
        .map_err(|error| eframe::Error::AppCreation(Box::new(error)))?;
    init_desktop(&dirs, cli.verbose, demo);
    let settings = settings::Settings::load(&dirs.settings_file());
    let demo_persistence = demo.then(|| dirs.state.join("window.ron"));

    let mut app = if demo {
        app::App::headless(dirs, settings).0
    } else {
        app::App::new(&waker, dirs, settings, app::AppOptions { tray: true })
    };
    if let Some(guard) = &instance {
        app.set_remote_control(guard);
    }
    #[cfg(feature = "demo")]
    if demo {
        crate::demo::populate(&mut app);
        crate::demo::apply_flags(&mut app, cli.demo_page.as_deref());
        if cli.demo_tour {
            crate::demo::tour::prepare(&mut app);
        }
    }
    let size = cli.demo_size.as_deref().and_then(demo_size);
    #[cfg(feature = "demo")]
    let shot = cli.demo_shot.clone().map(|path| Shot {
        size,
        path,
        due: std::time::Instant::now() + std::time::Duration::from_millis(cli.demo_shot_delay),
        asked: false,
    });
    // Windows and AVFoundation players stay on this main thread. The worker
    // communicates through its own channels and never borrows application state.
    let slot = std::rc::Rc::new(std::cell::RefCell::new(Some(app)));

    // The link, archive, and tray outlive windows. Recreate a window when the
    // tray, notification, or another launch requests one.
    loop {
        let creator_slot = std::rc::Rc::clone(&slot);
        let creator_waker = waker.clone();
        #[cfg(feature = "demo")]
        let creator_shot = shot.clone();
        #[cfg(feature = "demo")]
        let creator_tour_events = cli.demo_tour_events.clone();
        #[cfg(feature = "demo")]
        let benchmark_path = cli.demo_benchmark.clone();
        eframe::run_native(
            "Whatsapp",
            native_options(demo_persistence.clone(), cli.renderer, size),
            Box::new(move |cc| {
                #[cfg(feature = "metal")]
                if let Some(state) = &cc.wgpu_render_state {
                    let info = state.adapter.get_info();
                    log::info!("renderer: {:?}, adapter: {}", info.backend, info.name);
                }
                creator_waker.attach(&cc.egui_ctx);
                let mut app = creator_slot
                    .borrow_mut()
                    .take()
                    .expect("application state present");
                app.attach(&cc.egui_ctx);
                #[cfg(feature = "demo")]
                cc.egui_ctx.data_mut(|data| {
                    data.insert_temp(egui::Id::new("full-message-layout"), cli.demo_full_layout)
                });
                #[cfg(feature = "demo")]
                if cli.demo_macos {
                    crate::theme::preview_macos(&cc.egui_ctx);
                }
                Ok(Box::new(Shell {
                    app: Some(app),
                    slot: std::rc::Rc::clone(&creator_slot),
                    #[cfg(feature = "demo")]
                    shot: creator_shot,
                    #[cfg(feature = "demo")]
                    benchmark: benchmark_path.map(|path| {
                        crate::demo::benchmark::Probe::new(
                            path,
                            cli.renderer,
                            launched,
                            cli.demo_benchmark_scroll,
                        )
                    }),
                    #[cfg(feature = "demo")]
                    tour: cli.demo_tour.then(|| {
                        crate::demo::tour::Tour::new(
                            cli.demo_tour_delay.map(std::time::Duration::from_millis),
                            creator_tour_events,
                        )
                    }),
                }))
            }),
        )?;
        waker.detach();

        let hide = {
            let guard = slot.borrow();
            let app = guard.as_ref().expect("application state present");
            !app.quit_requested && app.hide_intent
        };
        if !hide {
            break;
        }

        // Keep updating link, archive, and tray while no window exists.
        let headless = egui::Context::default();
        slot.borrow_mut()
            .as_mut()
            .expect("application state present")
            .window_gone();
        loop {
            let delay = {
                let mut guard = slot.borrow_mut();
                let app = guard.as_mut().expect("application state present");
                app.background_frame(&headless);
                if app.quit_requested || app.wants_show {
                    break;
                }
                app.background_wait()
            };
            crate::tray::idle(delay);
        }
        let quit = slot
            .borrow()
            .as_ref()
            .expect("application state present")
            .quit_requested;
        if quit {
            break;
        }
    }

    if let Some(mut app) = slot.borrow_mut().take() {
        app.shutdown();
    }
    drop(instance);
    Ok(())
}

/// Logger that writes to stderr and the current-run log file.
struct Tee(std::fs::File);

impl std::io::Write for Tee {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let _ = std::io::stderr().write_all(buf);
        self.0.write_all(buf)?;
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        let _ = std::io::stderr().flush();
        self.0.flush()
    }
}

/// Writes panics to `path` before process exit.
fn log_panics(path: std::path::PathBuf) {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        previous(info);
        let thread = std::thread::current();
        let entry = format!(
            "{} whatsapp {} on thread {:?}: {info}\n",
            jiff::Timestamp::now(),
            env!("CARGO_PKG_VERSION"),
            thread.name().unwrap_or("unnamed"),
        );
        let file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path);
        if let Ok(mut file) = file {
            use std::io::Write;
            let _ = file.write_all(entry.as_bytes());
        }
    }));
}

/// Parses `--demo-size WxH`.
fn demo_size(value: &str) -> Option<[f32; 2]> {
    let (w, h) = value.split_once('x')?;
    Some([w.parse::<f32>().ok()?, h.parse::<f32>().ok()?])
}

fn native_options(
    demo_persistence: Option<std::path::PathBuf>,
    renderer: crate::renderer::Backend,
    size: Option<[f32; 2]>,
) -> eframe::NativeOptions {
    let demo_size = size.unwrap_or([1180.0, 780.0]);
    let demo = demo_persistence.is_some();
    let viewport = egui::ViewportBuilder::default()
        .with_title(if demo { "Whatsapp Demo" } else { "Whatsapp" })
        .with_app_id(if demo { "whatsapp-demo" } else { "whatsapp" })
        .with_inner_size(demo_size)
        .with_min_inner_size([720.0, 480.0])
        .with_icon(app_icon())
        // macOS uses a full-size content view under the traffic lights.
        .with_fullsize_content_view(true)
        .with_titlebar_shown(false)
        .with_title_shown(false);
    let mut options = eframe::NativeOptions {
        viewport,
        persistence_path: demo_persistence,
        // Do not restore window size during fixed-size screenshot runs.
        persist_window: !demo,
        ..Default::default()
    };
    renderer.configure(&mut options);
    options
}

/// eframe adapter that returns the long-lived [`app::App`] when a window closes.
struct Shell {
    app: Option<app::App>,
    slot: std::rc::Rc<std::cell::RefCell<Option<app::App>>>,
    #[cfg(feature = "demo")]
    shot: Option<Shot>,
    #[cfg(feature = "demo")]
    tour: Option<crate::demo::tour::Tour>,
    #[cfg(feature = "demo")]
    benchmark: Option<crate::demo::benchmark::Probe>,
}

impl Drop for Shell {
    fn drop(&mut self) {
        *self.slot.borrow_mut() = self.app.take();
    }
}

/// Pending screenshot request.
#[cfg(feature = "demo")]
#[derive(Clone)]
struct Shot {
    size: Option<[f32; 2]>,
    path: std::path::PathBuf,
    due: std::time::Instant,
    asked: bool,
}

#[cfg(feature = "demo")]
impl Shell {
    fn drive_shot(&mut self, ctx: &egui::Context) {
        let Some(shot) = self.shot.as_mut() else {
            return;
        };
        ctx.request_repaint();
        if !shot.asked && std::time::Instant::now() >= shot.due {
            ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(egui::UserData::default()));
            shot.asked = true;
        }
        let image = ctx.input(|input| {
            input.events.iter().find_map(|event| match event {
                egui::Event::Screenshot { image, .. } => Some(image.clone()),
                _ => None,
            })
        });
        let Some(image) = image else {
            return;
        };
        let [width, height] = [image.size[0] as u32, image.size[1] as u32];
        let pixels: Vec<u8> = image
            .pixels
            .iter()
            .flat_map(|pixel| pixel.to_srgba_unmultiplied())
            .collect();
        match image::RgbaImage::from_raw(width, height, pixels) {
            Some(buffer) => match buffer.save(&shot.path) {
                Ok(()) => log::info!("wrote {}x{} to {}", width, height, shot.path.display()),
                Err(error) => log::error!("could not write {}: {error}", shot.path.display()),
            },
            None => log::error!("the frame buffer did not match {width}x{height}"),
        }
        self.shot = None;
        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
    }
}

impl eframe::App for Shell {
    #[cfg(feature = "demo")]
    fn raw_input_hook(&mut self, ctx: &egui::Context, input: &mut egui::RawInput) {
        if let (Some(tour), Some(app)) = (&mut self.tour, &mut self.app) {
            tour.input(app, ctx, input);
        }
    }

    /// Does not persist egui interaction state across windows. Window size and
    /// position are still persisted.
    fn persist_egui_memory(&self) -> bool {
        false
    }

    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        crate::animation::wake_on_time(ctx);
        if let Some(app) = self.app.as_mut() {
            #[cfg(feature = "demo")]
            if let Some(tour) = self.tour.as_mut() {
                tour.drive(app, ctx);
            }
            app.background_frame(ctx);
            #[cfg(target_os = "macos")]
            crate::macos::update_window(_frame, ctx, app.is_linked());
        }
        #[cfg(feature = "demo")]
        {
            // Keep requesting the configured screenshot size until it is applied.
            if let Some([w, h]) = self.shot.as_ref().and_then(|shot| shot.size) {
                let now = ctx.input(|input| input.raw.screen_rect.map(|rect| rect.size()));
                if now.is_none_or(|now| (now.x - w).abs() > 1.0 || (now.y - h).abs() > 1.0) {
                    ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(egui::vec2(w, h)));
                }
            }
            self.drive_shot(ctx);
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        if let Some(app) = self.app.as_mut() {
            app.frame_ui(ui);
            #[cfg(feature = "demo")]
            if let Some(tour) = self.tour.as_mut() {
                tour.observe(app, ui.ctx());
            }
        }
        #[cfg(feature = "demo")]
        if let Some(probe) = &mut self.benchmark {
            probe.frame(ui.ctx(), _frame);
        }
    }

    /// Saves essential state before the window closes.
    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        if let Some(app) = self.app.as_mut() {
            app.save_state();
        }
    }
}

fn app_icon() -> egui::IconData {
    #[cfg(target_os = "macos")]
    {
        // eframe replaces the bundle's Dock icon with this viewport icon. AppKit
        // keeps it at twice this size in 16 bits per channel (32 MB for 1024
        // pixels), and nothing shows it larger than 256 pixels.
        let image = image::load_from_memory(include_bytes!("../packaging/macos/icon-512.png"))
            .expect("bundled macOS icon")
            .into_rgba8();
        egui::IconData {
            width: image.width(),
            height: image.height(),
            rgba: image.into_raw(),
        }
    }
    #[cfg(not(target_os = "macos"))]
    {
        const SIZE: usize = 128;
        egui::IconData {
            rgba: crate::util::app_icon_rgba(SIZE),
            width: SIZE as u32,
            height: SIZE as u32,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn app_rename_does_not_enable_protocol_info_logs() {
        let logger = env_logger::Builder::new()
            .parse_filters(DEFAULT_LOG_FILTER)
            .build();
        let enabled = |target| {
            log::Log::enabled(
                &logger,
                &log::Metadata::builder()
                    .target(target)
                    .level(log::Level::Info)
                    .build(),
            )
        };
        assert!(enabled("whatsapp::backend::worker"));
        assert!(!enabled("whatsapp_rust::client"));
        assert!(!enabled("wacore::pair"));
    }

    #[test]
    #[cfg(feature = "demo")]
    fn tour_cli_accepts_manual_and_delayed_starts() {
        let cli = Cli::try_parse_from(["whatsapp", "--demo-tour"]).unwrap();
        assert!(cli.demo_tour);
        assert!(cli.demo_tour_delay.is_none());
        let cli =
            Cli::try_parse_from(["whatsapp", "--demo-tour", "--demo-tour-delay", "5000"]).unwrap();
        assert_eq!(cli.demo_tour_delay, Some(5000));
        assert!(Cli::try_parse_from(["whatsapp", "--demo-tour-delay", "5000"]).is_err());
        assert!(Cli::try_parse_from(["whatsapp", "--demo-tour", "--demo-page", "login",]).is_err());
    }
}
