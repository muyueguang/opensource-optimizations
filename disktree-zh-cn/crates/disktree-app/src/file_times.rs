//! Filesystem attributes shown in the hover card: created, modified and
//! accessed. The scan tree only carries modification time, so these are read
//! from the path itself, cached for the hovered item by the caller.

use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use chrono::{Local, TimeZone as _};

/// Unix seconds for the three timestamps Windows' file properties show.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FileTimes {
    pub created: Option<i64>,
    pub modified: Option<i64>,
    pub accessed: Option<i64>,
}

impl FileTimes {
    /// Read the three timestamps, leaving unavailable ones as `None`.
    pub fn read(path: &Path) -> Self {
        let Ok(meta) = std::fs::metadata(path) else {
            return Self::default();
        };
        Self {
            created: to_unix(meta.created()),
            modified: to_unix(meta.modified()),
            accessed: to_unix(meta.accessed()),
        }
    }

    /// Format a Unix timestamp in local time, or「未知」when absent.
    pub fn label(unix: Option<i64>) -> String {
        let Some(seconds) = unix.filter(|seconds| *seconds > 0) else {
            return "未知".to_string();
        };
        Local.timestamp_opt(seconds, 0).single().map_or_else(
            || "未知".to_string(),
            |time| time.format("%Y-%m-%d %H:%M:%S").to_string(),
        )
    }
}

fn to_unix(time: std::io::Result<SystemTime>) -> Option<i64> {
    let time = time.ok()?;
    let seconds = time.duration_since(UNIX_EPOCH).ok()?.as_secs();
    i64::try_from(seconds).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_real_file_reports_a_modifiable_time() {
        let dir = tempfile::tempdir().expect("tempdir");
        let file = dir.path().join("sample.txt");
        std::fs::write(&file, b"sample").expect("write");
        let times = FileTimes::read(&file);
        assert!(times.modified.is_some());
        assert!(times.created.is_some());
        assert!(times.accessed.is_some());
        assert_ne!(FileTimes::label(times.modified), "未知");
    }

    #[test]
    fn a_missing_path_has_no_times() {
        let dir = tempfile::tempdir().expect("tempdir");
        let times = FileTimes::read(&dir.path().join("gone"));
        assert_eq!(times, FileTimes::default());
        assert_eq!(FileTimes::label(times.modified), "未知");
    }

    #[test]
    fn zero_and_missing_timestamps_read_as_unknown() {
        assert_eq!(FileTimes::label(None), "未知");
        assert_eq!(FileTimes::label(Some(0)), "未知");
        assert_eq!(FileTimes::label(Some(1_700_000_000)).len(), 19);
    }
}
