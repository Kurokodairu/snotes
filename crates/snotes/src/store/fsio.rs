//! Atomic file writes, so Syncthing never uploads a half-written file.

use super::StoreError;
use serde::Serialize;
use std::fs::{self, File};
use std::io::Write;
use std::path::Path;

/// Write `value` as pretty JSON: temp file in the same folder, fsync, rename.
/// The temp name starts with a dot and ends in `.snotes-tmp` so a
/// `.stignore` rule can skip it.
pub fn write_json_atomic<T: Serialize>(path: &Path, value: &T) -> Result<(), StoreError> {
    let dir = path.parent().unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(dir)?;
    let name = path
        .file_name()
        .ok_or_else(|| StoreError::Invalid("path has no file name".into()))?
        .to_string_lossy();
    let tmp = dir.join(format!(".{name}.snotes-tmp"));
    let mut file = File::create(&tmp)?;
    serde_json::to_writer_pretty(&mut file, value)?;
    file.write_all(b"\n")?;
    file.sync_all()?;
    drop(file);
    fs::rename(&tmp, path)?;
    Ok(())
}

/// Write raw bytes (an asset) the same way: temp file, fsync, rename.
pub fn write_bytes_atomic(path: &Path, bytes: &[u8]) -> Result<(), StoreError> {
    let dir = path.parent().unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(dir)?;
    let name = path
        .file_name()
        .ok_or_else(|| StoreError::Invalid("path has no file name".into()))?
        .to_string_lossy();
    let tmp = dir.join(format!(".{name}.snotes-tmp"));
    let mut file = File::create(&tmp)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    drop(file);
    fs::rename(&tmp, path)?;
    Ok(())
}
