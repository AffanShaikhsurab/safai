//! Exact whole-drive accounting.
//!
//! Summing file lengths overstates developer machines badly: pnpm hard-links
//! one file into dozens of `node_modules`, Windows hard-links WinSxS into
//! System32, and cloud placeholders have a length but occupy nothing. This walk
//! counts *allocated* bytes and counts every file once, so the total matches
//! what the drive reports as used.
//!
//! On Windows a single `FileIdBothDirectoryInfo` query per folder returns the
//! allocation size and file id of every entry, so there is no per-file syscall.

use std::collections::HashSet;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Mutex;

/// One directory entry, as needed for accounting.
#[derive(Debug)]
pub struct UsageEntry {
    /// Exactly as the filesystem spells it, so that joining it finds the entry
    /// again even when it isn't valid Unicode.
    pub name: OsString,
    /// A real folder; links and junctions are not.
    pub is_dir: bool,
    /// Bytes occupied on disk.
    pub allocated: u64,
    /// Identifies the file on its volume; 0 = unknown, never de-duplicated.
    pub file_id: u64,
}

const SHARDS: usize = 64;

/// Files already counted, sharded so workers rarely contend.
pub(crate) struct Seen(Vec<Mutex<HashSet<(usize, u64)>>>);

impl Seen {
    pub(crate) fn new() -> Self {
        Seen((0..SHARDS).map(|_| Mutex::default()).collect())
    }

    /// Is this the first sighting of file `id` within `scope`?
    pub(crate) fn first_time(&self, scope: usize, id: u64) -> bool {
        id == 0
            || self.0[(id as usize) % SHARDS]
                .lock()
                .unwrap()
                .insert((scope, id))
    }
}

/// Walk one volume from `root`, never following links.
///
/// * `visit(state, dir, entries)` sees each folder's listing and returns the
///   state its children start from.
/// * `enter(state, child_path, child_name)` derives the state for a subfolder.
/// * `add(state, dir, bytes)` receives the bytes of the files directly in `dir`.
///
/// Returns how many folders could not be read.
pub fn walk_usage<T: Clone + Send + Sync>(
    root: &Path,
    initial: T,
    cancel: &AtomicBool,
    visit: &(dyn Fn(T, &Path, &[UsageEntry]) -> T + Sync),
    enter: &(dyn Fn(&T, &Path, &str) -> T + Sync),
    add: &(dyn Fn(&T, &Path, u64) + Sync),
) -> u64 {
    struct Ctx<'a, T> {
        cancel: &'a AtomicBool,
        visit: &'a (dyn Fn(T, &Path, &[UsageEntry]) -> T + Sync),
        enter: &'a (dyn Fn(&T, &Path, &str) -> T + Sync),
        add: &'a (dyn Fn(&T, &Path, u64) + Sync),
        seen: Seen,
        unreadable: AtomicU64,
    }

    fn go<'s, T: Clone + Send + Sync>(
        s: &rayon::Scope<'s>,
        ctx: &'s Ctx<'s, T>,
        dir: PathBuf,
        state: T,
    ) {
        if ctx.cancel.load(Ordering::Relaxed) {
            return;
        }
        let Some(entries) = read_usage(&dir) else {
            ctx.unreadable.fetch_add(1, Ordering::Relaxed);
            return;
        };
        let state = (ctx.visit)(state, &dir, &entries);
        let mut bytes = 0u64;
        for e in entries {
            if e.is_dir {
                let child = dir.join(&e.name);
                let child_state = (ctx.enter)(&state, &child, &e.name.to_string_lossy());
                s.spawn(move |s| go(s, ctx, child, child_state));
            } else if e.allocated > 0 && ctx.seen.first_time(0, e.file_id) {
                bytes += e.allocated;
            }
        }
        if bytes > 0 {
            (ctx.add)(&state, &dir, bytes);
        }
    }

    let ctx = Ctx {
        cancel,
        visit,
        enter,
        add,
        seen: Seen::new(),
        unreadable: AtomicU64::new(0),
    };
    rayon::scope(|s| {
        let ctx = &ctx;
        let root = root.to_path_buf();
        s.spawn(move |s| go(s, ctx, root, initial));
    });
    ctx.unreadable.load(Ordering::Relaxed)
}

