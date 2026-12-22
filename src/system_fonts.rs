//! System font fallbacks for scripts Inter does not support.
//!
//! Installed fonts are scanned once. The best regular sans-serif face for each
//! missing script is added to egui's fallback list.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use skrifa::MetadataProvider as _;

/// Registered fallback name, font bytes, and face index.
pub struct Fallback {
    pub name: String,
    pub bytes: &'static [u8],
    pub index: u32,
}

/// Missing scripts represented by a probe character and preferred name hint.
///
/// Entries are ordered so one font covering several scripts is registered once.
const FALLBACK_SCRIPTS: &[(&str, char, &str)] = &[
    ("han", '\u{4e2d}', "cjk"),
    ("kana", '\u{3042}', "cjk"),
    ("hangul", '\u{d55c}', "cjk"),
    ("arabic", '\u{0627}', "arabic"),
    ("hebrew", '\u{05d0}', "hebrew"),
    ("thai", '\u{0e01}', "thai"),
    ("lao", '\u{0e81}', "lao"),
    ("khmer", '\u{1780}', "khmer"),
    ("myanmar", '\u{1000}', "myanmar"),
    ("devanagari", '\u{0915}', "devanagari"),
    ("bengali", '\u{0995}', "bengali"),
    ("gurmukhi", '\u{0a15}', "gurmukhi"),
    ("gujarati", '\u{0a95}', "gujarati"),
    ("tamil", '\u{0ba4}', "tamil"),
    ("telugu", '\u{0c15}', "telugu"),
    ("kannada", '\u{0c95}', "kannada"),
    ("malayalam", '\u{0d15}', "malayalam"),
    ("sinhala", '\u{0d9a}', "sinhala"),
    ("armenian", '\u{0531}', "armenian"),
    ("georgian", '\u{10d0}', "georgian"),
    ("ethiopic", '\u{1200}', "ethiopic"),
    ("cherokee", '\u{13a0}', "cherokee"),
    // Include ornamental and styled characters commonly used in display names.
    ("javanese", '\u{a9c1}', "javanese"),
    ("math", '\u{1d4d0}', "math"),
    ("enclosed", '\u{24b6}', "symbol"),
    ("symbols", '\u{2661}', "symbol"),
];

/// Preferred pan-CJK region by locale prefix, longest first.
const HAN_REGIONS: &[(&str, &str)] = &[
    ("zh_tw", "tc"),
    ("zh_hant", "tc"),
    ("zh_hk", "hk"),
    ("zh_mo", "hk"),
    ("zh", "sc"),
    ("ja", "jp"),
    ("ko", "kr"),
];

/// Region names used by pan-CJK font families.
const HAN_REGION_NAMES: &[&str] = &["sc", "tc", "hk", "jp", "kr"];

/// Maximum font-directory depth, also limiting symlink loops.
const FONT_SCAN_DEPTH: usize = 4;

/// Maximum accepted faces in a collection to reject invalid counts.
const MAX_FACES: u32 = 64;

/// One system fallback per unsupported Inter script.
///
/// The font scan runs once per process, across recreated windows.
pub fn fallbacks() -> &'static [Fallback] {
    static FONTS: OnceLock<Vec<Fallback>> = OnceLock::new();
    FONTS.get_or_init(load)
}

/// Overlaps the one-time font scan and emoji indexing with native window setup.
/// Consumers still initialize synchronously if they arrive first or spawning fails.
pub fn preload() {
    static STARTED: std::sync::Once = std::sync::Once::new();
    STARTED.call_once(|| {
        if let Err(error) = std::thread::Builder::new().name("fonts".into()).spawn(|| {
            fallbacks();
            crate::emoji::warm_up();
        }) {
            log::warn!("could not start font preloading: {error}");
        }
    });
}

/// Candidate font face and interface-suitability score.
struct Candidate {
    score: u32,
    path: PathBuf,
    index: u32,
}

