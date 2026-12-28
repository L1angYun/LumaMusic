//! Save a new JSON export without replacing the library or a previous export.
use crate::library::path_key;
use std::{
    io::{self, Write},
    path::Path,
};

// The index may not exist yet. Resolve just the containing directories so a
// second spelling of the data directory cannot claim its reserved filename.
fn library_index(out: &Path, dir: &Path, data: &Path) -> bool {
    if !out
        .file_name()
        .is_some_and(|name| path_key(Path::new(name)) == "library.json")
    {
        return false;
    }
    path_key(dir) == path_key(data)
        || matches!(
            (dir.canonicalize(), data.canonicalize()),
            (Ok(target), Ok(library)) if path_key(&target) == path_key(&library)
        )
}

/// Flush the complete file in its destination directory before publishing.
/// The final operation also refuses a file created concurrently by another writer.
pub fn save_new(out: &Path, data: &Path, bytes: &[u8], kind: &str) -> Result<(), String> {
    if !out
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("json"))
    {
        return Err(format!("请为{kind}选择以 .json 结尾的新文件名"));
    }
    let dir = out
        .parent()
        .ok_or_else(|| format!("请选择{kind}保存目录"))?;
    let dir = if dir.as_os_str().is_empty() {
        Path::new(".")
    } else {
        dir
    };
    if library_index(out, dir, data) {
        return Err(format!("此文件名由曲库索引使用，请更换{kind}文件名"));
    }
    let write = || -> io::Result<()> {
        let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
        tmp.write_all(bytes)?;
        tmp.as_file().sync_all()?;
        tmp.persist_noclobber(out).map_err(|e| e.error)?;
        Ok(())
    };
    write().map_err(|e| {
        if e.kind() == io::ErrorKind::AlreadyExists {
            format!("文件已存在，未覆盖。请更换{kind}文件名")
        } else {
            format!("{kind}导出失败，{e}")
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn scratch() -> tempfile::TempDir {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("checks/tmp");
        fs::create_dir_all(&root).unwrap();
        tempfile::tempdir_in(root).unwrap()
    }

    #[test]
    fn playlist_export_writes_once_and_cleans_up_after_conflicts() {
        let dir = scratch();
        let data = dir.path();
        let out = data.join("歌单.JSON");
        let bytes = r#"{"name":"合成歌单","songs":[]}"#.as_bytes();
        save_new(&out, data, bytes, "歌单").unwrap();
        assert_eq!(fs::read(&out).unwrap(), bytes);
        let conflict = save_new(&out, data, b"[]", "歌单").unwrap_err();
        assert!(conflict.contains("未覆盖") && conflict.contains("歌单"));
        assert_eq!(fs::read(&out).unwrap(), bytes);
        let error = save_new(&data.join("bad.mp3"), data, bytes, "歌单").unwrap_err();
        assert!(error.contains("歌单") && error.contains(".json"));
        let error = save_new(&data.join("missing/list.json"), data, bytes, "歌单").unwrap_err();
        assert!(error.contains("歌单导出失败"));
        assert_eq!(fs::read_dir(data).unwrap().count(), 1);
    }

    #[test]
    fn playlist_cannot_claim_or_replace_the_library_index() {
        let dir = scratch();
        let data = dir.path().join("data");
        fs::create_dir(&data).unwrap();
        let index = data.join("library.json");
        for out in [&index, &data.join("../data/library.json")] {
            let error = save_new(out, &data, b"[]", "歌单").unwrap_err();
            assert!(error.contains("曲库索引") && error.contains("歌单"));
        }
        #[cfg(windows)]
        assert!(save_new(&data.join("LIBRARY.JSON"), &data, b"[]", "歌单").is_err());
        assert!(!index.exists());
        fs::write(&index, b"original").unwrap();
        assert!(save_new(&index, &data, b"[]", "歌单").is_err());
        assert_eq!(fs::read(&index).unwrap(), b"original");
        assert_eq!(fs::read_dir(data).unwrap().count(), 1);
    }
}
