//! Robust, parallel file deletion engine for Windows.
//!
//! This module addresses the "stuck at 0/12" bug by:
//! 1. Bounding Recycle Bin moves with a timeout (a hung shell call can't block forever)
//! 2. Processing items in parallel (one stuck item doesn't block others)
//! 3. Retrying transient sharing violations with exponential backoff
//! 4. Handling read-only files (strip attribute, retry)
//! 5. Supporting long paths (>260 chars) via extended-length prefix
//! 6. Pre-checking if a directory is accessible before attempting deletion
//!
//! References: docs/research-windows-file-deletion.md

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

// ---------------------------------------------------------------------------
// Configuration
// ---------------------------------------------------------------------------

/// How long to wait for the shell to move one item to the Recycle Bin.
pub const RECYCLE_TIMEOUT: Duration = Duration::from_secs(180);

/// Maximum retry attempts for transient lock errors.
const MAX_RETRIES: u32 = 5;

/// Initial retry delay (doubles each attempt: 10, 20, 40, 80, 160ms).
const INITIAL_RETRY_DELAY_MS: u64 = 10;

// ---------------------------------------------------------------------------
// Public API
// ---------------------------------------------------------------------------

/// Result of attempting to delete a single item.
pub enum DeleteOutcome {
    /// Successfully deleted.
    Success,
    /// Failed with an error message.
    Error(String),
    /// Timed out — the deletion thread is still running but we moved on.
    Timeout,
}

/// Delete a single path (file or directory).
///
/// * Recycle Bin: goes through the `trash` crate (IFileOperation COM) on its
///   own thread, because a hung shell call can't be interrupted. We stop
///   waiting after [`RECYCLE_TIMEOUT`].
/// * Permanent: runs on the calling worker until it is done. It has no
///   timeout on purpose. Removing a multi-gigabyte `node_modules` legitimately
///   takes minutes, and abandoning it half way used to report "timed out" while
///   leaving a partly deleted tree behind.
pub fn delete_path(path: &Path, to_recycle_bin: bool) -> DeleteOutcome {
    if !to_recycle_bin {
        let result = match fs::symlink_metadata(path) {
            Ok(md) if md.is_dir() => remove_dir_all_robust(path),
            // `md` describes a link itself, so its target is never entered.
            Ok(_) => remove_file_robust(path),
            // Something else removed it first, which is what we wanted.
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e),
        };
        return match result {
            Ok(()) => DeleteOutcome::Success,
            Err(e) => DeleteOutcome::Error(format!("{e}")),
        };
    }

    let path_owned = path.to_path_buf();
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        // Send result back; ignore errors (receiver may have timed out).
        let _ = tx.send(trash::delete(&path_owned).map_err(|e| format!("{e}")));
    });
    match rx.recv_timeout(RECYCLE_TIMEOUT) {
        Ok(Ok(())) => DeleteOutcome::Success,
        Ok(Err(msg)) => DeleteOutcome::Error(msg),
        Err(mpsc::RecvTimeoutError::Timeout) => DeleteOutcome::Timeout,
        Err(mpsc::RecvTimeoutError::Disconnected) => {
            DeleteOutcome::Error("deletion thread panicked".to_string())
        }
    }
}

/// Quick pre-check: can we likely access this path for deletion?
/// Returns `Ok(())` if the path looks deletable, `Err(reason)` if it's clearly
/// blocked (e.g. doesn't exist anymore, or can't even be stat'd).
///
/// This does NOT guarantee deletion will succeed, but catches the common case
/// of already-deleted items and obvious permission problems up front.
pub fn preflight_check(path: &Path) -> Result<(), String> {
    if fs::symlink_metadata(path).is_err_and(|e| e.kind() == io::ErrorKind::NotFound) {
        // Already gone — treat as success upstream.
        return Err("already deleted".to_string());
    }

    // On Windows: try opening the root for DELETE access. If this fails,
    // the directory/file is likely locked.
    #[cfg(windows)]
    can_open_for_delete(path)?;

    Ok(())
}

// ---------------------------------------------------------------------------
// Robust recursive directory removal
// ---------------------------------------------------------------------------

