//! Whatsapp internals exposed for diagnostics and tests.

#[cfg(not(all(target_os = "macos", target_arch = "aarch64")))]
compile_error!("Whatsapp supports Apple Silicon Macs (aarch64-apple-darwin) only.");

#[cfg(any(feature = "standalone", test))]
pub mod agent;
pub mod animation;
pub mod app;
pub mod archive;
pub mod audio;
pub mod backend;
#[cfg(target_os = "macos")]
pub mod background;
pub mod composer;
#[cfg(any(test, feature = "demo"))]
pub mod demo;
pub mod desktop_text;
pub mod emoji;
pub mod facebook;
pub mod gif_video;
pub mod history;
pub mod image_preview;
#[cfg(target_os = "macos")]
pub mod macos;
pub mod markup;
pub mod model;
pub mod notify;
pub mod open_policy;
pub mod paths;
pub mod photo_memory;
pub mod qr;
pub mod recovery;
pub mod renderer;
pub mod settings;
pub mod single_instance;
pub mod sticker_still;
pub mod system_fonts;
pub mod theme;
pub mod tiktok;
pub mod transcript;
#[cfg(target_os = "linux")]
pub mod tray;
#[cfg(not(target_os = "linux"))]
#[path = "tray_native.rs"]
pub mod tray;
pub mod ui;
pub mod updates;
pub mod util;
pub mod video;
pub mod video_metadata;
pub mod video_poster;
pub mod voice;