/// List a folder with allocation sizes. `None` when it can't be read.
#[cfg(windows)]
pub fn read_usage(dir: &Path) -> Option<Vec<UsageEntry>> {
    use std::ffi::c_void;
    use std::os::windows::ffi::{OsStrExt, OsStringExt};

    const FILE_LIST_DIRECTORY: u32 = 1;
    const SHARE_ALL: u32 = 7;
    const OPEN_EXISTING: u32 = 3;
    const BACKUP_SEMANTICS: u32 = 0x0200_0000;
    const FILE_ID_BOTH_DIRECTORY_INFO: u32 = 10;
    const ERROR_NO_MORE_FILES: i32 = 18;
    const ATTR_DIRECTORY: u32 = 0x10;
    const ATTR_REPARSE: u32 = 0x400;
    // Offsets inside FILE_ID_BOTH_DIR_INFO.
    const ALLOCATION: usize = 48;
    const ATTRIBUTES: usize = 56;
    const NAME_LENGTH: usize = 60;
    const FILE_ID: usize = 96;
    const NAME: usize = 104;

    extern "system" {
        fn CreateFileW(
            name: *const u16,
            access: u32,
            share: u32,
            security: *const c_void,
            disposition: u32,
            flags: u32,
            template: isize,
        ) -> isize;
        fn GetFileInformationByHandleEx(
            file: isize,
            class: u32,
            info: *mut c_void,
            size: u32,
        ) -> i32;
        fn CloseHandle(h: isize) -> i32;
    }

    struct Handle(isize);
    impl Drop for Handle {
        fn drop(&mut self) {
            // SAFETY: constructed only from a valid handle, closed once.
            unsafe { CloseHandle(self.0) };
        }
    }

    // `\\?\` lifts the 260-character limit that deep node_modules exceed.
    let text = dir.as_os_str().to_string_lossy();
    let wide: Vec<u16> = if text.starts_with(r"\\") {
        dir.as_os_str().encode_wide().chain(Some(0)).collect()
    } else {
        format!(r"\\?\{}", text.replace('/', r"\"))
            .encode_utf16()
            .chain(Some(0))
            .collect()
    };
    // SAFETY: `wide` is NUL-terminated; the other arguments are plain values.
    let raw = unsafe {
        CreateFileW(
            wide.as_ptr(),
            FILE_LIST_DIRECTORY,
            SHARE_ALL,
            std::ptr::null(),
            OPEN_EXISTING,
            BACKUP_SEMANTICS,
            0,
        )
    };
    if raw == -1 {
        return None;
    }
    let handle = Handle(raw);

    // u64 elements keep the buffer 8-byte aligned, as the API requires.
    let mut buf = vec![0u64; 8 * 1024];
    let byte_len = buf.len() * 8;
    let mut out = Vec::new();
    loop {
        // SAFETY: `buf` is writable and `byte_len` bytes long.
        let ok = unsafe {
            GetFileInformationByHandleEx(
                handle.0,
                FILE_ID_BOTH_DIRECTORY_INFO,
                buf.as_mut_ptr().cast(),
                byte_len as u32,
            )
        };
        if ok == 0 {
            let done = std::io::Error::last_os_error().raw_os_error() == Some(ERROR_NO_MORE_FILES);
            // A listing that breaks off must not pass for a complete one.
            return done.then_some(out);
        }
        // SAFETY: same allocation, viewed as initialised bytes.
        let bytes = unsafe { std::slice::from_raw_parts(buf.as_ptr().cast::<u8>(), byte_len) };
        let u32_at = |o: usize| u32::from_le_bytes(bytes[o..o + 4].try_into().unwrap());
        let u64_at = |o: usize| u64::from_le_bytes(bytes[o..o + 8].try_into().unwrap());
        let mut at = 0usize;
        loop {
            let name_len = u32_at(at + NAME_LENGTH) as usize;
            let units: Vec<u16> = bytes[at + NAME..at + NAME + name_len]
                .as_chunks::<2>()
                .0
                .iter()
                .map(|c| u16::from_le_bytes(*c))
                .collect();
            let name = OsString::from_wide(&units);
            if name != "." && name != ".." {
                let attrs = u32_at(at + ATTRIBUTES);
                let dir = attrs & ATTR_DIRECTORY != 0;
                out.push(UsageEntry {
                    name,
                    is_dir: dir && attrs & ATTR_REPARSE == 0,
                    allocated: if dir { 0 } else { u64_at(at + ALLOCATION) },
                    file_id: u64_at(at + FILE_ID),
                });
            }
            match u32_at(at) {
                0 => break,
                next => at += next as usize,
            }
        }
    }
}

#[cfg(not(windows))]
pub fn read_usage(dir: &Path) -> Option<Vec<UsageEntry>> {
    use std::os::unix::fs::MetadataExt;
    let entries = std::fs::read_dir(dir)
        .ok()?
        // A listing that breaks off is no listing, but a file that vanished
        // meanwhile must not hide the others.
        .collect::<Result<Vec<_>, _>>()
        .ok()?;
    let entries = entries
        .into_iter()
        .filter_map(|entry| {
            let md = entry.metadata().ok()?; // does not follow links
            Some(UsageEntry {
                name: entry.file_name(),
                is_dir: md.is_dir(),
                allocated: if md.is_dir() { 0 } else { md.blocks() * 512 },
                // Only a file with several names can be counted twice.
                file_id: if md.nlink() > 1 {
                    md.ino() ^ md.dev().rotate_left(40)
                } else {
                    0
                },
            })
        })
        .collect();
    Some(entries)
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    fn total(root: &Path) -> u64 {
        let sum = AtomicU64::new(0);
        walk_usage(
            root,
            (),
            &AtomicBool::new(false),
            &|s, _, _| s,
            &|_, _, _| (),
            &|_, _, b| {
                sum.fetch_add(b, Ordering::Relaxed);
            },
        );
        sum.into_inner()
    }

    #[test]
    fn hard_links_count_once_and_many_entries_are_all_listed() {
        let tmp = tempfile::tempdir().unwrap();
        let a = tmp.path().join("a.bin");
        std::fs::write(&a, vec![1u8; 1 << 20]).unwrap();
        let alone = total(tmp.path());
        assert!(alone >= 1 << 20);
        std::fs::create_dir(tmp.path().join("sub")).unwrap();
        std::fs::hard_link(&a, tmp.path().join("sub").join("b.bin")).unwrap();
        assert_eq!(total(tmp.path()), alone);

        // More entries than one 64 KiB buffer holds.
        let many = tmp.path().join("many");
        std::fs::create_dir(&many).unwrap();
        for i in 0..1500 {
            std::fs::write(many.join(format!("file-with-a-longish-name-{i}")), b"").unwrap();
        }
        assert_eq!(read_usage(&many).unwrap().len(), 1500);
        assert!(read_usage(&tmp.path().join("missing")).is_none());
    }
}