/// Recursively remove a directory, handling Windows-specific issues:
/// - Read-only files (strips attribute, retries)
/// - Transient sharing violations (retries with backoff)
/// - Long paths (uses extended-length prefix)
/// - Reparse points / junctions (removes without following)
pub fn remove_dir_all_robust(path: &Path) -> io::Result<()> {
    // Use extended-length path prefix for long path support on Windows.
    let work_path = to_extended_length(path);
    if fs::symlink_metadata(&work_path)?.is_symlink() {
        return remove_link(&work_path);
    }
    remove_dir_contents_robust(&work_path)?;
    remove_dir_with_retry(&work_path)
}

/// Remove a single file with retry logic for transient locks + read-only.
/// A link is removed itself; what it points at stays.
pub fn remove_file_robust(path: &Path) -> io::Result<()> {
    let work_path = to_extended_length(path);
    match fs::symlink_metadata(&work_path) {
        Ok(md) if md.is_symlink() => remove_link(&work_path),
        Ok(_) => remove_file_with_retry(&work_path),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
    }
}

// ---------------------------------------------------------------------------
// Internal helpers
// ---------------------------------------------------------------------------

/// Remove a link without following it. A directory link must go through
/// RemoveDirectory.
fn remove_link(path: &Path) -> io::Result<()> {
    if is_directory_entry(path) {
        remove_dir_with_retry(path)
    } else {
        remove_file_with_retry(path)
    }
}

/// Empty `dir`. Keeps going past entries that can't be removed (so one locked
/// file doesn't strand gigabytes next to it) and returns the first error.
fn remove_dir_contents_robust(dir: &Path) -> io::Result<()> {
    use rayon::prelude::*;

    let mut first_err: Option<io::Error> = None;
    let mut subdirs: Vec<PathBuf> = Vec::new();

    for entry in fs::read_dir(dir)? {
        let (path, ft) = match entry.and_then(|e| Ok((e.path(), e.file_type()?))) {
            Ok(found) => found,
            Err(e) => {
                first_err.get_or_insert(e);
                continue;
            }
        };
        // Links come first: std reports a junction as `is_symlink`, not
        // `is_dir`.
        let result = if ft.is_symlink() || is_reparse_point(&path) {
            remove_link(&path)
        } else if ft.is_dir() {
            subdirs.push(path);
            continue;
        } else {
            remove_file_with_retry(&path)
        };
        if let Err(e) = result {
            first_err.get_or_insert(e);
        }
    }

    let sub_err = subdirs
        .par_iter()
        .filter_map(|sub| {
            remove_dir_contents_robust(sub)
                .and_then(|()| remove_dir_with_retry(sub))
                .err()
        })
        .reduce_with(|a, _| a);

    match first_err.or(sub_err) {
        Some(e) => Err(e),
        None => Ok(()),
    }
}

fn remove_file_with_retry(path: &Path) -> io::Result<()> {
    let mut delay = Duration::from_millis(INITIAL_RETRY_DELAY_MS);

    for attempt in 0..MAX_RETRIES {
        match fs::remove_file(path) {
            Ok(()) => return Ok(()),
            Err(e) => {
                let code = e.raw_os_error().unwrap_or(0);
                match code {
                    // ERROR_FILE_NOT_FOUND (2) / ERROR_PATH_NOT_FOUND (3)
                    // Already gone — success.
                    2 | 3 => return Ok(()),

                    // ERROR_ACCESS_DENIED (5) — might be read-only.
                    5 => {
                        if attempt == 0 {
                            // Try stripping read-only attribute.
                            if let Ok(meta) = fs::metadata(path) {
                                let mut perms = meta.permissions();
                                if perms.readonly() {
                                    // clippy::permissions_set_readonly_false
                                    // warns because on Unix this grants
                                    // world-writable permissions. Safai is
                                    // Windows-first and this path is reached
                                    // only after ERROR_ACCESS_DENIED, where
                                    // clearing the read-only attribute is
                                    // exactly the intended fix.
                                    #[allow(clippy::permissions_set_readonly_false)]
                                    perms.set_readonly(false);
                                    let _ = fs::set_permissions(path, perms);
                                    continue; // Retry immediately.
                                }
                            }
                        }
                        if attempt >= MAX_RETRIES - 1 {
                            return Err(e);
                        }
                        thread::sleep(delay);
                        delay = delay.saturating_mul(2).min(Duration::from_millis(500));
                    }

                    // ERROR_SHARING_VIOLATION (32) / ERROR_LOCK_VIOLATION (33)
                    // Transient — another process has a handle. Retry with backoff.
                    32 | 33 => {
                        if attempt >= MAX_RETRIES - 1 {
                            return Err(e);
                        }
                        thread::sleep(delay);
                        delay = delay.saturating_mul(2).min(Duration::from_millis(500));
                    }

                    // Anything else is a hard failure.
                    _ => return Err(e),
                }
            }
        }
    }

    // Final attempt.
    fs::remove_file(path)
}

