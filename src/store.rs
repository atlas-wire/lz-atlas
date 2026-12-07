#![forbid(unsafe_code)]
use crate::{
    Result,
    json::{self, J},
    native::random,
    wire::hex,
};
use std::{
    fs::{self, DirBuilder, File, OpenOptions, Permissions},
    io::{ErrorKind, Write},
    os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
};
pub fn dir(path: &Path) -> Result<()> {
    DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(path)
        .map_err(|e| e.to_string())?;
    let mode = fs::metadata(path)
        .map_err(|e| e.to_string())?
        .permissions()
        .mode();
    if mode & 0o077 != 0 {
        fs::set_permissions(path, Permissions::from_mode(0o700)).map_err(|e| e.to_string())?;
    }
    Ok(())
}
pub fn root() -> Result<PathBuf> {
    if let Some(p) = std::env::var_os("ATLAS_HOME") {
        return Ok(p.into());
    }
    Ok(PathBuf::from(std::env::var_os("HOME").ok_or("HOME is missing")?).join(".config/lz-atlas"))
}
pub fn lock(path: &Path) -> Result<File> {
    lock_file(&path.join(".lock"))
}
pub(crate) fn lock_file(path: &Path) -> Result<File> {
    dir(path.parent().ok_or("missing lock directory")?)?;
    let f = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .open(path)
        .map_err(|e| e.to_string())?;
    f.lock().map_err(|e| e.to_string())?;
    Ok(f)
}
pub fn read(path: &Path) -> Result<Option<Vec<u8>>> {
    match fs::read(path) {
        Ok(v) => Ok(Some(v)),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.to_string()),
    }
}
pub fn read_secret(path: &Path) -> Result<Option<Vec<u8>>> {
    let meta = match fs::metadata(path) {
        Ok(m) => m,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.to_string()),
    };
    if !meta.is_file() || meta.permissions().mode() & 0o077 != 0 {
        return Err("secret file must be private (0600)".into());
    }
    read(path)
}
pub fn load(path: &Path) -> Result<Option<J>> {
    read(path)?
        .map(|v| json::parse(std::str::from_utf8(&v).map_err(|_| "invalid UTF-8 in saved state")?))
        .transpose()
}
pub fn save(path: &Path, data: &[u8]) -> Result<()> {
    let parent = path.parent().ok_or("missing parent directory")?;
    dir(parent)?;
    let tmp = parent.join(hex(&random::<16>()?));
    let mut f = OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(&tmp)
        .map_err(|e| e.to_string())?;
    let r = (|| -> std::io::Result<()> {
        f.write_all(data)?;
        f.sync_all()?;
        fs::rename(&tmp, path)?;
        File::open(parent)?.sync_all()
    })();
    if r.is_err() {
        let _ = fs::remove_file(tmp);
    }
    r.map_err(|e| e.to_string())
}
pub fn write_json(p: &Path, j: &J) -> Result<()> {
    save(p, json::dump(j).as_bytes())
}
