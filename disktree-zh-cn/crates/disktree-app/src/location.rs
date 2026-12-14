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

/// Where the memory lives.
pub fn path() -> Option<PathBuf> {
    let beside = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(Path::to_path_buf));
    if let Some(dir) = beside
        && std::fs::metadata(&dir)
            .is_ok_and(|meta| !meta.permissions().readonly())
    {
        return Some(dir.join(FILE));
    }
    crate::power::settings_path().map(|path| path.with_file_name(FILE))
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
}
