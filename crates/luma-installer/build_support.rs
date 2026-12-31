// Shared build helpers for the luma-installer and luma-uninstaller build
// scripts. Included with include!(); only std is available here.
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn out_dir() -> PathBuf {
    PathBuf::from(env::var_os("OUT_DIR").expect("OUT_DIR is set by Cargo"))
}

fn manifest_dir() -> PathBuf {
    PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR is set by Cargo"))
}

fn find_rc() -> PathBuf {
    if let Some(rc) = env::var_os("RC") {
        let path = PathBuf::from(rc);
        if path.is_file() {
            return path;
        }
    }
    if let Some(paths) = env::var_os("PATH") {
        for dir in env::split_paths(&paths) {
            let candidate = dir.join("rc.exe");
            if candidate.is_file() {
                return candidate;
            }
        }
    }
    let mut roots: Vec<PathBuf> = Vec::new();
    for key in ["ProgramFiles(x86)", "ProgramFiles"] {
        if let Some(base) = env::var_os(key) {
            roots.push(PathBuf::from(base).join("Windows Kits").join("10").join("bin"));
        }
    }
    for root in roots {
        let Ok(entries) = fs::read_dir(&root) else { continue };
        let mut versions: Vec<PathBuf> = entries
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| path.is_dir())
            .collect();
        versions.sort();
        versions.reverse();
        for version in versions {
            let candidate = version.join("x64").join("rc.exe");
            if candidate.is_file() {
                return candidate;
            }
        }
    }
    panic!("rc.exe was not found. Install the Windows SDK or set the RC environment variable.");
}

