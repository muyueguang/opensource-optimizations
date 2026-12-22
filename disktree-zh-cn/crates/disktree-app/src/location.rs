//! What the app remembers between launches — the last folder, the recent
//! folders and the side panel's width — in one `settings.txt`.
//!
//! Closing the window is not a moment the app can be sure of: a kill, a
//! crash or a log-out all end it without a chance to write. So each choice
//! is written when it is made and only read again at launch.

use std::io::Write as _;
use std::path::{Path, PathBuf};

/// The settings file lives in the executable's own folder, so the whole
/// folder can be copied or moved and still open as it was left. Only when
/// that folder cannot be written to, as in Program Files, does the per-user
/// config directory hold it instead.
const FILE: &str = "settings.txt";

/// Older versions kept the last and recent roots in two separate files. They
/// are read once when `settings.txt` does not exist yet and are left in place.
const LEGACY_LAST: &str = "last-root.txt";
const LEGACY_RECENT: &str = "recent-roots.txt";

/// How many roots the list keeps: a day's work or so, short enough that the
/// picker needs no scrolling.
pub const RECENT_MAX: usize = 10;

/// Where the settings live.
pub fn path() -> Option<PathBuf> {
    file_path(FILE)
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
    let settings = read_settings(path);
    settings.last_root.filter(|root| root.is_dir())
}

fn save_to(path: &Path, root: &Path) {
    let mut settings = read_settings(path);
    settings.last_root = Some(root.to_path_buf());
    write_settings(path, &settings);
}

/// The roots scanned before, newest first. Directories that have since gone
/// are left out, as an unplugged drive must not fill the picker with rows that
/// only fail when clicked.
pub fn load_recent() -> Vec<PathBuf> {
    path().as_deref().map(load_recent_from).unwrap_or_default()
}

/// Put `root` at the front of the list, once: scanning a folder again moves it
/// up rather than adding a second row for it.
pub fn remember_recent(root: &Path) {
    let Some(path) = path() else {
        return;
    };
    remember_recent_in(&path, root);
}

fn remember_recent_in(path: &Path, root: &Path) {
    let mut settings = read_settings(path);
    settings.recent.retain(|known| known != root);
    settings.recent.insert(0, root.to_path_buf());
    settings.recent.truncate(RECENT_MAX);
    write_settings(path, &settings);
}

fn load_recent_from(path: &Path) -> Vec<PathBuf> {
    read_settings(path)
        .recent
        .into_iter()
        .filter(|root| root.is_dir())
        .take(RECENT_MAX)
        .collect()
}

/// The side panel width remembered from the last drag, clamped by the caller
/// to the range the handle can reach.
pub fn load_panel_rems() -> Option<f32> {
    path().as_deref().and_then(load_panel_rems_from)
}

fn load_panel_rems_from(path: &Path) -> Option<f32> {
    read_settings(path)
        .panel_rems
        .map(crate::state::clamp_panel_rems)
}

/// Remember the side panel width for the next launch.
pub fn save_panel_rems(rems: f32) {
    if let Some(path) = path() {
        save_panel_rems_to(&path, rems);
    }
}

fn save_panel_rems_to(path: &Path, rems: f32) {
    let mut settings = read_settings(path);
    settings.panel_rems = rems
        .is_finite()
        .then(|| crate::state::clamp_panel_rems(rems));
    write_settings(path, &settings);
}

#[derive(Clone, Debug, Default, PartialEq)]
struct Settings {
    last_root: Option<PathBuf>,
    recent: Vec<PathBuf>,
    panel_rems: Option<f32>,
}

/// Read `settings.txt`, migrating the two old files once if it does not exist.
fn read_settings(path: &Path) -> Settings {
    if let Ok(text) = std::fs::read_to_string(path) {
        return parse_settings(&text);
    }
    let mut settings = Settings::default();
    if let Ok(text) = std::fs::read_to_string(path.with_file_name(LEGACY_LAST))
    {
        let trimmed = text.trim();
        if !trimmed.is_empty() {
            settings.last_root = Some(PathBuf::from(trimmed));
        }
    }
    if let Ok(text) =
        std::fs::read_to_string(path.with_file_name(LEGACY_RECENT))
    {
        settings.recent = parse_recent_text(&text);
    }
    if settings.last_root.is_some() || !settings.recent.is_empty() {
        write_settings(path, &settings);
    }
    settings
}

fn parse_settings(text: &str) -> Settings {
    let mut settings = Settings::default();
    for line in text.lines() {
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let key = key.trim();
        let value = value.trim();
        if value.is_empty() {
            continue;
        }
        match key {
            "last_root" => settings.last_root = Some(PathBuf::from(value)),
            "recent_root" => {
                let root = PathBuf::from(value);
                if !settings.recent.contains(&root) {
                    settings.recent.push(root);
                }
            }
            "panel_rems" => {
                if let Ok(rems) = value.parse::<f32>()
                    && rems.is_finite()
                {
                    settings.panel_rems = Some(rems);
                }
            }
            _ => {}
        }
    }
    settings.recent.truncate(RECENT_MAX);
    settings
}