/// Finds and reads the best installed face for each [`FALLBACK_SCRIPTS`] entry.
fn load() -> Vec<Fallback> {
    let han = han_region(&locale());
    let started = std::time::Instant::now();
    let mut best: BTreeMap<&str, Candidate> = BTreeMap::new();
    for dir in font_dirs() {
        probe_dir(&dir, 0, han, &mut best);
    }
    log::debug!(
        "probed the system fonts in {:.1} ms, {} of {} scripts covered",
        started.elapsed().as_secs_f32() * 1e3,
        best.len(),
        FALLBACK_SCRIPTS.len()
    );

    // Read and register a face only once when it covers several scripts.
    let mut fonts: Vec<Fallback> = Vec::new();
    let mut taken: Vec<(PathBuf, u32)> = Vec::new();
    let mut files = BTreeMap::<PathBuf, &'static [u8]>::new();
    for (script, _, _) in FALLBACK_SCRIPTS {
        let Some(candidate) = best.get(script) else {
            log::debug!("no fallback face covers {script}");
            continue;
        };
        if taken.contains(&(candidate.path.clone(), candidate.index)) {
            continue;
        }
        // Several regional faces can share a large TTC file. Own its bytes
        // once, even when different face indices are selected for scripts.
        let bytes = match files.entry(candidate.path.clone()) {
            std::collections::btree_map::Entry::Occupied(entry) => *entry.get(),
            std::collections::btree_map::Entry::Vacant(entry) => {
                match static_font_bytes(&candidate.path) {
                    Ok(bytes) => *entry.insert(bytes),
                    Err(error) => {
                        log::warn!("cannot read {}: {error}", candidate.path.display());
                        continue;
                    }
                }
            }
        };
        log::debug!(
            "{script} fallback: {} (face {})",
            candidate.path.display(),
            candidate.index
        );
        taken.push((candidate.path.clone(), candidate.index));
        fonts.push(Fallback {
            name: format!("fallback-{script}"),
            bytes,
            index: candidate.index,
        });
    }
    fonts
}

/// Font bytes kept for the rest of the process.
///
/// Fonts on macOS's sealed system volume are memory-mapped, so their pages stay
/// clean and file-backed: the kernel can drop them under memory pressure and
/// fault them back in. Other fonts can be replaced or truncated by the user,
/// which would fault a mapping, so they are read into memory instead. Links are
/// followed first: macOS lists some of its own fonts, such as the 23 MB Arial
/// Unicode, in `/Library/Fonts` as links to the system volume.
///
/// Both are leaked deliberately: callers keep each result in a process-wide
/// `OnceLock` and hand it to egui as `FontData::from_static`.
pub(crate) fn static_font_bytes(path: &Path) -> std::io::Result<&'static [u8]> {
    if let Some(target) = on_the_system_volume(path) {
        let file = std::fs::File::open(target)?;
        // Safety: the read-only system volume cannot be modified or truncated
        // while the process runs, and the mapping is never unmapped.
        let map = unsafe { memmap2::Mmap::map(&file) }?;
        let map: &'static memmap2::Mmap = Box::leak(Box::new(map));
        return Ok(&map[..]);
    }
    Ok(Box::leak(std::fs::read(path)?.into_boxed_slice()))
}

/// Where `path` leads, if that is one of the fonts on the sealed system volume.
fn on_the_system_volume(path: &Path) -> Option<PathBuf> {
    let target = path.canonicalize().ok()?;
    (cfg!(target_os = "macos") && target.starts_with("/System/Library/Fonts")).then_some(target)
}

/// Scans font files below `dir` and keeps the best face per script.
fn probe_dir(dir: &Path, depth: usize, han: &str, best: &mut BTreeMap<&str, Candidate>) {
    if depth >= FONT_SCAN_DEPTH {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        // Resolve file type only for symlinks used by Debian and Flatpak paths.
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        let path = entry.path();
        if kind.is_dir() || (kind.is_symlink() && path.is_dir()) {
            probe_dir(&path, depth + 1, han, best);
        } else if is_font_file(&path) {
            probe_file(&path, han, best);
        }
    }
}

/// Whether the path has a supported font extension.
fn is_font_file(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| {
            matches!(
                extension.to_ascii_lowercase().as_str(),
                "ttf" | "otf" | "ttc" | "otc"
            )
        })
}

/// Scores each face in a font file for missing scripts.
fn probe_file(path: &Path, han: &str, best: &mut BTreeMap<&str, Candidate>) {
    let Ok(file) = std::fs::File::open(path) else {
        return;
    };
    // Memory-map files so scanning touches only headers, names, and charmaps.
    //
    // Safety: the read-only mapping does not outlive this call. Replacing the
    // file concurrently could fault, as with other platform font scanners.
    let Ok(map) = (unsafe { memmap2::Mmap::map(&file) }) else {
        return;
    };
    let faces: Vec<(u32, skrifa::FontRef)> = match skrifa::raw::FileRef::new(&map) {
        Ok(skrifa::raw::FileRef::Font(font)) => vec![(0, font)],
        Ok(skrifa::raw::FileRef::Collection(collection)) => (0..collection.len().min(MAX_FACES))
            .filter_map(|index| collection.get(index).ok().map(|font| (index, font)))
            .collect(),
        Err(_) => return,
    };
    for (index, font) in faces {
        let attributes = font.attributes();
        if attributes.style != skrifa::attribute::Style::Normal {
            continue;
        }
        let family = font
            .localized_strings(skrifa::string::StringId::FAMILY_NAME)
            .english_or_first()
            .map(|name| name.to_string())
            .unwrap_or_default()
            .to_lowercase();
        let charmap = font.charmap();
        let outlines = font.outline_glyphs();
        for (script, probe, hint) in FALLBACK_SCRIPTS {
            // Require an outline, not only a charmap entry from a bitmap font.
            let covers = charmap
                .map(*probe)
                .is_some_and(|glyph| outlines.get(glyph).is_some());
            if !covers {
                continue;
            }
            let score = face_score(&family, attributes.weight.value(), han, hint);
            // Break score ties by path for deterministic selection.
            if best
                .get(script)
                .is_none_or(|held| (score, path) < (held.score, held.path.as_path()))
            {
                best.insert(
                    script,
                    Candidate {
                        score,
                        path: path.to_path_buf(),
                        index,
                    },
                );
            }
        }
    }
}

