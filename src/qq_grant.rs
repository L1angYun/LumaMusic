//! Optional Windows-user protection for this application's own grants.
//! Music sign-in and Skills use different files and DPAPI purposes.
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

fn process(bytes: &[u8], protect: bool, purpose: &[u8]) -> Option<Zeroizing<Vec<u8>>> {
    if bytes.is_empty() || bytes.len() > LIMIT {
        return None;
    }
    let input = blob(bytes);
    let domain = blob(purpose);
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
        let payload = process(key.as_bytes(), true, DOMAIN).ok_or(SAVE_ERROR)?;
        self.write(&payload)
    }
    fn write(&mut self, payload: &[u8]) -> Result<(), String> {
        let dir = self.path.parent().ok_or(SAVE_ERROR)?;
        let save = || -> std::io::Result<()> {
            fs::create_dir_all(dir)?;
            let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
            tmp.write_all(payload)?;
            tmp.as_file().sync_all()?;
            tmp.persist_noclobber(&self.path)?;
            Ok(())
        };
        self.present = None;
        save().map_err(|_| SAVE_ERROR.to_owned())
    }

    fn read(&mut self) -> Result<Vec<u8>, String> {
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
        Ok(payload)
    }
    pub(crate) fn load(&mut self) -> Result<Zeroizing<Vec<u8>>, String> {
        process(&self.read()?, false, DOMAIN)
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

const LOGIN_PURPOSE: &[u8] = b"LumaMusic\0QQMusicLogin\0v1";
pub(crate) struct LoginStore(Store);

impl Default for LoginStore {
    fn default() -> Self {
        Self::in_dir(&crate::library::data_dir())
    }
}
impl LoginStore {
    fn in_dir(dir: &std::path::Path) -> Self {
        Self(Store {
            path: dir.join("qq-login.v1.dpapi"),
            present: None,
        })
    }
    pub(crate) fn exists(&mut self) -> bool {
        self.0.present()
    }
    pub(crate) fn forget(&mut self) -> Result<(), String> {
        self.0.forget()
    }
    pub(crate) fn remember(&mut self, grant: &qqmusic_api::Credential) -> Result<(), String> {
        if !self.0.path.is_absolute() {
            return Err(SAVE_ERROR.to_owned());
        }
        let bytes = Zeroizing::new(serde_json::to_vec(grant).map_err(|_| SAVE_ERROR)?);
        let payload = process(&bytes, true, LOGIN_PURPOSE).ok_or(SAVE_ERROR)?;
        self.0.write(&payload)
    }
    pub(crate) fn load(&mut self) -> Result<qqmusic_api::Credential, String> {
        let bytes = process(&self.0.read()?, false, LOGIN_PURPOSE).ok_or(LOAD_ERROR)?;
        serde_json::from_slice(&bytes).map_err(|_| LOAD_ERROR.to_owned())
    }

    /// One-time bridge for an existing local QQ Music sign-in.  The old
    /// helper stored a plain JSON grant; importing it here means Luma no
    /// longer needs that helper at runtime, and later launches use only the
    /// protected Luma copy.
    pub(crate) fn import_legacy_core(&mut self) -> Result<(), String> {
        if self.exists() {
            return Ok(());
        }
        let home = std::env::var_os("USERPROFILE")
            .or_else(|| std::env::var_os("HOME"))
            .map(PathBuf::from)
            .ok_or_else(|| SAVE_ERROR.to_owned())?;
        let path = home.join(".qqmusic-core").join("credential.json");
        let meta = std::fs::metadata(&path).map_err(|_| SAVE_ERROR.to_owned())?;
        if !meta.is_file() || meta.len() == 0 || meta.len() > 64 * 1024 {
            return Err(SAVE_ERROR.into());
        }
        let mut bytes = Zeroizing::new(Vec::new());
        File::open(&path)
            .and_then(|f| f.take(64 * 1024 + 1).read_to_end(&mut bytes))
            .map_err(|_| SAVE_ERROR.to_owned())?;
        let legacy: LegacyGrant =
            serde_json::from_slice(&bytes).map_err(|_| SAVE_ERROR.to_owned())?;
        let grant = qqmusic_api::Credential {
            openid: legacy.openid,
            refresh_token: legacy.refresh_token,
            access_token: legacy.access_token,
            expired_at: legacy.expired_at,
            musicid: legacy.musicid,
            musickey: legacy.musickey,
            unionid: legacy.unionid,
            str_musicid: legacy.str_musicid,
            refresh_key: legacy.refresh_key,
            musickey_create_time: legacy.musickey_create_time,
            key_expires_in: legacy.key_expires_in,
            encrypt_uin: legacy.encrypt_uin,
            login_type: legacy.login_type,
            ..Default::default()
        };
        if grant.musicid <= 0 || grant.str_musicid.is_empty() || grant.musickey.is_empty() {
            return Err(SAVE_ERROR.into());
        }
        self.remember(&grant)
    }
}

#[derive(Default, serde::Deserialize)]
#[serde(default)]
struct LegacyGrant {
    openid: String,
    refresh_token: String,
    access_token: String,
    expired_at: i64,
    musicid: i64,
    musickey: String,
    unionid: String,
    str_musicid: String,
    refresh_key: String,
    musickey_create_time: i64,
    key_expires_in: i64,
    encrypt_uin: String,
    login_type: i64,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn provider_and_skills_are_separate_even_when_the_files_are_swapped() {
        let dir = tempfile::tempdir().unwrap();
        let mut login = LoginStore::in_dir(dir.path());
        let mut skills = Store::isolated(dir.path());
        assert!(!login.exists());
        let fixture = qqmusic_api::Credential::default();
        login.remember(&fixture).unwrap();
        assert!(login.exists() && login.load().is_ok());
        assert!(login.remember(&fixture).is_err());
        skills.save("qmk-local-test-only").unwrap();
        let sealed = fs::read(&login.0.path).unwrap();
        assert!(serde_json::from_slice::<serde_json::Value>(&sealed).is_err());
        fs::copy(&skills.path, &login.0.path).unwrap();
        fs::write(&skills.path, sealed).unwrap();
        assert!(login.load().is_err() && skills.load().is_err());
        login.forget().unwrap();
        assert!(!login.exists() && skills.present());
    }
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
