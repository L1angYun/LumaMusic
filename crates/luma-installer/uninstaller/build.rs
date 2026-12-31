// Build script for the Luma Music uninstaller binary. The uninstaller never
// embeds the application payload, which keeps it small (well below 1 MiB).
include!("../build_support.rs");

fn main() {
    let out = out_dir();
    let here = manifest_dir();
    for path in ["build.rs", "src", "Cargo.toml"] {
        println!("cargo:rerun-if-changed={}", here.join(path).display());
    }
    let shared = here.join("..");
    println!(
        "cargo:rerun-if-changed={}",
        shared.join("build_support.rs").display()
    );
    println!(
        "cargo:rerun-if-changed={}",
        shared.join("app.manifest").display()
    );
    println!(
        "cargo:rerun-if-changed={}",
        shared.join("src/common").display()
    );
    for path in ["src/sys.rs", "src/gui.rs", "src/shell.rs", "src/payload.rs"] {
        println!("cargo:rerun-if-changed={}", shared.join(path).display());
    }
    let workspace = here.join("../../..");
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
        &shared.join("app.manifest"),
        "Luma Music Uninstaller",
        "Uninstall.exe",
        "Uninstall.exe",
        &version,
    );
    compile_resource(&rc, &res);
    println!(
        "cargo:rustc-link-arg-bin=luma-uninstaller={}",
        res.display()
    );
}