fn parse_recent_text(text: &str) -> Vec<PathBuf> {
    let mut recent = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let root = PathBuf::from(line);
        if !recent.contains(&root) {
            recent.push(root);
        }
    }
    recent.truncate(RECENT_MAX);
    recent
}

fn write_settings(path: &Path, settings: &Settings) {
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
    if let Some(root) = &settings.last_root
        && writeln!(file, "last_root={}", root.display()).is_err()
    {
        return;
    }
    for root in &settings.recent {
        if writeln!(file, "recent_root={}", root.display()).is_err() {
            return;
        }
    }
    if let Some(rems) = settings.panel_rems
        && writeln!(file, "panel_rems={rems}").is_err()
    {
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
        let file = dir.path().join("disktree/settings.txt");
        let root = dir.path().to_path_buf();
        save_to(&file, &root);
        assert_eq!(load_from(&file), Some(root));
        assert_eq!(load_panel_rems_from(&file), None);
        assert!(load_recent_from(&file).is_empty());
    }

    #[test]
    fn a_directory_that_is_gone_is_not_remembered() {
        // An unplugged drive, a deleted folder: both read as "never written".
        let dir = tempfile::tempdir().expect("tempdir");
        let file = dir.path().join("settings.txt");
        save_to(&file, &dir.path().join("gone"));
        assert_eq!(load_from(&file), None);
    }

    #[test]
    fn nothing_written_is_no_choice() {
        let dir = tempfile::tempdir().expect("tempdir");
        assert_eq!(load_from(&dir.path().join("settings.txt")), None);
        assert!(!dir.path().join("settings.txt").exists());
    }

    #[test]
    fn the_last_root_scanned_comes_first_and_only_once() {
        let dir = tempfile::tempdir().expect("tempdir");
        let file = dir.path().join("settings.txt");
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
        let file = dir.path().join("settings.txt");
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
        let file = dir.path().join("settings.txt");
        let mut settings = read_settings(&file);
        settings.recent =
            vec![dir.path().join("gone"), dir.path().to_path_buf()];
        write_settings(&file, &settings);
        assert_eq!(load_recent_from(&file), vec![dir.path().to_path_buf()]);
    }

    #[test]
    fn one_file_keeps_last_recent_and_panel_width() {
        let dir = tempfile::tempdir().expect("tempdir");
        let file = dir.path().join("settings.txt");
        let root = dir.path().to_path_buf();
        save_to(&file, &root);
        remember_recent_in(&file, &root);
        save_panel_rems_to(&file, 25.5);
        assert_eq!(load_from(&file), Some(root.clone()));
        assert_eq!(load_recent_from(&file), vec![root]);
        assert_eq!(load_panel_rems_from(&file), Some(25.5));
        assert!(!dir.path().join(LEGACY_LAST).exists());
        let text = std::fs::read_to_string(&file).expect("settings");
        assert!(text.contains("last_root="));
        assert!(text.contains("recent_root="));
        assert!(text.contains("panel_rems=25.5"));
    }

    #[test]
    fn old_files_migrate_once_and_stay_in_place() {
        let dir = tempfile::tempdir().expect("tempdir");
        let file = dir.path().join("settings.txt");
        let root = dir.path().to_path_buf();
        std::fs::write(
            dir.path().join(LEGACY_LAST),
            format!("{}\n", root.display()),
        )
        .expect("write");
        std::fs::write(
            dir.path().join(LEGACY_RECENT),
            format!("{}\n{}", root.display(), root.join("gone").display()),
        )
        .expect("write");
        assert_eq!(load_from(&file), Some(root.clone()));
        assert_eq!(load_recent_from(&file), vec![root.clone()]);
        assert!(file.exists());
        // Old files remain for an older build, and the new file is the source.
        assert!(dir.path().join(LEGACY_LAST).exists());
        assert!(dir.path().join(LEGACY_RECENT).exists());
        std::fs::write(dir.path().join(LEGACY_LAST), "ignored").expect("write");
        assert_eq!(load_from(&file), Some(root));
    }

    #[test]
    fn panel_width_is_clamped_and_bad_values_ignored() {
        let dir = tempfile::tempdir().expect("tempdir");
        let file = dir.path().join("settings.txt");
        save_panel_rems_to(&file, 99.0);
        assert_eq!(
            load_panel_rems_from(&file),
            Some(crate::state::PANEL_MAX_REMS)
        );
        save_panel_rems_to(&file, 1.0);
        assert_eq!(
            load_panel_rems_from(&file),
            Some(crate::state::PANEL_MIN_REMS)
        );
        std::fs::write(&file, "last_root=\npanel_rems=\npanel_rems=abc\n")
            .expect("write");
        assert_eq!(load_panel_rems_from(&file), None);
    }

    #[test]
    fn a_path_with_an_equals_sign_survives() {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path().join("a=b");
        std::fs::create_dir_all(&root).expect("mkdir");
        let file = dir.path().join("settings.txt");
        save_to(&file, &root);
        remember_recent_in(&file, &root);
        assert_eq!(load_from(&file), Some(root.clone()));
        assert_eq!(load_recent_from(&file), vec![root]);
    }
}
