//! A size bound for downloaded attachments, used on the iPhone where storage
//! is scarce and background refreshes download ahead of opening. Only files
//! received from others are deleted, least recently used first: they can be
//! downloaded again (from WhatsApp's servers, or re-uploaded by the phone),
//! and their message rows lose the path so they show as downloadable. Our own
//! attachments, files no message names, and anything used in the last few
//! minutes are never touched.

use std::fs::{self, File, FileTimes};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

/// Bytes of attachments kept, or none for no bound (the desktop).
pub(super) const BUDGET: Option<u64> = if cfg!(target_os = "ios") {
    Some(1024 * 1024 * 1024)
} else {
    None
};

/// Files used this recently stay, even over budget: one may be on screen.
const RECENT: Duration = Duration::from_secs(10 * 60);
// A file can be opened or forwarded while a prune is sorting candidates.
// Serialize only the final file check/unlink with refreshing its access time.
static ACCESS: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// What the worker knows of the attachment folder's size.
#[derive(Debug)]
pub(super) struct MediaBudget {
    budget: Option<u64>,
    /// Unknown until the folder is first measured.
    bytes: Option<u64>,
    pruning: bool,
}

impl MediaBudget {
    pub(super) fn new(budget: Option<u64>) -> Self {
        Self {
            budget,
            bytes: None,
            pruning: false,
        }
    }

    pub(super) fn bounded(&self) -> bool {
        self.budget.is_some()
    }

    /// The folder was measured. Returns whether to prune now.
    pub(super) fn measured(&mut self, bytes: u64) -> bool {
        self.bytes = Some(bytes);
        self.over()
    }

    /// A download of `size` bytes landed. Returns whether to prune now.
    pub(super) fn added(&mut self, size: u64) -> bool {
        if let Some(bytes) = &mut self.bytes {
            *bytes = bytes.saturating_add(size);
        }
        self.over()
    }

    /// A prune finished, leaving the folder at `bytes`.
    pub(super) fn pruned(&mut self, bytes: u64) {
        self.pruning = false;
        self.bytes = Some(bytes);
    }

    /// Claims the one prune that may run at a time when over budget.
    fn over(&mut self) -> bool {
        let over =
            matches!((self.budget, self.bytes), (Some(budget), Some(bytes)) if bytes > budget);
        if over && !self.pruning {
            self.pruning = true;
            return true;
        }
        false
    }

    /// Prunes go down to three quarters of the budget, so they are rare.
    pub(super) fn target(&self) -> u64 {
        self.budget.map_or(u64::MAX, |budget| budget / 4 * 3)
    }
}

/// Total bytes of the regular files directly in `dir`.
pub(super) fn folder_bytes(dir: &Path) -> u64 {
    let Ok(entries) = fs::read_dir(dir) else {
        return 0;
    };
    entries
        .flatten()
        .filter_map(|entry| entry.metadata().ok())
        .filter(|meta| meta.is_file())
        .map(|meta| meta.len())
        .sum()
}

/// One received attachment chosen for deletion.
#[derive(Debug, PartialEq)]
pub(super) struct Victim {
    pub chat: String,
    pub id: String,
    pub path: PathBuf,
    pub bytes: u64,
}

/// Received attachments in `dir` to delete, least recently used first, until
/// the folder (now `total` bytes) is at most `target`. `received` lists the
/// paths that messages from others name; any other file is left alone.
pub(super) fn choose(
    dir: &Path,
    total: u64,
    target: u64,
    received: Vec<(String, String, PathBuf)>,
    now: SystemTime,
) -> Vec<Victim> {
    if total <= target {
        return Vec::new();
    }
    let Ok(dir) = dir.canonicalize() else {
        return Vec::new();
    };
    let mut candidates: Vec<(SystemTime, Victim)> = received
        .into_iter()
        .filter_map(|(chat, id, path)| {
            // Only a regular file directly in the attachment folder.
            let meta = fs::symlink_metadata(&path).ok()?;
            let used = meta.modified().ok()?.max(meta.accessed().ok()?);
            let inside = path.parent()?.canonicalize().ok()? == dir;
            let old = now.duration_since(used).is_ok_and(|age| age >= RECENT);
            if !(inside && meta.is_file() && old) {
                return None;
            }
            let bytes = meta.len();
            Some((
                used,
                Victim {
                    chat,
                    id,
                    path,
                    bytes,
                },
            ))
        })
        .collect();
    candidates.sort_by(|(a, left), (b, right)| a.cmp(b).then_with(|| left.path.cmp(&right.path)));
    // Two messages can name one file; it is counted and deleted once.
    let mut seen = std::collections::HashSet::new();
    let mut left = total;
    let mut chosen = Vec::new();
    for (_, victim) in candidates {
        let first = seen.insert(victim.path.clone());
        if first && left <= target {
            break;
        }
        if first {
            left = left.saturating_sub(victim.bytes);
        }
        chosen.push(victim);
    }
    chosen
}

