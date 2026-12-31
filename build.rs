//! Embed the Luma application icon and Windows version metadata.
//!
//! The icon is optional while the resource is being designed: if
//! `resources/luma.ico` is absent, or the Windows SDK resource compiler is not
//! installed, the build still succeeds and only prints a warning.
use std::{
    env, fs,
    path::{Path, PathBuf},
    process::Command,
};

fn find_rc() -> Option<PathBuf> {
    if let Some(rc) = env::var_os("RC") {
        let path = PathBuf::from(rc);
        if path.is_file() {
            return Some(path);
        }
    }
    let arch = env::var("CARGO_CFG_TARGET_ARCH").unwrap_or_else(|_| "x86_64".into());
    let arches: &[&str] = match arch.as_str() {
        "aarch64" => &["arm64", "x64", "x86"],
        "x86" => &["x86", "x64", "arm64"],
        _ => &["x64", "x86", "arm64"],
    };
    for variable in ["ProgramFiles(x86)", "ProgramFiles"] {
        let Some(base) = env::var_os(variable) else {
            continue;
        };
        let kits = Path::new(&base).join("Windows Kits").join("10").join("bin");
        let Ok(entries) = fs::read_dir(&kits) else {
            continue;
        };
        let mut versions: Vec<PathBuf> = entries
            .filter_map(|entry| entry.ok())
            .map(|entry| entry.path())
            .filter(|path| path.is_dir() && path.join("x64").join("rc.exe").is_file())
            .collect();
        versions.sort();
        for version in versions.into_iter().rev() {
            for arch in arches {
                let rc = version.join(arch).join("rc.exe");
                if rc.is_file() {
                    return Some(rc);
                }
            }
        }
    }
    None
}

fn main() {
    println!("cargo:rerun-if-changed=resources/luma.ico");
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let manifest = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").unwrap_or_default());
    let icon = manifest.join("resources").join("luma.ico");
    if !icon.is_file() {
        return;
    }
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap_or_default());
    let rc_file = out.join("luma-icon.rc");
    let res_file = out.join("luma-icon.res");
    let version = env::var("CARGO_PKG_VERSION").unwrap_or_else(|_| "0.0.0".into());
    let mut parts = version
        .split('.')
        .map(|part| part.parse::<u32>().unwrap_or(0))
        .collect::<Vec<_>>();
    parts.resize(4, 0);
    let icon_text = icon.display().to_string().replace('\\', "\\\\");
    let source = format!(
        "#pragma code_page(65001)\r\n\
         1 ICON \"{icon_text}\"\r\n\
         1 VERSIONINFO\r\n\
         FILEVERSION {},{},{},{}\r\n\
         PRODUCTVERSION {},{},{},{}\r\n\
         FILEFLAGSMASK 0x3fL\r\n\
         FILEFLAGS 0x0L\r\n\
         FILEOS 0x40004L\r\n\
         FILETYPE 0x1L\r\n\
         FILESUBTYPE 0x0L\r\n\
         BEGIN\r\n\
           BLOCK \"StringFileInfo\"\r\n\
           BEGIN\r\n\
             BLOCK \"040904b0\"\r\n\
             BEGIN\r\n\
               VALUE \"CompanyName\", \"Luma Music\"\r\n\
               VALUE \"FileDescription\", \"Luma Music\"\r\n\
               VALUE \"FileVersion\", \"{version}\"\r\n\
               VALUE \"InternalName\", \"LumaMusic.exe\"\r\n\
               VALUE \"OriginalFilename\", \"LumaMusic.exe\"\r\n\
               VALUE \"ProductName\", \"Luma Music\"\r\n\
               VALUE \"ProductVersion\", \"{version}\"\r\n\
             END\r\n\
           END\r\n\
           BLOCK \"VarFileInfo\"\r\n\
           BEGIN\r\n\
             VALUE \"Translation\", 0x409, 1200\r\n\
           END\r\n\
         END\r\n",
        parts[0], parts[1], parts[2], parts[3], parts[0], parts[1], parts[2], parts[3],
    );
    if let Err(error) = fs::write(&rc_file, source) {
        println!("cargo:warning=could not write icon resource script: {error}");
        return;
    }
    let Some(rc) = find_rc() else {
        println!("cargo:warning=rc.exe not found; building without an embedded application icon");
        return;
    };
    match Command::new(&rc)
        .arg("/nologo")
        .arg("/c")
        .arg("65001")
        .arg("/fo")
        .arg(&res_file)
        .arg(&rc_file)
        .status()
    {
        Ok(status) if status.success() => {
            println!("cargo:rustc-link-arg-bins={}", res_file.display());
        }
        Ok(status) => {
            println!(
                "cargo:warning=rc.exe failed with {status}; building without an embedded icon"
            );
        }
        Err(error) => {
            println!(
                "cargo:warning=could not run rc.exe: {error}; building without an embedded icon"
            );
        }
    }
}
