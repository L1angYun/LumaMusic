//! Optional Windows-user protection for the Skills credential supplied to
//! this application. No login cookies or other applications' state are read.
use std::{
    fs::{self, File},
    io::{Read, Write},
    path::PathBuf,
    ptr::{null, null_mut},
};
use windows_sys::Win32::{
    Foundation::LocalFree,
    Security::Cryptography::{
        CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData,
    },
};
use zeroize::{Zeroize, Zeroizing};

const FILE_NAME: &str = "qq-skills.v1.dpapi";
const LIMIT: usize = 16 * 1024;
const DOMAIN: &[u8] = b"LumaMusic\0QQMusicSkills\0v1";
const LOAD_ERROR: &str = "无法读取已保存的授权，请使用原 Windows 用户或忘记后重新连接";
const SAVE_ERROR: &str = "无法保存授权。请检查数据目录权限或先忘记旧授权";
const REMOVE_ERROR: &str = "无法移除已保存的授权。请检查 LumaData 目录权限后重试";

/// DPAPI allocates the output with LocalAlloc, including decrypted bytes.
struct Output(CRYPT_INTEGER_BLOB);

impl Drop for Output {
    fn drop(&mut self) {
        if !self.0.pbData.is_null() {
            // SAFETY: We own the system-allocated output until LocalFree.
            unsafe {
                std::slice::from_raw_parts_mut(self.0.pbData, self.0.cbData as usize).zeroize();
                LocalFree(self.0.pbData.cast());
            }
        }
    }
}

fn blob(bytes: &[u8]) -> CRYPT_INTEGER_BLOB {
    CRYPT_INTEGER_BLOB {
        cbData: bytes.len() as u32,
        pbData: bytes.as_ptr().cast_mut(),
    }
}

fn process(bytes: &[u8], protect: bool) -> Option<Zeroizing<Vec<u8>>> {
    if bytes.is_empty() || bytes.len() > LIMIT {
        return None;
    }
    let input = blob(bytes);
    let domain = blob(DOMAIN);
    let mut output = Output(CRYPT_INTEGER_BLOB::default());
    // SAFETY: DPAPI only reads the input and optional application entropy.
    // Buffers are live for the entire call. No system-wide sharing flag,
    // prompt, or allocated description is requested.
    let ok = unsafe {
        if protect {
            CryptProtectData(
                &input,
                null(),
                &domain,
                null(),
                null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output.0,
            )
        } else {
            CryptUnprotectData(
                &input,
                null_mut(),
                &domain,
                null(),
                null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output.0,
            )
        }
    };
    let len = output.0.cbData as usize;
    if ok == 0 || output.0.pbData.is_null() || !(1..=LIMIT).contains(&len) {
        return None;
    }
    // SAFETY: Successful DPAPI call initialized cbData bytes before the copy.
    let out = unsafe { std::slice::from_raw_parts(output.0.pbData, len) };
    Some(Zeroizing::new(out.to_vec()))
}

pub(crate) struct Store {
    path: PathBuf,
    present: Option<bool>,
}

impl Default for Store {
    fn default() -> Self {
        Self {
            path: crate::library::data_dir().join(FILE_NAME),
            present: None,
        }
    }
}

impl Store {
    #[cfg(test)]
    pub(crate) fn isolated(dir: &std::path::Path) -> Self {
        Self {
            path: dir.join(FILE_NAME),
            present: None,
        }
    }

    pub(crate) fn present(&mut self) -> bool {
        *self
            .present
            .get_or_insert_with(|| self.path.is_absolute() && self.path.is_file())
    }

    pub(crate) fn save(&mut self, key: &str) -> Result<(), String> {
        if !self.path.is_absolute() || key.len() > 512 || !key.starts_with("qmk-") {
            return Err(SAVE_ERROR.into());
        }
        let payload = process(key.as_bytes(), true).ok_or(SAVE_ERROR)?;
        let dir = self.path.parent().ok_or(SAVE_ERROR)?;
        let save = || -> std::io::Result<()> {
            fs::create_dir_all(dir)?;
            let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
            tmp.write_all(&payload)?;
            tmp.as_file().sync_all()?;
            tmp.persist_noclobber(&self.path)?;
            Ok(())
        };
        self.present = None;
        save().map_err(|_| SAVE_ERROR.to_owned())
    }

    pub(crate) fn load(&mut self) -> Result<Zeroizing<Vec<u8>>, String> {
        self.present = None;
        if !self.path.is_absolute()
            || !self
                .path
                .symlink_metadata()
                .is_ok_and(|m| m.is_file() && m.len() <= LIMIT as u64)
        {
            return Err(LOAD_ERROR.into());
        }
        let mut payload = vec![];
        File::open(&self.path)
            .and_then(|f| f.take(LIMIT as u64 + 1).read_to_end(&mut payload))
            .map_err(|_| LOAD_ERROR)?;
        process(&payload, false)
            .filter(|k| k.len() <= 512 && k.starts_with(b"qmk-"))
            .ok_or_else(|| LOAD_ERROR.to_owned())
    }

    pub(crate) fn forget(&mut self) -> Result<(), String> {
        self.present = None;
        if !self.path.is_absolute() {
            return Err(REMOVE_ERROR.into());
        }
        match fs::remove_file(&self.path) {
            Ok(()) => Ok(()),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
            _ => Err(REMOVE_ERROR.into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn user_protected_roundtrip_rejects_corruption_and_other_slots() {
        let tmp = tempfile::tempdir().unwrap();
        let mut a = Store::isolated(tmp.path());
        let mut b = Store::isolated(tmp.path());
        let fixture = "qmk-local-only-dummy-00000000";
        assert!(!a.present());
        a.save(fixture).unwrap();
        assert!(a.present());
        assert!(b.save("qmk-local-only-other").is_err());
        let mut payload = fs::read(&a.path).unwrap();
        assert!(
            !payload
                .windows(fixture.len())
                .any(|b| b == fixture.as_bytes())
        );
        assert!(b.load().unwrap().as_slice() == fixture.as_bytes());
        payload.truncate(payload.len() / 2);
        fs::write(&a.path, payload).unwrap();
        assert!(b.load().is_err());
        fs::write(&a.path, vec![0; LIMIT + 1]).unwrap();
        assert!(b.load().is_err());
        a.forget().unwrap();
        a.forget().unwrap();
        assert!(!a.present() && a.load().is_err());
        assert!(fs::read_dir(tmp.path()).unwrap().next().is_none());
    }
}