/// Mark use without changing the modification time used by thumbnail keys.
pub(super) fn touch(path: &Path, now: SystemTime) -> bool {
    let _guard = ACCESS.lock().unwrap_or_else(|p| p.into_inner());
    // Check existence inside the lock. A prune which got here first
    // must also win over the path being filed for an outgoing forward.
    if !path.is_file() {
        return false;
    }
    if let Ok(file) = File::options().write(true).open(path) {
        let _ = file.set_times(FileTimes::new().set_accessed(now));
    }
    true
}

pub(super) fn remove_if_old(path: &Path, now: SystemTime) -> bool {
    let _guard = ACCESS.lock().unwrap_or_else(|p| p.into_inner());
    let Ok(meta) = fs::symlink_metadata(path) else {
        return !path.try_exists().unwrap_or(true);
    };
    meta.is_file()
        && [meta.modified(), meta.accessed()].into_iter().all(|stamp| {
            stamp.is_ok_and(|time| now.duration_since(time).is_ok_and(|age| age >= RECENT))
        })
        && fs::remove_file(path).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn aged(path: &Path, age: Duration) {
        let time = SystemTime::now() - age;
        File::options()
            .write(true)
            .open(path)
            .unwrap()
            .set_times(FileTimes::new().set_modified(time).set_accessed(time))
            .unwrap();
    }

    #[test]
    fn prunes_only_once_at_a_time_and_only_over_budget() {
        let mut budget = MediaBudget::new(Some(1000));
        assert!(!budget.added(5000), "unknown size never prunes");
        assert!(!budget.measured(900));
        assert!(budget.added(200), "over budget");
        assert!(!budget.added(10), "one prune at a time");
        budget.pruned(700);
        assert!(!budget.added(100));
        assert!(budget.added(300));
        assert_eq!(budget.target(), 750);
        let mut unbounded = MediaBudget::new(None);
        assert!(!unbounded.measured(u64::MAX) && !unbounded.bounded());
    }

    #[test]
    fn chooses_least_recently_used_received_files_outside_the_grace_period() {
        let root = std::env::temp_dir().join(format!("media-budget-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let dir = root.join("media");
        fs::create_dir_all(&dir).unwrap();
        let file = |name: &str, bytes: usize, age: u64| {
            let path = dir.join(name);
            fs::write(&path, vec![0u8; bytes]).unwrap();
            aged(&path, Duration::from_secs(age));
            path
        };
        let oldest = file("old.jpg", 400, 3 * 86_400);
        let middle = file("mid.jpg", 400, 2 * 86_400);
        let newer = file("new.jpg", 400, 86_400);
        let fresh = file("fresh.jpg", 400, 60);
        // Ours, or named by no message: never chosen even if oldest.
        file("sent.jpg", 400, 9 * 86_400);
        let outside = root.join("elsewhere.jpg");
        fs::write(&outside, vec![0u8; 400]).unwrap();
        aged(&outside, Duration::from_secs(9 * 86_400));
        let received = |path: &PathBuf| {
            (
                "c@s.whatsapp.net".to_owned(),
                path.file_name().unwrap().to_string_lossy().into_owned(),
                path.clone(),
            )
        };
        let list = vec![
            received(&fresh),
            received(&newer),
            received(&oldest),
            received(&middle),
            received(&outside),
            (
                "c@s.whatsapp.net".into(),
                "missing".into(),
                dir.join("missing.jpg"),
            ),
        ];
        let total = folder_bytes(&dir);
        assert_eq!(total, 2000);
        let chosen = choose(&dir, total, 1100, list.clone(), SystemTime::now());
        let paths: Vec<_> = chosen.iter().map(|victim| victim.path.clone()).collect();
        assert_eq!(paths, [oldest.clone(), middle.clone(), newer.clone()]);
        assert!(choose(&dir, total, 2000, list.clone(), SystemTime::now()).is_empty());
        // However far over, a file in use stays.
        let all = choose(&dir, total, 0, list, SystemTime::now());
        assert!(
            !all.iter()
                .any(|victim| victim.path == fresh || victim.path == outside)
        );

        // Use after the snapshot wins, including a file less than a day old.
        aged(&oldest, Duration::from_secs(1800));
        let revision = fs::metadata(&oldest).unwrap().modified().unwrap();
        assert!(touch(&oldest, SystemTime::now()));
        assert!(!touch(&dir.join("missing.jpg"), SystemTime::now()));
        let used = fs::metadata(&oldest).unwrap().accessed().unwrap();
        assert!(SystemTime::now().duration_since(used).unwrap() < RECENT);
        assert_eq!(fs::metadata(&oldest).unwrap().modified().unwrap(), revision);
        assert!(!remove_if_old(&oldest, SystemTime::now()));
        assert!(choose(&dir, total, 0, vec![received(&oldest)], SystemTime::now()).is_empty());
        let shared = vec![received(&middle), received(&middle)];
        assert_eq!(
            choose(&dir, total, total - 400, shared, SystemTime::now()).len(),
            2
        );
        let _ = fs::remove_dir_all(&root);
    }
}