/// Scores a face for interface use with `hint`; lower is better.
///
/// Prefer regular sans-serif faces over serif, monospace, and display styles.
fn face_score(family: &str, weight: f32, han: &str, hint: &str) -> u32 {
    let mut score = ((weight - 400.0).abs() / 25.0) as u32;
    // Prefer families designed for the target script over incidental coverage.
    if !family.contains(hint) {
        score += 25;
    }
    // Prefer sans families at interface sizes over specialized display cuts.
    if !family.contains("sans") {
        score += 50;
    }
    for (fragment, penalty) in [
        ("serif", 200),
        ("mono", 120),
        ("kufi", 80),
        ("naskh", 80),
        ("looped", 80),
        ("display", 80),
        ("condensed", 60),
        ("caption", 40),
    ] {
        if family.contains(fragment) {
            score += penalty;
        }
    }
    // Prefer the locale's regional pan-CJK glyph forms.
    if let Some(region) = family
        .rsplit(' ')
        .next()
        .filter(|region| HAN_REGION_NAMES.contains(region))
        && region != han
    {
        score += 40;
    }
    score
}

/// Lowercase user locale, or an empty string when unset.
fn locale() -> String {
    ["LC_ALL", "LC_CTYPE", "LANG"]
        .iter()
        .find_map(|key| std::env::var(key).ok().filter(|value| !value.is_empty()))
        .unwrap_or_default()
        .to_lowercase()
}

/// Preferred pan-CJK region, defaulting to Simplified Chinese.
fn han_region(locale: &str) -> &'static str {
    HAN_REGIONS
        .iter()
        .find(|(prefix, _)| locale.starts_with(prefix))
        .map_or("sc", |(_, region)| *region)
}

