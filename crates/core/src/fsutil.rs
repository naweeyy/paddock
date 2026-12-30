use std::fs;
use std::io::{self, Write};
use std::path::Path;
use std::time::Duration;

/// Write a file atomically: write to a sibling temporary file, then rename over.
pub fn write_atomic(path: &Path, data: &[u8]) -> io::Result<()> {
    let dir = path.parent().unwrap_or(Path::new("."));
    fs::create_dir_all(dir)?;
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    tmp.write_all(data)?;
    tmp.as_file().sync_all()?;
    tmp.persist(path).map_err(|e| e.error)?;
    Ok(())
}

/// Write a secret file readable only by the current user (on Unix).
pub fn write_private(path: &Path, data: &[u8]) -> io::Result<()> {
    write_atomic(path, data)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
    }
    Ok(())
}

/// Is this error likely caused by another process holding the file open?
/// (Windows: sharing violation, lock violation, access denied while in use.)
pub fn is_lock_error(e: &io::Error) -> bool {
    if cfg!(windows) {
        // ERROR_ACCESS_DENIED, ERROR_SHARING_VIOLATION, ERROR_LOCK_VIOLATION
        matches!(e.raw_os_error(), Some(5) | Some(32) | Some(33))
    } else {
        false
    }
}

/// Retry an operation that may fail while FXServer holds a file, with backoff.
/// Gives up after roughly `total` and returns the last error.
pub fn retry_locked<T>(total: Duration, mut op: impl FnMut() -> io::Result<T>) -> io::Result<T> {
    let start = std::time::Instant::now();
    let mut delay = Duration::from_millis(50);
    loop {
        match op() {
            Ok(v) => return Ok(v),
            Err(e) if is_lock_error(&e) && start.elapsed() < total => {
                std::thread::sleep(delay);
                delay = (delay * 2).min(Duration::from_millis(800));
            }
            Err(e) => return Err(e),
        }
    }
}

/// Remove a directory tree if it exists, retrying on locks.
pub fn remove_dir_all_if_exists(path: &Path) -> io::Result<()> {
    if !path.exists() {
        return Ok(());
    }
    retry_locked(Duration::from_secs(5), || match fs::remove_dir_all(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        other => other,
    })
}
