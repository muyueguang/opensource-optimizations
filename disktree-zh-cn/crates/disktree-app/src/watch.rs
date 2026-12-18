//! Watching the directory on screen: a file made, removed or renamed in
//! another program shows up in the window without leaving it.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use notify::{RecursiveMode, Watcher as _};

/// How long the directory has to stay quiet before it is walked again: one
/// action in a file manager arrives as a create, a write and a close, and
/// walking on the first of them would show a half-made file.
pub const QUIET: Duration = Duration::from_millis(400);

/// A watch on the one directory the window draws.
pub struct LayerWatch {
    /// Held only to keep the watch alive: dropping it stops the events.
    _watcher: notify::RecommendedWatcher,
    /// The directory being watched.
    pub path: PathBuf,
    /// Something happened since the last walk.
    dirty: Arc<AtomicBool>,
    /// When the last event arrived, or when the watch started.
    last: Arc<Mutex<Instant>>,
}

impl LayerWatch {
    /// Watch `path` itself, not what is beneath it: the window draws one
    /// level, and a tree below it can be far larger than that level. `None`
    /// when the platform offers no watch for it, which leaves the window on
    /// the reload it does when it comes back to the front.
    pub fn start(path: &Path) -> Option<Self> {
        let dirty = Arc::new(AtomicBool::new(false));
        let last = Arc::new(Mutex::new(Instant::now()));
        let (seen, at) = (Arc::clone(&dirty), Arc::clone(&last));
        let mut watcher = notify::recommended_watcher(
            move |event: notify::Result<notify::Event>| {
                // An error means events were lost, which is a change like any
                // other: the directory is walked again either way. A read of a
                // file is not a change to the level it sits in.
                if let Ok(event) = event
                    && event.kind.is_access()
                {
                    return;
                }
                if let Ok(mut at) = at.lock() {
                    *at = Instant::now();
                }
                seen.store(true, Ordering::Relaxed);
            },
        )
        .ok()?;
        watcher.watch(path, RecursiveMode::NonRecursive).ok()?;
        Some(Self {
            _watcher: watcher,
            path: path.to_path_buf(),
            dirty,
            last,
        })
    }

    /// Whether something happened and the directory has been quiet since.
    /// The flag is cleared, so a burst of events walks the directory once.
    pub fn take_if_settled(&self) -> bool {
        if !self.dirty.load(Ordering::Relaxed) || !self.settled() {
            return false;
        }
        self.dirty.store(false, Ordering::Relaxed);
        true
    }

    fn settled(&self) -> bool {
        match self.last.lock() {
            Ok(at) => at.elapsed() >= QUIET,
            // Waiting is the safe side of a lock left poisoned: the next tick
            // asks again and the directory is not walked mid-burst.
            Err(_) => false,
        }
    }
}

impl std::fmt::Debug for LayerWatch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LayerWatch")
            .field("path", &self.path)
            .finish_non_exhaustive()
    }
}