fn remove_dir_with_retry(path: &Path) -> io::Result<()> {
    let mut delay = Duration::from_millis(INITIAL_RETRY_DELAY_MS);

    for attempt in 0..MAX_RETRIES {
        match fs::remove_dir(path) {
            Ok(()) => return Ok(()),
            Err(e) => {
                let code = e.raw_os_error().unwrap_or(0);
                match code {
                    // Already gone.
                    2 | 3 => return Ok(()),

                    // ERROR_DIR_NOT_EMPTY (145): race with "delete pending" state.
                    // ERROR_SHARING_VIOLATION (32): handle still open.
                    // ERROR_ACCESS_DENIED (5): could be read-only dir on some FS.
                    5 | 32 | 145 => {
                        if attempt >= MAX_RETRIES - 1 {
                            return Err(e);
                        }
                        thread::sleep(delay);
                        delay = delay.saturating_mul(2).min(Duration::from_millis(500));
                    }

                    _ => return Err(e),
                }
            }
        }
    }

    fs::remove_dir(path)
}

/// Convert path to `\\?\` extended-length form for >260 char support on Windows.
/// On non-Windows, returns the path unchanged.
fn to_extended_length(path: &Path) -> PathBuf {
    #[cfg(windows)]
    {
        let s = path.to_string_lossy();
        if s.starts_with(r"\\?\") {
            path.to_path_buf()
        } else {
            // canonicalize on Windows already produces the \\?\ prefix. Only
            // the parent goes through it: resolving `path` too would turn a
            // link into the folder it points at.
            let absolute = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
            match (
                absolute.parent().map(fs::canonicalize),
                absolute.file_name(),
            ) {
                (Some(Ok(parent)), Some(name)) => parent.join(name),
                // Fallback: try to use the path as-is.
                _ => absolute,
            }
        }
    }
    #[cfg(not(windows))]
    {
        path.to_path_buf()
    }
}

/// Does the entry itself (not its target) carry the directory attribute?
fn is_directory_entry(path: &Path) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        // FILE_ATTRIBUTE_DIRECTORY = 0x10
        fs::symlink_metadata(path).is_ok_and(|m| m.file_attributes() & 0x10 != 0)
    }
    #[cfg(not(windows))]
    {
        // POSIX removes symlinks to directories with unlink.
        let _ = path;
        false
    }
}

/// Check if a path is a reparse point (junction, symlink, mount point) on Windows.
fn is_reparse_point(path: &Path) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if let Ok(meta) = fs::symlink_metadata(path) {
            // FILE_ATTRIBUTE_REPARSE_POINT = 0x400
            meta.file_attributes() & 0x400 != 0
        } else {
            false
        }
    }
    #[cfg(not(windows))]
    {
        let _ = path;
        false
    }
}

