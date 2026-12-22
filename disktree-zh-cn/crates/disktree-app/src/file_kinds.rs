//! What a file is, judged from its name alone: the colour the mosaic gives
//! it in the name, file-count and size views.
//!
//! The common kinds carry a fixed colour so a `.jpg` is the same green in
//! every directory. Anything unrecognised is its own extension for as long as
//! the directory on screen has room in the dynamic palette; past that it
//! falls into「其他」.
//!
//! Thunder's unfinished downloads (`.emule.xltd`, `.xltd`) are matched before
//! the last dot is even looked at, since the visible extension is only the
//! tail of it.

/// One of the common kinds, each with a fixed colour.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum FixedKind {
    Image,
    Video,
    Audio,
    Document,
    Spreadsheet,
    Presentation,
    Archive,
    Program,
    Code,
    Font,
    ThunderTemp,
    Temp,
}

impl FixedKind {
    /// Every fixed kind, in the order the colour table numbers them.
    pub const ALL: [Self; 12] = [
        Self::Image,
        Self::Video,
        Self::Audio,
        Self::Document,
        Self::Spreadsheet,
        Self::Presentation,
        Self::Archive,
        Self::Program,
        Self::Code,
        Self::Font,
        Self::ThunderTemp,
        Self::Temp,
    ];

    pub const fn index(self) -> usize {
        match self {
            Self::Image => 0,
            Self::Video => 1,
            Self::Audio => 2,
            Self::Document => 3,
            Self::Spreadsheet => 4,
            Self::Presentation => 5,
            Self::Archive => 6,
            Self::Program => 7,
            Self::Code => 8,
            Self::Font => 9,
            Self::ThunderTemp => 10,
            Self::Temp => 11,
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Image => "图片",
            Self::Video => "视频",
            Self::Audio => "音频",
            Self::Document => "文档",
            Self::Spreadsheet => "表格",
            Self::Presentation => "演示",
            Self::Archive => "压缩包",
            Self::Program => "程序",
            Self::Code => "代码",
            Self::Font => "字体",
            Self::ThunderTemp => "迅雷临时",
            Self::Temp => "临时文件",
        }
    }
}

/// What a file name says about its type, before dynamic colours are handed
/// out.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum RawType {
    /// A common kind with a fixed colour.
    Fixed(FixedKind),
    /// An extension the fixed table does not know, lowercased.
    UnknownExt(String),
    /// No extension at all (or a name that is only an extension).
    NoType,
}

/// The raw type of `name`. Case-insensitive; the name may be Chinese, numbered
/// or have several dots.
pub fn raw_type(name: &str) -> RawType {
    let lower = name.to_lowercase();
    let Some((stem, extension)) = lower.rsplit_once('.') else {
        return RawType::NoType;
    };
    if stem.is_empty() || extension.is_empty() {
        return RawType::NoType;
    }
    // Thunder's temporary downloads: check before the generic extension so
    // `.emule.xltd` is not mistaken for an unknown extension.
    if extension == "xltd" {
        return RawType::Fixed(FixedKind::ThunderTemp);
    }
    let fixed = match extension {
        "jpg" | "jpeg" | "png" | "gif" | "bmp" | "webp" | "svg" | "heic"
        | "heif" | "tif" | "tiff" | "ico" | "psd" | "raw" | "cr2" | "nef" => {
            Some(FixedKind::Image)
        }
        "mp4" | "mkv" | "avi" | "mov" | "wmv" | "flv" | "webm" | "m4v"
        | "mpg" | "mpeg" | "rmvb" | "m2ts" => Some(FixedKind::Video),
        "mp3" | "flac" | "wav" | "aac" | "ogg" | "m4a" | "wma" | "ape"
        | "opus" | "mid" | "midi" => Some(FixedKind::Audio),
        "pdf" | "doc" | "docx" | "txt" | "md" | "rtf" | "odt" | "wps"
        | "epub" | "mobi" => Some(FixedKind::Document),
        "xls" | "xlsx" | "csv" | "ods" | "et" | "numbers" => {
            Some(FixedKind::Spreadsheet)
        }
        "ppt" | "pptx" | "odp" | "dps" | "key" => Some(FixedKind::Presentation),
        "zip" | "rar" | "7z" | "tar" | "gz" | "bz2" | "xz" | "tgz" | "iso"
        | "cab" | "zst" => Some(FixedKind::Archive),
        "exe" | "msi" | "dll" | "bat" | "cmd" | "com" | "scr" | "sys"
        | "drv" | "ocx" => Some(FixedKind::Program),
        "rs" | "py" | "js" | "jsx" | "ts" | "tsx" | "c" | "cc" | "cpp"
        | "cxx" | "h" | "hpp" | "java" | "go" | "json" | "html" | "htm"
        | "css" | "scss" | "sass" | "sh" | "bash" | "zsh" | "ps1" | "lua"
        | "rb" | "php" | "sql" | "yaml" | "yml" | "toml" | "xml" | "cs"
        | "swift" | "kt" | "vue" | "svelte" => Some(FixedKind::Code),
        "ttf" | "otf" | "woff" | "woff2" | "eot" | "fon" => {
            Some(FixedKind::Font)
        }
        "tmp" | "temp" | "part" | "crdownload" | "cache" | "lui" => {
            Some(FixedKind::Temp)
        }
        _ => None,
    };
    match fixed {
        Some(kind) => RawType::Fixed(kind),
        None => RawType::UnknownExt(extension.to_string()),
    }
}