/// Where the platform keeps installed fonts.
fn font_dirs() -> Vec<PathBuf> {
    let user = directories::UserDirs::new();
    let mut dirs: Vec<PathBuf> = Vec::new();
    let mut add = |dir: PathBuf| {
        if !dirs.contains(&dir) {
            dirs.push(dir);
        }
    };
    if cfg!(target_os = "macos") {
        add(PathBuf::from("/System/Library/Fonts"));
        add(PathBuf::from("/Library/Fonts"));
    } else if cfg!(target_os = "windows") {
        add(std::env::var_os("SystemRoot")
            .map_or_else(|| PathBuf::from(r"C:\Windows"), PathBuf::from)
            .join("Fonts"));
        if let Some(local) = std::env::var_os("LOCALAPPDATA") {
            add(PathBuf::from(local).join(r"Microsoft\Windows\Fonts"));
        }
    } else {
        // Include XDG data directories used by distributions such as NixOS and Guix.
        let data_dirs = std::env::var("XDG_DATA_DIRS")
            .ok()
            .filter(|value| !value.is_empty())
            .unwrap_or_else(|| "/usr/local/share:/usr/share".to_string());
        for dir in data_dirs.split(':').filter(|dir| !dir.is_empty()) {
            add(PathBuf::from(dir).join("fonts"));
        }
        // Flatpak host fonts.
        add(PathBuf::from("/run/host/fonts"));
        // Legacy per-user font directory still supported by fontconfig.
        if let Some(user) = &user {
            add(user.home_dir().join(".fonts"));
        }
    }
    // Add the platform's per-user font directory when it is separate.
    if let Some(font_dir) = user.as_ref().and_then(|user| user.font_dir()) {
        add(font_dir.to_path_buf());
    }
    dirs
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn locales_choose_a_pan_cjk_cut() {
        assert_eq!(han_region("zh_cn.utf-8"), "sc");
        assert_eq!(han_region("zh_tw.utf-8"), "tc");
        assert_eq!(han_region("zh_hk.utf-8"), "hk");
        assert_eq!(han_region("ja_jp.utf-8"), "jp");
        assert_eq!(han_region("ko_kr.utf-8"), "kr");
        assert_eq!(han_region("en_us.utf-8"), "sc", "the default");
        assert_eq!(han_region(""), "sc", "no locale set");
    }

    #[test]
    fn interface_faces_outrank_display_ones() {
        let sans = face_score("noto sans arabic", 400.0, "sc", "arabic");
        assert!(sans < face_score("noto naskh arabic", 400.0, "sc", "arabic"));
        assert!(sans < face_score("noto kufi arabic", 400.0, "sc", "arabic"));
        assert!(sans < face_score("noto nastaliq urdu", 400.0, "sc", "arabic"));
        assert!(sans < face_score("noto serif arabic", 400.0, "sc", "arabic"));
        assert!(sans < face_score("noto sans arabic", 700.0, "sc", "arabic"));
    }

    #[test]
    fn a_face_drawn_for_the_script_wins() {
        // Prefer a script-specific family over incidental glyph coverage.
        assert!(
            face_score("noto sans hebrew", 400.0, "sc", "hebrew")
                < face_score("liberation sans", 400.0, "sc", "hebrew")
        );
    }

    #[test]
    fn the_locale_picks_between_regional_cuts() {
        let simplified = face_score("noto sans cjk sc", 400.0, "sc", "cjk");
        assert!(simplified < face_score("noto sans cjk jp", 400.0, "sc", "cjk"));
        assert_eq!(
            face_score("noto sans cjk tc", 400.0, "tc", "cjk"),
            simplified,
            "each locale ranks its own cut the same"
        );
    }

    /// Lists the fallback selected for each script:
    /// `cargo test system_fonts -- --ignored --nocapture`.
    #[test]
    #[ignore = "reads this machine's fonts"]
    fn which_scripts_have_faces_here() {
        let found = fallbacks();
        eprintln!("{} faces registered:", found.len());
        for fallback in found {
            eprintln!("  {} ({} KB)", fallback.name, fallback.bytes.len() / 1024);
        }
    }

    #[test]
    fn only_font_files_are_probed() {
        assert!(is_font_file(Path::new("/x/NotoSans.ttf")));
        assert!(is_font_file(Path::new("/x/NotoSansCJK.TTC")));
        assert!(is_font_file(Path::new("/x/PingFang.otf")));
        assert!(!is_font_file(Path::new("/x/fonts.dir")));
        assert!(!is_font_file(Path::new("/x/README")));
    }

    #[test]
    fn font_files_outside_the_system_volume_are_read() {
        let dir = tempfile::tempdir().expect("temporary directory");
        let path = dir.path().join("Inter.ttf");
        let original = include_bytes!("../assets/fonts/InterVariable.ttf");
        std::fs::write(&path, original).expect("font file");
        let bytes = static_font_bytes(&path).expect("font bytes");
        // The copy stays valid after the file is gone: it was not mapped.
        std::fs::remove_file(&path).expect("remove font file");
        assert_eq!(bytes, &original[..]);
        let font = skrifa::FontRef::new(bytes).expect("font face");
        assert!(font.charmap().map('A').is_some());
    }

    #[test]
    fn system_fonts_are_mapped_with_working_glyph_lookups() {
        let path = Path::new("/System/Library/Fonts/SFNS.ttf");
        if !path.is_file() {
            return;
        }
        let bytes = static_font_bytes(path).expect("mapped font");
        assert_eq!(bytes, std::fs::read(path).expect("font file").as_slice());
        let font = skrifa::FontRef::new(bytes).expect("font face");
        let glyph = font.charmap().map('A').expect("glyph for A");
        assert!(font.outline_glyphs().get(glyph).is_some());
        // egui borrows the mapping rather than copying it.
        let data = egui::FontData::from_static(bytes);
        assert!(matches!(data.font, std::borrow::Cow::Borrowed(_)));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn a_link_to_a_system_font_counts_as_one() {
        let dir = tempfile::tempdir().expect("temporary directory");
        let system = Path::new("/System/Library/Fonts/SFNS.ttf");
        let link = dir.path().join("Linked.ttf");
        std::os::unix::fs::symlink(system, &link).expect("link");
        assert_eq!(on_the_system_volume(&link).as_deref(), Some(system));
        let copy = dir.path().join("Copied.ttf");
        std::fs::write(&copy, b"font").expect("copy");
        assert_eq!(on_the_system_volume(&copy), None);
    }

    #[test]
    fn probing_the_system_never_panics() {
        // The result depends on installed fonts and may be empty.
        let _ = fallbacks();
    }
}
