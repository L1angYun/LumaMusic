// Build script for the Luma Music setup binary.
//
// It does three things:
//   1. compiles the Win32 manifest, icon and VERSIONINFO into a .res file;
//   2. embeds the uninstaller binary and the release documents/executable into
//      a compact, per-file SHA-256 verified archive (payload.bin);
//   3. makes every input visible to Cargo's change detection.
//
// The release payload normally comes from dist/ (or LUMA_PAYLOAD_DIR supplied
// by tools/package.py). A checkout without dist still compiles a setup binary
// with an empty payload marker; that binary refuses to install with exit code
// 11 instead of writing incomplete files.
include!("build_support.rs");

use flate2::Compression;
use flate2::write::ZlibEncoder;
use sha2::{Digest, Sha256};
use std::io::Write;

const PAYLOAD_FILES: [&str; 5] = [
    "LumaMusic.exe",
    "Uninstall.exe",
    "README.md",
    "LICENSE",
    "THIRD_PARTY_NOTICES.txt",
];
const MANIFEST_NAME: &str = "install-manifest.json";

fn digest_hex(data: &[u8]) -> String {
    let digest = Sha256::digest(data);
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn build_uninstaller(out: &Path) -> PathBuf {
    let cargo = env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let manifest = manifest_dir().join("uninstaller").join("Cargo.toml");
    let target = out.join("uninstaller-target");
    let output = Command::new(&cargo)
        .arg("build")
        .arg("--release")
        .arg("--offline")
        .arg("--manifest-path")
        .arg(&manifest)
        .arg("--bin")
        .arg("luma-uninstaller")
        .arg("--target-dir")
        .arg(&target)
        .output()
        .unwrap_or_else(|error| panic!("failed to start cargo for the uninstaller: {error}"));
    if !output.status.success() {
        panic!(
            "failed to build luma-uninstaller:\n{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }
    let exe = target.join("release").join("luma-uninstaller.exe");
    if !exe.is_file() {
        panic!("luma-uninstaller.exe was not produced at {}", exe.display());
    }
    exe
}

fn main() {
    let out = out_dir();
    let here = manifest_dir();
    for path in [
        "build.rs",
        "build_support.rs",
        "app.manifest",
        "src",
        "uninstaller/Cargo.toml",
        "uninstaller/build.rs",
        "uninstaller/src",
    ] {
        println!("cargo:rerun-if-changed={}", here.join(path).display());
    }
    for name in ["LUMA_PAYLOAD_DIR", "LUMA_UNINSTALLER_EXE"] {
        println!("cargo:rerun-if-env-changed={name}");
    }
    let workspace = here.join("../..");
    println!(
        "cargo:rerun-if-changed={}",
        workspace.join("resources/luma.ico").display()
    );

    let icon = out.join("app.ico");
    prepare_icon(&icon, &workspace);
    let version = env::var("CARGO_PKG_VERSION").expect("CARGO_PKG_VERSION");
    let rc = out.join("app.rc");
    let res = out.join("app.res");
    write_rc(
        &rc,
        &icon,
        &here.join("app.manifest"),
        "Luma Music Setup",
        "luma-setup",
        &format!("LumaMusic-{version}-windows-x64-setup.exe"),
        &version,
    );
    compile_resource(&rc, &res);
    println!("cargo:rustc-link-arg-bin=luma-setup={}", res.display());

    let payload_dir = env::var_os("LUMA_PAYLOAD_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| workspace.join("dist"));
    let payload_names = [
        "LumaMusic.exe",
        "README.md",
        "LICENSE",
        "THIRD_PARTY_NOTICES.txt",
    ];
    // dist/ is rebuilt by the application build; re-embed the payload whenever
    // any published file (or the directory listing) changes.
    println!("cargo:rerun-if-changed={}", payload_dir.display());
    for name in payload_names {
        println!(
            "cargo:rerun-if-changed={}",
            payload_dir.join(name).display()
        );
    }
    if let Some(path) = env::var_os("LUMA_UNINSTALLER_EXE") {
        println!("cargo:rerun-if-changed={}", PathBuf::from(path).display());
    }
    let payload_out = out.join("payload.bin");
    if !payload_names
        .iter()
        .all(|name| payload_dir.join(name).is_file())
    {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(b"LUMAINST");
        bytes.extend_from_slice(&1u32.to_le_bytes());
        bytes.extend_from_slice(&0u32.to_le_bytes());
        fs::write(&payload_out, bytes).expect("write empty payload marker");
        println!(
            "cargo:warning=Luma Music payload files are missing from {}; setup will refuse to install until dist/ or LUMA_PAYLOAD_DIR provides them",
            payload_dir.display()
        );
        return;
    }
    let uninstaller = match env::var_os("LUMA_UNINSTALLER_EXE") {
        Some(path) if Path::new(&path).is_file() => PathBuf::from(path),
        _ => build_uninstaller(&out),
    };
    let mut files: Vec<(String, Vec<u8>)> = Vec::new();
    for name in PAYLOAD_FILES {
        let path = if name == "Uninstall.exe" {
            uninstaller.clone()
        } else {
            payload_dir.join(name)
        };
        files.push((
            name.to_string(),
            fs::read(&path).unwrap_or_else(|error| panic!("read {}: {error}", path.display())),
        ));
    }
    let manifest_files: Vec<serde_json::Value> = files
        .iter()
        .map(|(name, data)| {
            serde_json::json!({
                "name": name,
                "size": data.len() as u64,
                "sha256": digest_hex(data),
            })
        })
        .collect();
    let manifest = serde_json::json!({
        "schema": 1,
        "name": "Luma Music",
        "version": version,
        "files": manifest_files,
    });
    let manifest_bytes = serde_json::to_vec_pretty(&manifest).expect("serialize payload manifest");
    files.push((MANIFEST_NAME.to_string(), manifest_bytes));

    let mut archive = Vec::new();
    archive.extend_from_slice(b"LUMAINST");
    archive.extend_from_slice(&1u32.to_le_bytes());
    archive.extend_from_slice(&(files.len() as u32).to_le_bytes());
    for (name, data) in &files {
        let mut encoder = ZlibEncoder::new(Vec::new(), Compression::new(9));
        encoder.write_all(data).expect("compress payload entry");
        let compressed = encoder.finish().expect("finish payload entry");
        let digest = Sha256::digest(data);
        archive.extend_from_slice(&(name.len() as u16).to_le_bytes());
        archive.extend_from_slice(name.as_bytes());
        archive.extend_from_slice(&(data.len() as u64).to_le_bytes());
        archive.extend_from_slice(&(compressed.len() as u64).to_le_bytes());
        archive.extend_from_slice(&digest[..]);
        archive.extend_from_slice(&compressed);
    }
    fs::write(&payload_out, archive).expect("write payload archive");
}
