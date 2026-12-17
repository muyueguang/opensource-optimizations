//! The folder the next launch starts on, remembered beside the executable.
//!
//! Closing the window is not a moment the app can be sure of: a kill, a
//! crash or a log-out all end it without a chance to write. So the choice is
//! written when it is made — on every move between directories — and only
//! read again at launch.

use std::io::Write as _;
use std::path::{Path, PathBuf};

/// The note is a plain text file in the executable's own folder, so the
/// whole folder can be copied or moved and still open where it left off.
/// Only when that folder cannot be written to, as in Program Files, does the
/// per-user config directory hold it instead.
const FILE: &str = "last-root.txt";

/// The roots scanned before, newest first, one per line. Beside the memory
/// above, so a portable folder carries both and neither is lost on a move.
const RECENT: &str = "recent-roots.txt";

/// How many roots the list keeps: a day's work or so, short enough that the
/// picker needs no scrolling.
pub const RECENT_MAX: usize = 10;

/// Where the memory lives.
pub fn path() -> Option<PathBuf> {
    file_path(FILE)
}

/// Where the recent roots live.
pub fn recent_path() -> Option<PathBuf> {
    file_path(RECENT)
}

/// `name` in the executable's own folder, or in the per-user config directory
/// when that folder cannot be written to.
fn file_path(name: &str) -> Option<PathBuf> {
    let beside = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(Path::to_path_buf));
    if let Some(dir) = beside
        && std::fs::metadata(&dir)
            .is_ok_and(|meta| !meta.permissions().readonly())
    {
        return Some(dir.join(name));
    }
    crate::power::settings_path().map(|path| path.with_file_name(name))
}

/// The remembered folder, or nothing when it was never written or the
/// directory has since gone — an unplugged drive must not open an empty tree.
pub fn load() -> Option<PathBuf> {
    path().as_deref().and_then(load_from)
}

/// Record `root` for the next launch. A failure only costs the memory, so
/// the view it belongs to is never held up or failed by it.
pub fn save(root: &Path) {
    if let Some(path) = path() {
        save_to(&path, root);
    }
}

fn load_from(path: &Path) -> Option<PathBuf> {
    let text = std::fs::read_to_string(path).ok()?;
    let root = PathBuf::from(text.trim());
    root.is_dir().then_some(root)
}

fn save_to(path: &Path, root: &Path) {
    let Some(parent) = path.parent() else {
        return;
    };
    if std::fs::create_dir_all(parent).is_err() {
        return;
    }
    // Atomic replacement, as for the power preset: a reader never sees a
    // half-written path, and a failed write leaves the previous one intact.
    let Ok(mut file) = tempfile::NamedTempFile::new_in(parent) else {
        return;
    };
    if writeln!(file, "{}", root.display()).is_err() {
        return;
    }
    let _ = file.persist(path);
}

/// The roots scanned before, newest first. Directories that have since gone
/// are left out, as an unplugged drive must not fill the picker with rows that
/// only fail when clicked.
pub fn load_recent() -> Vec<PathBuf> {
    recent_path()
        .as_deref()
        .map(load_recent_from)
        .unwrap_or_default()
}

/// Put `root` at the front of the list, once: scanning a folder again moves it
/// up rather than adding a second row for it.
pub fn remember_recent(root: &Path) {
    let Some(path) = recent_path() else {
        return;
    };
    remember_recent_in(&path, root);
}

fn remember_recent_in(path: &Path, root: &Path) {
    let mut roots = load_recent_from(path);
    roots.retain(|known| known != root);
    roots.insert(0, root.to_path_buf());
    roots.truncate(RECENT_MAX);
    save_recent_to(path, &roots);
}

fn load_recent_from(path: &Path) -> Vec<PathBuf> {
    let Ok(text) = std::fs::read_to_string(path) else {
        return Vec::new();
    };
    text.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(PathBuf::from)
        .filter(|root| root.is_dir())
        .take(RECENT_MAX)
        .collect()
}

fn save_recent_to(path: &Path, roots: &[PathBuf]) {
    let Some(parent) = path.parent() else {
        return;
    };
    if std::fs::create_dir_all(parent).is_err() {
        return;
    }
    let Ok(mut file) = tempfile::NamedTempFile::new_in(parent) else {
        return;
    };
    for root in roots {
        if writeln!(file, "{}", root.display()).is_err() {
            return;
        }
    }
    let _ = file.persist(path);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_saved_root_comes_back() {
        let dir = tempfile::tempdir().expect("tempdir");
        let file = dir.path().join("disktree/last-root");
        let root = dir.path().to_path_buf();
        save_to(&file, &root);
        assert_eq!(load_from(&file), Some(root));
    }

    #[test]
    fn a_directory_that_is_gone_is_not_remembered() {
        // An unplugged drive, a deleted folder: both read as "never written".
        let dir = tempfile::tempdir().expect("tempdir");
        let file = dir.path().join("last-root");
        save_to(&file, &dir.path().join("gone"));
        assert_eq!(load_from(&file), None);
    }

    #[test]
    fn nothing_written_is_no_choice() {
        let dir = tempfile::tempdir().expect("tempdir");
        assert_eq!(load_from(&dir.path().join("last-root")), None);
    }

    #[test]
    fn the_last_root_scanned_comes_first_and_only_once() {
        let dir = tempfile::tempdir().expect("tempdir");
        let file = dir.path().join("recent-roots");
        for name in ["one", "two"] {
            std::fs::create_dir_all(dir.path().join(name)).expect("mkdir");
        }
        let one = dir.path().join("one");
        let two = dir.path().join("two");
        remember_recent_in(&file, &one);
        remember_recent_in(&file, &two);
        // Scanning `one` again moves it up; it does not appear twice.
        remember_recent_in(&file, &one);
        assert_eq!(load_recent_from(&file), vec![one, two]);
    }

    #[test]
    fn the_recent_list_keeps_ten() {
        let dir = tempfile::tempdir().expect("tempdir");
        let file = dir.path().join("recent-roots");
        let roots: Vec<PathBuf> = (0..RECENT_MAX + 3)
            .map(|index| {
                let root = dir.path().join(format!("r{index}"));
                std::fs::create_dir_all(&root).expect("mkdir");
                root
            })
            .collect();
        for root in &roots {
            remember_recent_in(&file, root);
        }
        let listed = load_recent_from(&file);
        assert_eq!(listed.len(), RECENT_MAX);
        assert_eq!(listed.first(), roots.last());
    }

    #[test]
    fn a_recent_directory_that_is_gone_is_dropped() {
        let dir = tempfile::tempdir().expect("tempdir");
        let file = dir.path().join("recent-roots");
        save_recent_to(
            &file,
            &[dir.path().join("gone"), dir.path().to_path_buf()],
        );
        assert_eq!(load_recent_from(&file), vec![dir.path().to_path_buf()]);
    }
}
