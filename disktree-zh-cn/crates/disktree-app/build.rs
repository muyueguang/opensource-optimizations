#[cfg(windows)]
fn main() {
    use std::{env, fs, path::PathBuf, process::Command};

    let icon = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").unwrap())
        .join("../../assets/disktree.ico")
        .canonicalize()
        .expect("Windows icon asset is missing");
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let rc = out.join("disktree.rc");
    let res = out.join("disktree.res");

    // rc.exe treats backslashes inside quoted paths as separators, not escapes.
    let icon_path = icon.to_string_lossy().replace('\\', "/");
    // The icon and the version block live in one script: Explorer's properties
    // dialog would otherwise show an empty product name and version, which
    // makes two builds of this exe impossible to tell apart.
    fs::write(
        &rc,
        format!(
            "#pragma code_page(65001)\n1 ICON \"{icon_path}\"\n{VERSION_INFO}"
        ),
    )
    .expect("could not write Windows icon resource script");

    // Cargo can run outside a Visual Studio prompt, where the SDK bin is not
    // on PATH even though the MSVC linker and Windows SDK are installed.
    let rc_exe = env::var_os("DISKTREE_RC").map_or_else(
        || {
            let sdk_bin = env::var_os("WindowsSdkDir")
                .map(PathBuf::from)
                .or_else(|| {
                    env::var_os("ProgramFiles(x86)")
                        .map(|root| PathBuf::from(root).join("Windows Kits/10"))
                })
                .expect("Windows SDK is required to embed the icon")
                .join("bin");
            let host = match env::consts::ARCH {
                "x86_64" => "x64",
                "aarch64" => "arm64",
                "x86" => "x86",
                other => panic!("unsupported Windows build host: {other}"),
            };
            let mut versions: Vec<_> = fs::read_dir(&sdk_bin)
                .expect("Windows SDK bin directory is missing")
                .filter_map(Result::ok)
                .map(|entry| entry.path().join(host).join("rc.exe"))
                .filter(|path| path.is_file())
                .collect();
            versions.sort();
            versions
                .pop()
                .expect("rc.exe is missing from the Windows SDK")
        },
        PathBuf::from,
    );
    let status = Command::new(rc_exe)
        .arg("/nologo")
        .arg(format!("/fo{}", res.display()))
        .arg(&rc)
        .status()
        .expect("could not start rc.exe to embed the Windows icon");
    assert!(
        status.success(),
        "rc.exe failed to compile the Windows icon"
    );

    println!("cargo:rerun-if-changed={}", icon.display());
    println!("cargo:rustc-link-arg-bin=disktree={}", res.display());
}

#[cfg(not(windows))]
fn main() {}

/// The app's `VERSIONINFO`: product name, version, copyright, language 0x0804
/// (Chinese, simplified) at code page 1200. The `FILEOS`/`FILETYPE` values are
/// spelled as numbers so the script needs no `winver.h` on the include path.
const VERSION_INFO: &str = r#"
1 VERSIONINFO
FILEVERSION     0,11,0,6
PRODUCTVERSION  0,11,0,6
FILEFLAGSMASK   0x3fL
FILEFLAGS       0x0L
FILEOS          0x00040004L
FILETYPE        0x00000001L
FILESUBTYPE     0x00000000L
BEGIN
    BLOCK "StringFileInfo"
    BEGIN
        BLOCK "080404b0"
        BEGIN
            VALUE "CompanyName",      "Tobi Lütke"
            VALUE "FileDescription",  "DiskTree 磁盘占用分析（简体中文版）"
            VALUE "FileVersion",      "0.11.0.6"
            VALUE "InternalName",     "disktree"
            VALUE "LegalCopyright",   "MIT License · Copyright (c) 2026 Tobi Lütke"
            VALUE "OriginalFilename", "disktree.exe"
            VALUE "ProductName",      "DiskTree 简体中文版"
            VALUE "ProductVersion",   "0.11.0-zh-cn.6"
        END
    END
    BLOCK "VarFileInfo"
    BEGIN
        VALUE "Translation", 0x804, 1200
    END
END
"#;