/// Windows-specific: attempt to open the path for DELETE access.
/// If it fails, the file/directory is likely locked by another process.
#[cfg(windows)]
fn can_open_for_delete(path: &Path) -> Result<(), String> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, FILE_FLAG_BACKUP_SEMANTICS, FILE_SHARE_DELETE, FILE_SHARE_READ,
        FILE_SHARE_WRITE, OPEN_EXISTING,
    };

    // DELETE = 0x00010000
    const DELETE: u32 = 0x00010000;

    let wide: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();

    let handle = unsafe {
        CreateFileW(
            wide.as_ptr(),
            DELETE,
            FILE_SHARE_DELETE | FILE_SHARE_READ | FILE_SHARE_WRITE,
            std::ptr::null(),
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS, // Required for directories
            std::ptr::null_mut(),
        )
    };

    if handle == INVALID_HANDLE_VALUE {
        let err = io::Error::last_os_error();
        let code = err.raw_os_error().unwrap_or(0);
        let msg = match code {
            5 => "access denied — may require elevated permissions".to_string(),
            32 => "file is being used by another program".to_string(),
            33 => "file is locked by another program".to_string(),
            _ => format!("cannot access for deletion: {err}"),
        };
        return Err(msg);
    }

    unsafe {
        CloseHandle(handle);
    }
    Ok(())
}

/// Map a Windows error code to a user-friendly message.
#[allow(dead_code)]
pub fn friendly_error_message(code: i32, path: &str) -> String {
    match code {
        2 => format!("'{}' not found (already deleted)", short_name(path)),
        3 => format!("path not found: '{}'", short_name(path)),
        5 => format!(
            "access denied: '{}' may be read-only or in use",
            short_name(path)
        ),
        32 => format!("'{}' is being used by another program", short_name(path)),
        33 => format!("'{}' is locked by another program", short_name(path)),
        145 => format!(
            "'{}' is not empty (files appeared during deletion)",
            short_name(path)
        ),
        206 => format!("path too long: '{}'", short_name(path)),
        _ => format!("failed to delete '{}': error {}", short_name(path), code),
    }
}

/// Extract just the last path component for display.
#[allow(dead_code)]
fn short_name(path: &str) -> &str {
    path.rsplit(['/', '\\']).next().unwrap_or(path)
}

/// Make every delete inside `dir` fail (or work again), while renaming the
/// folders above it still works.
#[cfg(all(test, windows))]
pub(crate) fn deny_delete(dir: &Path, deny: bool) {
    for p in fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .chain([dir.to_path_buf()])
    {
        let mut cmd = std::process::Command::new("icacls");
        cmd.arg(&p);
        if deny {
            cmd.args(["/deny", "*S-1-1-0:(DE,DC)"]);
        } else {
            cmd.args(["/remove:d", "*S-1-1-0"]);
        }
        assert!(cmd.output().unwrap().status.success());
    }
}

#[cfg(all(test, windows))]
mod junction_tests {
    use super::*;

    /// pnpm fills `node_modules` with junctions. Deleting such a tree must
    /// remove the links, succeed, and never touch what they point at.
    #[test]
    fn a_path_that_vanished_counts_as_deleted() {
        let tmp = tempfile::tempdir().unwrap();
        let gone = tmp.path().join("gone");
        assert!(matches!(delete_path(&gone, false), DeleteOutcome::Success));
        assert!(remove_file_robust(&gone).is_ok());
    }

    #[test]
    fn deletes_tree_containing_junctions_without_following_them() {
        let tmp = tempfile::tempdir().unwrap();
        let store = tmp.path().join("store");
        fs::create_dir_all(&store).unwrap();
        fs::write(store.join("keep.txt"), b"keep").unwrap();
        let nm = tmp.path().join("node_modules");
        fs::create_dir_all(nm.join("a")).unwrap();
        let link = nm.join("a").join("dep");
        let ok = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(&link)
            .arg(&store)
            .output()
            .unwrap();
        assert!(ok.status.success());

        remove_dir_all_robust(&nm).unwrap();

        assert!(!nm.exists());
        assert!(store.join("keep.txt").exists());

        // The same when the thing being deleted is itself a link.
        for delete in [
            |p: &Path| matches!(delete_path(p, false), DeleteOutcome::Success),
            |p: &Path| remove_dir_all_robust(p).is_ok(),
        ] {
            let root_link = tmp.path().join("root-link");
            let ok = std::process::Command::new("cmd")
                .args(["/C", "mklink", "/J"])
                .arg(&root_link)
                .arg(&store)
                .output()
                .unwrap();
            assert!(ok.status.success());
            assert!(delete(&root_link));
            assert!(fs::symlink_metadata(&root_link).is_err());
            assert!(store.join("keep.txt").exists());
        }
    }
}