fn compile_resource(rc_file: &Path, res_file: &Path) {
    let rc = find_rc();
    let output = Command::new(&rc)
        .arg("/nologo")
        .arg("/fo")
        .arg(res_file)
        .arg(rc_file)
        .output()
        .unwrap_or_else(|error| panic!("failed to run {}: {error}", rc.display()));
    if !output.status.success() {
        panic!(
            "rc.exe failed for {}:\n{}\n{}",
            rc_file.display(),
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

fn write_rc(
    rc_path: &Path,
    icon: &Path,
    manifest: &Path,
    description: &str,
    internal_name: &str,
    original_filename: &str,
    version: &str,
) {
    let mut parts: Vec<u16> = version
        .split(['.', '-', '+'])
        .take(3)
        .map(|part| part.parse::<u16>().unwrap_or(0))
        .collect();
    while parts.len() < 3 {
        parts.push(0);
    }
    let numeric = format!("{}, {}, {}, 0", parts[0], parts[1], parts[2]);
    let escape = |path: &Path| {
        path.to_string_lossy()
            .replace('\\', "\\\\")
            .replace('"', "\\\"")
    };
    let content = format!(
        r#"#pragma code_page(65001)
1 ICON "{icon}"
1 24 "{manifest}"
1 VERSIONINFO
FILEVERSION {numeric}
PRODUCTVERSION {numeric}
FILEFLAGSMASK 0x3fL
FILEFLAGS 0x0L
FILEOS 0x40004L
FILETYPE 0x1L
FILESUBTYPE 0x0L
BEGIN
  BLOCK "StringFileInfo"
  BEGIN
    BLOCK "040904b0"
    BEGIN
      VALUE "CompanyName", "L1angYun"
      VALUE "FileDescription", "{description}"
      VALUE "FileVersion", "{version}"
      VALUE "InternalName", "{internal_name}"
      VALUE "LegalCopyright", "GNU GPL v3.0"
      VALUE "OriginalFilename", "{original_filename}"
      VALUE "ProductName", "Luma Music"
      VALUE "ProductVersion", "{version}"
    END
  END
  BLOCK "VarFileInfo"
  BEGIN
    VALUE "Translation", 0x409, 1200
  END
END
"#,
        icon = escape(icon),
        manifest = escape(manifest),
        description = description,
        version = version,
        internal_name = internal_name,
        original_filename = original_filename,
    );
    fs::write(rc_path, content).expect("write generated resource script");
}

/// Reuses the shared Luma Music icon when the repository provides one,
/// otherwise draws a small procedural crescent icon so the installer still has
/// a stable, recognizable identity in Explorer and the taskbar.
fn prepare_icon(out_icon: &Path, workspace_root: &Path) {
    let brand = workspace_root.join("resources").join("luma.ico");
    if let Ok(bytes) = fs::read(&brand) {
        if bytes.len() > 6 && bytes[0] == 0 && bytes[1] == 0 && bytes[2] == 1 && bytes[3] == 0 {
            fs::write(out_icon, bytes).expect("copy brand icon");
            return;
        }
    }
    fs::write(out_icon, render_fallback_icon()).expect("write fallback icon");
}

const ICON_SIZES: [u32; 6] = [16, 24, 32, 48, 64, 128];

fn render_fallback_icon() -> Vec<u8> {
    let images: Vec<(u32, Vec<u8>)> = ICON_SIZES
        .iter()
        .map(|&size| (size, render_ico_image(size)))
        .collect();
    let mut out = Vec::new();
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&(images.len() as u16).to_le_bytes());
    let mut offset = 6u32 + 16 * images.len() as u32;
    for (size, data) in &images {
        let dim = if *size >= 256 { 0u8 } else { *size as u8 };
        out.push(dim);
        out.push(dim);
        out.push(0);
        out.push(0);
        out.extend_from_slice(&1u16.to_le_bytes());
        out.extend_from_slice(&32u16.to_le_bytes());
        out.extend_from_slice(&(data.len() as u32).to_le_bytes());
        out.extend_from_slice(&offset.to_le_bytes());
        offset += data.len() as u32;
    }
    for (_, data) in &images {
        out.extend_from_slice(data);
    }
    out
}

fn render_ico_image(size: u32) -> Vec<u8> {
    let n = size as usize;
    let ss = 4usize;
    let total = (ss * ss) as f64;
    let mut pixels = vec![0u8; n * n * 4];
    for y in 0..n {
        for x in 0..n {
            let mut acc = [0f64; 4];
            for sy in 0..ss {
                for sx in 0..ss {
                    let u = (x as f64 + (sx as f64 + 0.5) / ss as f64) / size as f64;
                    let v = (y as f64 + (sy as f64 + 0.5) / ss as f64) / size as f64;
                    if let Some((r, g, b, a)) = icon_sample(u, v) {
                        acc[0] += r * a;
                        acc[1] += g * a;
                        acc[2] += b * a;
                        acc[3] += a;
                    }
                }
            }
            let a = acc[3];
            if a > 0.0 {
                let idx = (y * n + x) * 4;
                let alpha = (a / total).clamp(0.0, 1.0);
                pixels[idx] = (acc[2] / a * 255.0).round().clamp(0.0, 255.0) as u8;
                pixels[idx + 1] = (acc[1] / a * 255.0).round().clamp(0.0, 255.0) as u8;
                pixels[idx + 2] = (acc[0] / a * 255.0).round().clamp(0.0, 255.0) as u8;
                pixels[idx + 3] = (alpha * 255.0).round().clamp(0.0, 255.0) as u8;
            }
        }
    }
    let mask_row = ((n + 31) / 32) * 4;
    let mut image = Vec::with_capacity(40 + n * n * 4 + mask_row * n);
    image.extend_from_slice(&40u32.to_le_bytes());
    image.extend_from_slice(&(size as i32).to_le_bytes());
    image.extend_from_slice(&((size as i32) * 2).to_le_bytes());
    image.extend_from_slice(&1u16.to_le_bytes());
    image.extend_from_slice(&32u16.to_le_bytes());
    image.extend_from_slice(&0u32.to_le_bytes());
    image.extend_from_slice(&((n * n * 4) as u32).to_le_bytes());
    image.extend_from_slice(&0u32.to_le_bytes());
    image.extend_from_slice(&0u32.to_le_bytes());
    image.extend_from_slice(&0u32.to_le_bytes());
    image.extend_from_slice(&0u32.to_le_bytes());
    for row in (0..n).rev() {
        image.extend_from_slice(&pixels[row * n * 4..(row + 1) * n * 4]);
    }
    image.extend(std::iter::repeat_n(0u8, mask_row * n));
    image
}

fn icon_sample(u: f64, v: f64) -> Option<(f64, f64, f64, f64)> {
    let big = ((u - 0.50).powi(2) + (v - 0.50).powi(2)).sqrt();
    let cut = ((u - 0.635).powi(2) + (v - 0.385).powi(2)).sqrt();
    if big <= 0.40 && cut >= 0.335 {
        let t = ((u * 0.45 + v * 0.55) * 1.25 - 0.12).clamp(0.0, 1.0);
        let (r, g, b) = if t < 0.5 {
            let k = t * 2.0;
            (
                lerp(0x9c as f64, 0xb3 as f64, k),
                lerp(0xb3 as f64, 0xa9 as f64, k),
                lerp(0xff as f64, 0xfe as f64, k),
            )
        } else {
            let k = (t - 0.5) * 2.0;
            (
                lerp(0xb3 as f64, 0xe5 as f64, k),
                lerp(0xa9 as f64, 0xa5 as f64, k),
                lerp(0xfe as f64, 0xd3 as f64, k),
            )
        };
        return Some((r / 255.0, g / 255.0, b / 255.0, 1.0));
    }
    // Small four-point star accent in the upper right.
    let du = (u - 0.775).abs();
    let dv = (v - 0.235).abs();
    if du.powf(0.58) + dv.powf(0.58) <= 0.278 {
        return Some((0.96, 0.97, 0.985, 1.0));
    }
    None
}

fn lerp(a: f64, b: f64, t: f64) -> f64 {
    a + (b - a) * t
}
