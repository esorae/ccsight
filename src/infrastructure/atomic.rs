//! Single durable atomic-write primitive for all `~/.ccsight/` JSON state.
//!
//! tmp + rename is the standard atomic pattern, but two details bite when
//! hand-rolled: the data isn't durable until `sync_all` (lint #29), and
//! 0o600 must be applied AFTER the handle closes because some filesystems
//! (macOS APFS observed) reset perms on close. Centralizing both here keeps
//! every writer consistent instead of each re-deriving it.

use std::fs::{self, File};
use std::io::{self, Write};
use std::path::Path;

/// Durably write `bytes` to `path` via a sibling `.tmp` + rename, 0o600 on
/// Unix. Recovers once from a stale wrong-owned tmp by removing it and
/// retrying the create; the target itself is only ever replaced by rename.
pub fn atomic_write(path: &Path, bytes: &[u8]) -> io::Result<()> {
    atomic_write_with(path, |w| w.write_all(bytes))
}

/// Streaming variant: `write` receives a `BufWriter` over the tmp file so
/// serializers can stream straight to disk instead of building the whole
/// payload in memory first — the cache file is tens of MB, and a `to_vec`
/// there spikes RSS on every save.
pub fn atomic_write_with(
    path: &Path,
    write: impl FnOnce(&mut io::BufWriter<File>) -> io::Result<()>,
) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    // A tmp name per write: two writers, processes or threads, sharing one
    // would rename a half-written file into place. With distinct tmps each
    // rename publishes a complete file (last writer wins). Crash-stranded
    // tmps: swept by ensure_private_state_root.
    static WRITES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let nth = WRITES.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let tmp = path.with_extension(format!("json.tmp.{}.{nth}", std::process::id()));
    let f = match File::create(&tmp) {
        Ok(f) => f,
        Err(e) if e.kind() == io::ErrorKind::PermissionDenied => {
            // Stale wrong-owned tmp: remove it and retry. NEVER touch the
            // target here — rename(2) needs only directory write permission
            // to replace it, and deleting it before the new data exists
            // would lose the user's file if the retry also fails.
            let _ = fs::remove_file(&tmp);
            File::create(&tmp)?
        }
        Err(e) => return Err(e),
    };
    // Any failure past this point must remove the tmp — the per-write name
    // means no later writer truncates it, so a leak (e.g. a tens-of-MB cache
    // tmp stranded by ENOSPC mid-write) would persist until the next sweep.
    let result = (|| {
        let mut w = io::BufWriter::new(f);
        write(&mut w)?;
        let f = w.into_inner().map_err(io::IntoInnerError::into_error)?;
        f.sync_all()?;
        drop(f);
        // chmod after close: APFS silently resets perms when the handle drops.
        set_owner_only(&tmp)?;
        fs::rename(&tmp, path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result
}

/// How long a writer waits for another ccsight before giving up: long enough
/// for any read-modify-write here, short enough for the UI thread.
const LOCK_WAIT: std::time::Duration = std::time::Duration::from_secs(1);

/// Runs `f` while holding `path`'s lock, so a read-modify-write of a file
/// several ccsights share never loses another's change. The lock sits on a
/// sibling: a rename would replace the inode a lock on `path` itself holds.
pub fn with_file_lock<T, E: From<io::Error>>(
    path: &Path,
    f: impl FnOnce() -> Result<T, E>,
) -> Result<T, E> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let lock = File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(path.with_extension("lock"))?;
    let start = std::time::Instant::now();
    loop {
        match lock.try_lock() {
            Ok(()) => break,
            Err(fs::TryLockError::WouldBlock) if start.elapsed() < LOCK_WAIT => {
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            Err(fs::TryLockError::WouldBlock) => {
                return Err(io::Error::from(io::ErrorKind::WouldBlock).into());
            }
            Err(fs::TryLockError::Error(e)) => return Err(e.into()),
        }
    }
    f()
}

/// Moves a state file that does not parse out of the way, so a fresh one never
/// overwrites what may still be recovered by hand.
pub fn set_aside_corrupt(path: &Path) -> io::Result<()> {
    let stamp = chrono::Utc::now().format("%Y%m%dT%H%M%S");
    fs::rename(path, path.with_extension(format!("json.corrupt-{stamp}")))
}

#[cfg(unix)]
fn set_owner_only(path: &Path) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(0o600))
}

#[cfg(not(unix))]
fn set_owner_only(_path: &Path) -> io::Result<()> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_bytes_and_is_owner_only_on_unix() {
        let dir = std::env::temp_dir().join(format!("ccsight-atomic-{}", std::process::id()));
        let path = dir.join("x.json");
        atomic_write(&path, b"{\"a\":1}").unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"{\"a\":1}");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }
        assert_eq!(tmps_in(&dir), 0, "no leftover tmp after a successful write");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn failed_write_removes_tmp_and_keeps_target() {
        // The tmp has no later writer to truncate it, so a
        // serialization failure mid-write must clean it up itself — and the
        // existing target must survive untouched.
        let dir = std::env::temp_dir().join(format!("ccsight-atomic3-{}", std::process::id()));
        let path = dir.join("z.json");
        atomic_write(&path, b"keep").unwrap();
        let err = atomic_write_with(&path, |_| Err(io::Error::other("serializer blew up")));
        assert!(err.is_err());
        assert_eq!(tmps_in(&dir), 0, "tmp must be cleaned up on write failure");
        assert_eq!(fs::read(&path).unwrap(), b"keep", "target must survive");
        let _ = fs::remove_dir_all(&dir);
    }

    fn tmps_in(dir: &Path) -> usize {
        fs::read_dir(dir)
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().contains(".json.tmp."))
            .count()
    }

    // Two threads of one process write the same target: each publish must be
    // one writer's complete file.
    #[test]
    fn concurrent_writers_never_publish_a_torn_file() {
        let dir = std::env::temp_dir().join(format!("ccsight-atomic4-{}", std::process::id()));
        let path = dir.join("w.json");
        std::thread::scope(|s| {
            for byte in *b"abcd" {
                let path = &path;
                s.spawn(move || {
                    for _ in 0..20 {
                        atomic_write(path, &[byte; 100_000]).unwrap();
                        let seen = fs::read(path).unwrap();
                        assert_eq!(seen.len(), 100_000);
                        assert!(seen.iter().all(|b| *b == seen[0]), "torn write");
                    }
                });
            }
        });
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_locked_read_modify_write_loses_no_change() {
        let dir = std::env::temp_dir().join(format!("ccsight-lock-{}", std::process::id()));
        let path = dir.join("n.json");
        std::thread::scope(|s| {
            for _ in 0..4 {
                s.spawn(|| {
                    for _ in 0..10 {
                        with_file_lock(&path, || {
                            let n = fs::read_to_string(&path).map_or(0, |t| t.parse().unwrap());
                            let next: u32 = n + 1;
                            atomic_write(&path, next.to_string().as_bytes())
                        })
                        .unwrap();
                    }
                });
            }
        });
        assert_eq!(fs::read_to_string(&path).unwrap(), "40");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn overwrites_existing_file() {
        let dir = std::env::temp_dir().join(format!("ccsight-atomic2-{}", std::process::id()));
        let path = dir.join("y.json");
        atomic_write(&path, b"old").unwrap();
        atomic_write(&path, b"new").unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"new");
        let _ = fs::remove_dir_all(&dir);
    }
}