/// How a file's type reads in the side panel.
pub fn describe(name: &str) -> String {
    match raw_type(name) {
        RawType::Fixed(kind) => kind.label().to_string(),
        RawType::UnknownExt(extension) => format!(".{extension}"),
        RawType::NoType => "其他".to_string(),
    }
}

/// A stable tie-break order for raw types, used when two kinds hold the same
/// number of bytes.
pub fn order_key(raw: &RawType) -> (u8, String) {
    match raw {
        RawType::Fixed(kind) => (0, format!("{:02}", kind.index())),
        RawType::UnknownExt(extension) => (1, extension.clone()),
        RawType::NoType => (2, String::new()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extensions_are_matched_case_insensitively() {
        assert_eq!(
            raw_type("年度总结 2026.DOCX"),
            RawType::Fixed(FixedKind::Document)
        );
        assert_eq!(raw_type("照片_001.JPG"), RawType::Fixed(FixedKind::Image));
        assert_eq!(
            raw_type("项目排期（终版）.xlsx"),
            RawType::Fixed(FixedKind::Spreadsheet)
        );
        assert_eq!(
            raw_type("会议录音 03.mp3"),
            RawType::Fixed(FixedKind::Audio)
        );
        assert_eq!(
            raw_type("安装包_v2.1.4.exe"),
            RawType::Fixed(FixedKind::Program)
        );
        assert_eq!(
            raw_type("备份-2026-11-30.tar.gz"),
            RawType::Fixed(FixedKind::Archive)
        );
    }

    #[test]
    fn thunder_temporary_downloads_are_their_own_kind() {
        for name in [
            "下载中.emule.xltd",
            "电影.2026.1080P.XLTD",
            "DL_12345.xltd",
            "name.emule.xltd",
        ] {
            assert_eq!(
                raw_type(name),
                RawType::Fixed(FixedKind::ThunderTemp),
                "{name}"
            );
        }
    }

    #[test]
    fn names_without_an_extension_or_with_a_new_one_are_kept_apart() {
        assert_eq!(raw_type("README"), RawType::NoType);
        assert_eq!(raw_type(".gitignore"), RawType::NoType);
        assert_eq!(raw_type("trailing."), RawType::NoType);
        assert_eq!(
            raw_type("样本.XYZ"),
            RawType::UnknownExt("xyz".to_string())
        );
        assert_eq!(describe("样本.xyz"), ".xyz");
        assert_eq!(describe("README"), "其他");
        assert_eq!(describe("下载中.emule.xltd"), "迅雷临时");
    }

    #[test]
    fn every_fixed_kind_sits_at_its_own_index() {
        for (position, kind) in FixedKind::ALL.iter().enumerate() {
            assert_eq!(kind.index(), position, "{kind:?}");
            assert!(!kind.label().is_empty());
        }
    }
}
