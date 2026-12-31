//! Shell Link (`.lnk`) creation via the `windows` crate. Only the setup binary
//! builds shortcuts; the uninstaller only deletes files.

use std::path::Path;

use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
    CoUninitialize, IPersistFile,
};
use windows::Win32::UI::Shell::{IShellLinkW, ShellLink};
use windows::core::{Interface, PCWSTR};

use crate::sys;

/// Creates a shortcut at `lnk` pointing to `target` with the given arguments,
/// working directory and description. The target's own icon is used.
pub fn create_shortcut(
    lnk: &Path,
    target: &Path,
    args: &str,
    working_dir: &Path,
    description: &str,
) -> Result<(), String> {
    if let Some(parent) = lnk.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|error| format!("无法创建快捷方式目录 {}: {error}", parent.display()))?;
    }
    let target_w = sys::wide(&target.to_string_lossy());
    let args_w = sys::wide(args);
    let workdir_w = sys::wide(&working_dir.to_string_lossy());
    let description_w = sys::wide(description);
    let lnk_w = sys::wide(&lnk.to_string_lossy());
    unsafe {
        let initialized = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let should_uninitialize = initialized.is_ok();
        let result: windows::core::Result<()> = (|| {
            let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
            link.SetPath(PCWSTR(target_w.as_ptr()))?;
            if !args.is_empty() {
                link.SetArguments(PCWSTR(args_w.as_ptr()))?;
            }
            link.SetWorkingDirectory(PCWSTR(workdir_w.as_ptr()))?;
            link.SetDescription(PCWSTR(description_w.as_ptr()))?;
            link.SetIconLocation(PCWSTR(target_w.as_ptr()), 0)?;
            let persist: IPersistFile = link.cast()?;
            persist.Save(PCWSTR(lnk_w.as_ptr()), true)?;
            Ok(())
        })();
        if should_uninitialize {
            CoUninitialize();
        }
        result.map_err(|error| format!("无法创建快捷方式 {}: {error}", lnk.display()))
    }
}
