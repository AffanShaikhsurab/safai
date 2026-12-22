//! Shared scan/delete execution cores.
//!
//! Callers: Tauri commands, background scheduler, and `safai-cli`. All share
//! the same guardrails and deletion path. Progress is delivered through a
//! `&(dyn Fn(Event) + Send + Sync)` sink so callers can plug in either a
//! Tauri Channel, a CLI no-op, or an in-process aggregator.

use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use std::collections::HashMap;

use safai_rules::worktrees;
use safai_rules::{run_scan, CleanupItem, SafetyTier, ScanConfig, ScanEvent, ScanReport};

use crate::delete::{DeleteEvent, DeletePlan, DeletePlanItem, DeleteReport, SkippedDetail};
use crate::delete_engine::{self, DeleteOutcome};

/// Maximum number of items deleted concurrently. Capped low on purpose: past
/// ~4 in-flight deletions the disk is the bottleneck and extra threads only
/// add seek pressure (badly so on spinning disks).
const DELETE_CONCURRENCY: usize = 4;

/// Items checked at once for a preview. Each git checkout costs a dozen short
/// git processes, so more would only make the disk seek.
const CHECK_CONCURRENCY: usize = 4;

/// A checkout is renamed to this while it gets its last look, ...
const CHECKING: &str = ".safai-checking";
/// ... and to this once it is certain that it can go. A folder with this name
/// next to a missing checkout is therefore always an unfinished delete. Nothing
/// else may use the name.
const DELETING: &str = ".safai-deleting";

// ---------------------------------------------------------------------------
// Path helpers
// ---------------------------------------------------------------------------

/// Normalize a path string for the UI: forward slashes only.
pub fn normalize_slashes(s: &str) -> String {
    s.replace('\\', "/")
}

/// Guardrail: is `path` inside one of the allow-listed roots?
///
/// Canonicalizes both sides (resolving symlinks and `..`) so a path can't
/// escape an allowed root via a link or relative segment. A path that fails to
/// canonicalize (e.g. already gone) is treated as **not** allowed.
pub fn is_within_allowed(path: &Path, roots: &[PathBuf]) -> bool {
    let canon = match std::fs::canonicalize(path) {
        Ok(c) => c,
        Err(_) => return false,
    };
    roots.iter().any(|root| match std::fs::canonicalize(root) {
        Ok(root_canon) => canon.starts_with(&root_canon),
        // If the root itself can't be canonicalized, fall back to a raw compare.
        Err(_) => canon.starts_with(root),
    })
}

/// Best-effort "mount" label for a path (the drive prefix, e.g. `C:`).
///
/// Uses the shared `mount_key` parser so a canonicalized verbatim path
/// (`\\?\C:\...`) still reports `C:`, not `//?/C:`.
pub fn drive_mount(path: &Path) -> String {
    if let Some(mount) = safai_rules::mount_key(path) {
        return mount;
    }
    for comp in path.components() {
        if let Component::Prefix(prefix) = comp {
            return normalize_slashes(&prefix.as_os_str().to_string_lossy());
        }
    }
    normalize_slashes(&path.to_string_lossy())
}

/// Why nothing at `path` can be judged right now: its drive is gone (a USB
/// disk that was unplugged or dropped off the bus). Without this, everything
/// on such a drive would look as if it had already been deleted.
fn drive_missing(path: &Path) -> Option<String> {
    let root = path.ancestors().last()?;
    if root.as_os_str().is_empty() || std::fs::metadata(root).is_ok() {
        return None;
    }
    Some(format!(
        "drive {} is no longer connected",
        drive_mount(path)
    ))
}

/// Is there nothing at `path`? A dangling link still counts as something, and
/// so does anything we are not allowed to look at.
fn is_gone(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
}

fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut s = path.as_os_str().to_owned();
    s.push(suffix);
    PathBuf::from(s)
}

/// The deletion guardrail for one item.
///
/// An item must be inside an allow-listed root **or** be a dev-project
/// artifact that still re-validates on disk right now: a real folder (no
/// symlink/junction), named like an artifact, with its ecosystem's marker
/// files beside it, outside system/app folders. The second path is what lets
/// Safai clean `D:\code\app\node_modules` without opening the whole drive up
/// to deletion, and it is why this check lives in the shared engine rather
/// than only in the Tauri command layer.
///
/// Git checkouts are judged from scratch every time: an agent may have started
/// working in one since the scan. `Err` says why the item must stay.
pub fn check_deletion(item: &CleanupItem, roots: &[PathBuf]) -> Result<(), String> {
    let path = Path::new(&item.path);
    if let Some(reason) = drive_missing(path) {
        return Err(reason);
    }
    if item.git.is_some() {
        if is_unfinished_delete(path) {
            return Ok(());
        }
        // Large ignored files are compared in full only when deleting: this is
        // also what a preview waits for.
        return worktrees::revalidate(path, worktrees::Compare::Sampled).map(|_| ());
    }
    if item.dev.is_some() {
        return match safai_rules::dev::revalidate(path) {
            Some(_) => Ok(()),
            None => Err("no longer looks like a project build/dependency folder".into()),
        };
    }
    if is_within_allowed(path, roots) || safai_rules::rules::is_rule_path(&item.rule_id, path) {
        Ok(())
    } else {
        Err("outside allowed roots".into())
    }
}

/// Was this checkout approved and partly deleted earlier? Only the rest of it
/// is left then, under its own name.
fn is_unfinished_delete(path: &Path) -> bool {
    is_gone(path) && is_gone(&with_suffix(path, CHECKING)) && !is_gone(&with_suffix(path, DELETING))
}

/// Remove a git checkout. The folder is renamed first: that fails if any
/// program has something open inside it, so a checkout in use is left whole
/// rather than half deleted. Renamed, it is judged once more, now that nobody
/// can add work to it, and put back if anything turned up.
fn delete_checkout(path: &Path, to_recycle_bin: bool) -> DeleteOutcome {
    match try_delete_checkout(path, to_recycle_bin) {
        Ok(outcome) => outcome,
        Err(reason) => DeleteOutcome::Error(reason),
    }
}

fn try_delete_checkout(path: &Path, to_recycle_bin: bool) -> Result<DeleteOutcome, String> {
    let submodules = worktrees::submodules(path).ok_or("git could not read its submodules")?;
    // Whatever is judged in full after the rename needs only a quick look now.
    let judged_later = !to_recycle_bin && submodules.is_empty();
    let compare = if judged_later {
        worktrees::Compare::Sampled
    } else {
        worktrees::Compare::Full
    };
    let checkout = worktrees::revalidate(path, compare)?;
    if checkout.kind == worktrees::CheckoutType::Clone {
        crate::offload::verify_online(path)?;
    }
    crate::offload::verify_submodules_online(path, &submodules)?;
    if to_recycle_bin {
        // Keep git's record, so that restoring from the bin just works.
        return Ok(delete_engine::delete_path(path, true));
    }

    let (checking, deleting) = (with_suffix(path, CHECKING), with_suffix(path, DELETING));
    for p in [&checking, &deleting] {
        if !is_gone(p) {
            return Err(format!("{} already exists", p.display()));
        }
    }
    std::fs::rename(path, &checking).map_err(|e| format!("in use by another program ({e})"))?;
    let renamed = worktrees::Checkout {
        path: checking.clone(),
        kind: checkout.kind.clone(),
    };
    let found = worktrees::risks_after_rename(&renamed, false, !submodules.is_empty());
    let blocked = if found.is_empty() {
        std::fs::rename(&checking, &deleting)
            .err()
            .map(|e| format!("in use by another program ({e})"))
    } else {
        Some(found.join("; "))
    };
    if let Some(reason) = blocked {
        return Err(match std::fs::rename(&checking, path) {
            Ok(()) => reason,
            Err(e) => format!(
                "{reason}. It is untouched but now at {}, because it could not be renamed back ({e})",
                checking.display()
            ),
        });
    }
    Ok(finish_checkout(&deleting, &checkout, false))
}

/// Delete what an approved checkout was renamed to, and only once that worked
/// drop the repository's record of it.
fn finish_checkout(
    deleting: &Path,
    checkout: &worktrees::Checkout,
    to_recycle_bin: bool,
) -> DeleteOutcome {
    match delete_engine::delete_path(deleting, to_recycle_bin) {
        DeleteOutcome::Success => {
            worktrees::forget(checkout);
            DeleteOutcome::Success
        }
        DeleteOutcome::Error(e) => DeleteOutcome::Error(format!(
            "partly deleted: {e}. The rest is in {}; delete it again to finish",
            deleting.display()
        )),
        DeleteOutcome::Timeout => DeleteOutcome::Timeout,
    }
}

/// A checkout that isn't where it was: finish an earlier delete that stopped
/// half way. `None` when there is nothing left of it.
fn resume_checkout(item: &CleanupItem, path: &Path, to_recycle_bin: bool) -> Option<DeleteOutcome> {
    let git = item.git.as_ref()?;
    let checking = with_suffix(path, CHECKING);
    if !is_gone(&checking) {
        return Some(DeleteOutcome::Error(format!(
            "an earlier delete was interrupted; it is untouched but now at {}",
            checking.display()
        )));
    }
    let deleting = with_suffix(path, DELETING);
    if is_gone(&deleting) {
        return None;
    }
    let checkout =
        worktrees::recorded_worktree(Path::new(&git.repo), path).unwrap_or(worktrees::Checkout {
            path: path.to_path_buf(),
            kind: worktrees::CheckoutType::Orphan,
        });
    Some(finish_checkout(&deleting, &checkout, to_recycle_bin))
}

// ---------------------------------------------------------------------------
// Scan
// ---------------------------------------------------------------------------

/// Build a [`ScanConfig`] from display roots (empty = the crate's defaults).
///
/// With no explicit roots this covers every fixed drive, like the desktop app:
/// agents and developers put projects anywhere, so a list of likely folder
/// names misses most of them. Explicit roots restrict the project walk too.
pub fn build_scan_config(roots: &[String], discover_large_folders: bool) -> ScanConfig {
    let resolved: Vec<PathBuf> = if roots.is_empty() {
        safai_rules::default_roots()
    } else {
        roots.iter().map(PathBuf::from).collect()
    };
    let drives = safai_rules::fixed_drive_roots();
    let system = std::env::var_os("SystemDrive")
        .and_then(|d| safai_rules::normalize_mount(&d.to_string_lossy()));
    let data_drives: Vec<PathBuf> = drives
        .iter()
        .filter(|d| safai_rules::mount_key(d) != system)
        .cloned()
        .collect();

    ScanConfig {
        project_scan_roots: match (roots.is_empty(), drives.is_empty()) {
            (false, _) => resolved.clone(),
            (true, false) => drives.clone(),
            (true, true) => safai_rules::project_scan_roots(),
        },
        // Never the system drive's root: `C:\\Windows` is not a finding.
        discovery_roots: if roots.is_empty() {
            data_drives
        } else {
            Vec::new()
        },
        roots: resolved,
        discover_large_folders,
        ..Default::default()
    }
}

/// Run a scan to completion on the calling (blocking) thread.
pub fn scan_blocking(
    cfg: &ScanConfig,
    cancel: &AtomicBool,
    sink: &(dyn Fn(ScanEvent) + Send + Sync),
) -> ScanReport {
    let mut forward = |ev: ScanEvent| sink(ev);
    run_scan(cfg, cancel, &mut forward)
}

/// A pool of its own, so that a run never waits behind a scan in rayon's
/// global one.
fn bounded_pool(threads: usize) -> rayon::ThreadPool {
    let build = |n: usize| rayon::ThreadPoolBuilder::new().num_threads(n).build();
    build(threads.max(1))
        .or_else(|_| build(1))
        .expect("single-threaded rayon pool")
}

/// Dry-run: resolve ids against the last-scan map, re-check the allow-list,
/// and report what would happen without touching the disk. Items keep the
/// order of `ids`.
pub fn preview_delete(
    ids: &[String],
    items: &HashMap<String, CleanupItem>,
    roots: &[PathBuf],
) -> DeletePlan {
    use rayon::prelude::*;

    let check = |id: &String| match items.get(id) {
        Some(item) => {
            let reason = check_deletion(item, roots).err();
            DeletePlanItem {
                id: item.id.clone(),
                path: item.path.clone(),
                size_bytes: item.size_bytes,
                tier: item.tier,
                allowed: reason.is_none(),
                reason,
            }
        }
        None => DeletePlanItem {
            id: id.clone(),
            path: String::new(),
            size_bytes: 0,
            tier: SafetyTier::Caution,
            allowed: false,
            reason: Some("item not found in last scan".to_string()),
        },
    };
    let plan_items: Vec<DeletePlanItem> = bounded_pool(CHECK_CONCURRENCY.min(ids.len()))
        .install(|| ids.par_iter().map(check).collect());

    let allowed = plan_items.iter().filter(|i| i.allowed);
    let total_bytes = allowed.fold(0u64, |sum, i| sum.saturating_add(i.size_bytes));
    let blocked_count = plan_items.iter().filter(|i| !i.allowed).count() as u32;

    DeletePlan {
        items: plan_items,
        total_bytes,
        blocked_count,
    }
}

// ---------------------------------------------------------------------------
// Delete
// ---------------------------------------------------------------------------

/// Delete `items` on the calling (blocking) thread, streaming `DeleteEvent`s
/// into `sink` and returning the aggregate [`DeleteReport`].
///
/// Every item is re-checked against `roots` here, so this is the single
/// chokepoint for the allow-list guardrail regardless of how the caller
/// assembled its list. Items are processed in a bounded parallel pool with a
/// per-item timeout so one locked file can never stall the run.
///
/// `resolved` pairs each requested id with the item it resolved to (`None` for
/// ids that aren't in the last scan), matching what the command layer can
/// produce from its id map.
pub fn delete_blocking(
    resolved: Vec<(String, Option<CleanupItem>)>,
    roots: &[PathBuf],
    to_recycle_bin: bool,
    cancel: &AtomicBool,
    sink: &(dyn Fn(DeleteEvent) + Send + Sync),
) -> DeleteReport {
    use rayon::prelude::*;
    use std::sync::Mutex;

    let total = resolved.len() as u32;
    sink(DeleteEvent::Started { total });

    let report = Mutex::new(DeleteReport {
        deleted: 0,
        reclaimed_bytes: 0,
        skipped: Vec::new(),
        skipped_details: Vec::new(),
    });
    let deleted = |item: &CleanupItem| {
        {
            let mut r = report.lock().unwrap();
            r.deleted += 1;
            r.reclaimed_bytes = r.reclaimed_bytes.saturating_add(item.size_bytes);
        }
        sink(DeleteEvent::Deleted {
            id: item.id.clone(),
            path: item.path.clone(),
            size_bytes: item.size_bytes,
        });
    };
    let skipped = |item: &CleanupItem, reason: String| {
        {
            let mut r = report.lock().unwrap();
            r.skipped.push(item.path.clone());
            r.skipped_details.push(SkippedDetail {
                path: item.path.clone(),
                reason: reason.clone(),
            });
        }
        sink(DeleteEvent::Skipped {
            id: item.id.clone(),
            path: item.path.clone(),
            reason,
        });
    };

    // Split into items that pass the guardrails and ones rejected up front.
    let mut valid_items: Vec<CleanupItem> = Vec::with_capacity(resolved.len());

    for (id, maybe_item) in resolved {
        let Some(item) = maybe_item else {
            let reason = "item not found in last scan".to_string();
            {
                let mut r = report.lock().unwrap();
                r.skipped.push(id.clone());
                r.skipped_details.push(SkippedDetail {
                    path: id.clone(),
                    reason: reason.clone(),
                });
            }
            sink(DeleteEvent::Skipped {
                id,
                path: String::new(),
                reason,
            });
            continue;
        };
        let path = Path::new(&item.path);
        if let Some(reason) = drive_missing(path) {
            skipped(&item, reason);
            continue;
        }

        // Git checkouts are judged by the worker, right before they go.
        if item.git.is_some() {
            valid_items.push(item);
            continue;
        }

        // Already gone — count it as done.
        //
        // This has to be checked *before* the allow-list, because
        // `is_within_allowed` canonicalizes and so cannot prove anything about
        // a path that no longer exists. Checking the guardrail first would
        // report every vanished item as "outside allowed roots", which is both
        // alarming and wrong: items disappear between scan and delete all the
        // time (temp files, caches the owning tool cleared itself).
        //
        // Ordering them this way is safe because there is nothing here to
        // delete: this branch reports and moves on without touching the disk,
        // so it cannot be used to reach outside a cleanup root.
        if is_gone(path) {
            deleted(&item);
            continue;
        }

        // Guardrail: never delete outside an allowed root. Dev-project
        // artifacts revalidate on disk instead (see `check_deletion`).
        match check_deletion(&item, roots) {
            Ok(()) => valid_items.push(item),
            Err(reason) => skipped(&item, reason),
        }
    }

    let delete_one = |item: &CleanupItem| -> Result<(), String> {
        let path = Path::new(&item.path);
        // The drive may have gone since the checks above.
        if let Some(reason) = drive_missing(path) {
            return Err(reason);
        }
        let outcome = if is_gone(path) {
            resume_checkout(item, path, to_recycle_bin).unwrap_or(DeleteOutcome::Success)
        } else {
            if let Err(reason) = delete_engine::preflight_check(path) {
                return if is_gone(path) { Ok(()) } else { Err(reason) };
            }
            if item.git.is_some() {
                delete_checkout(path, to_recycle_bin)
            } else {
                delete_engine::delete_path(path, to_recycle_bin)
            }
        };
        // A drive that vanishes half way makes every file on it look gone or
        // broken; either way the real reason is the drive.
        if let Some(reason) = drive_missing(path) {
            return Err(reason);
        }
        match outcome {
            DeleteOutcome::Success => Ok(()),
            DeleteOutcome::Error(reason) => Err(reason),
            DeleteOutcome::Timeout => Err(format!(
                "the Recycle Bin did not finish within {}s; try permanent delete",
                delete_engine::RECYCLE_TIMEOUT.as_secs()
            )),
        }
    };

    bounded_pool(DELETE_CONCURRENCY.min(valid_items.len())).install(|| {
        valid_items.par_iter().for_each(|item| {
            // Cancellation (Stop automation / cancel_scan) short-circuits the
            // remaining items; already-deleted ones stay deleted.
            if cancel.load(Ordering::Relaxed) {
                return;
            }
            match delete_one(item) {
                Ok(()) => deleted(item),
                Err(reason) => skipped(item, reason),
            }
        });
    });

    let report = report.into_inner().unwrap();
    sink(DeleteEvent::Finished {
        deleted: report.deleted,
        reclaimed_bytes: report.reclaimed_bytes,
        skipped: report.skipped.len() as u32,
    });
    report
}

#[cfg(test)]
mod tests {
    use super::*;
    use safai_rules::{Category, SafetyTier};
    use std::sync::atomic::AtomicBool;
    use std::sync::Mutex;

    /// A cleanup item pointing at `path`.
    fn item_at(id: &str, path: &Path, size_bytes: u64) -> CleanupItem {
        CleanupItem {
            id: id.to_string(),
            rule_id: "test-rule".to_string(),
            label: id.to_string(),
            category: Category::PackageCache,
            tier: SafetyTier::Safe,
            path: path.to_string_lossy().to_string(),
            size_bytes,
            regenerates: true,
            last_modified_secs: None,
            note: String::new(),
            selected_by_default: true,
            dev: None,
            git: None,
        }
    }

    /// Collects the streamed events so assertions can inspect the reasons the
    /// engine reported, not just the totals.
    #[derive(Default)]
    struct Recorder {
        events: Mutex<Vec<DeleteEvent>>,
    }

    impl Recorder {
        fn sink(&self) -> impl Fn(DeleteEvent) + Send + Sync + '_ {
            move |event| self.events.lock().unwrap().push(event)
        }

        fn skip_reasons(&self) -> Vec<String> {
            self.events
                .lock()
                .unwrap()
                .iter()
                .filter_map(|e| match e {
                    DeleteEvent::Skipped { reason, .. } => Some(reason.clone()),
                    _ => None,
                })
                .collect()
        }
    }

    // -- is_within_allowed ------------------------------------------------
    //
    // This is *the* deletion guardrail. Every one of these is a case where a
    // regression would let Safai delete something outside a cleanup root.

    #[test]
    fn a_path_inside_an_allowed_root_is_permitted() {
        let root = tempfile::tempdir().expect("temp root");
        let target = root.path().join("cache");
        std::fs::create_dir(&target).unwrap();

        assert!(is_within_allowed(&target, &[root.path().to_path_buf()]));
    }

    #[test]
    fn the_root_itself_is_permitted() {
        let root = tempfile::tempdir().expect("temp root");
        assert!(is_within_allowed(root.path(), &[root.path().to_path_buf()]));
    }

    #[test]
    fn a_sibling_directory_is_refused() {
        let parent = tempfile::tempdir().expect("temp parent");
        let allowed = parent.path().join("allowed");
        let other = parent.path().join("other");
        std::fs::create_dir(&allowed).unwrap();
        std::fs::create_dir(&other).unwrap();

        assert!(!is_within_allowed(&other, &[allowed]));
    }

    /// Canonicalization has to collapse `..` before the prefix comparison, or a
    /// crafted path could walk out of an allowed root while still *starting*
    /// with it as a string.
    #[test]
    fn a_dot_dot_escape_is_refused() {
        let parent = tempfile::tempdir().expect("temp parent");
        let allowed = parent.path().join("allowed");
        let secret = parent.path().join("secret");
        std::fs::create_dir(&allowed).unwrap();
        std::fs::create_dir(&secret).unwrap();

        let escaped = allowed.join("..").join("secret");
        assert!(
            !is_within_allowed(&escaped, &[allowed]),
            "`..` must not escape the allowed root"
        );
    }

    /// A sibling whose name merely starts with the root's name must not pass a
    /// naive string prefix check (`.../allowed` vs `.../allowed-evil`).
    #[test]
    fn a_sibling_with_a_shared_name_prefix_is_refused() {
        let parent = tempfile::tempdir().expect("temp parent");
        let allowed = parent.path().join("allowed");
        let lookalike = parent.path().join("allowed-evil");
        std::fs::create_dir(&allowed).unwrap();
        std::fs::create_dir(&lookalike).unwrap();

        assert!(!is_within_allowed(&lookalike, &[allowed]));
    }

    #[test]
    fn a_nonexistent_path_is_refused() {
        let root = tempfile::tempdir().expect("temp root");
        let ghost = root.path().join("not-here");
        // Can't be canonicalized, so it can't be proven safe.
        assert!(!is_within_allowed(&ghost, &[root.path().to_path_buf()]));
    }

    #[test]
    fn an_empty_allow_list_permits_nothing() {
        let root = tempfile::tempdir().expect("temp root");
        assert!(!is_within_allowed(root.path(), &[]));
    }

    // -- delete_blocking guardrails --------------------------------------

    #[test]
    fn deleting_removes_an_item_inside_an_allowed_root() {
        let root = tempfile::tempdir().expect("temp root");
        let target = root.path().join("cache");
        std::fs::create_dir(&target).unwrap();
        std::fs::write(target.join("blob.bin"), b"payload").unwrap();

        let recorder = Recorder::default();
        let report = delete_blocking(
            vec![("a".to_string(), Some(item_at("a", &target, 7)))],
            &[root.path().to_path_buf()],
            false, // permanent: the Recycle Bin isn't available in CI
            &AtomicBool::new(false),
            &recorder.sink(),
        );

        assert_eq!(report.deleted, 1);
        assert_eq!(report.reclaimed_bytes, 7);
        assert!(report.skipped.is_empty());
        assert!(!target.exists(), "the directory should be gone");
    }

    /// The guardrail is re-checked inside the engine, so it holds no matter how
    /// the caller assembled its list.
    #[test]
    fn deleting_refuses_a_path_outside_the_allowed_roots() {
        let parent = tempfile::tempdir().expect("temp parent");
        let allowed = parent.path().join("allowed");
        let outside = parent.path().join("outside");
        std::fs::create_dir(&allowed).unwrap();
        std::fs::create_dir(&outside).unwrap();
        std::fs::write(outside.join("keep.txt"), b"important").unwrap();

        let recorder = Recorder::default();
        let report = delete_blocking(
            vec![("x".to_string(), Some(item_at("x", &outside, 9)))],
            &[allowed],
            false,
            &AtomicBool::new(false),
            &recorder.sink(),
        );

        assert_eq!(report.deleted, 0);
        assert_eq!(report.reclaimed_bytes, 0);
        assert_eq!(report.skipped.len(), 1);
        assert!(outside.exists(), "the path must be untouched");
        assert!(recorder
            .skip_reasons()
            .iter()
            .any(|r| r.contains("outside allowed roots")));
    }

    #[test]
    fn deleting_skips_ids_that_did_not_resolve() {
        let root = tempfile::tempdir().expect("temp root");
        let recorder = Recorder::default();

        let report = delete_blocking(
            vec![("ghost".to_string(), None)],
            &[root.path().to_path_buf()],
            false,
            &AtomicBool::new(false),
            &recorder.sink(),
        );

        assert_eq!(report.deleted, 0);
        assert_eq!(report.skipped, vec!["ghost".to_string()]);
        assert!(recorder
            .skip_reasons()
            .iter()
            .any(|r| r.contains("not found in last scan")));
    }

    /// An already-deleted item counts as success, so a retried or duplicated
    /// request is idempotent instead of reporting a spurious failure.
    #[test]
    fn deleting_treats_an_already_gone_item_as_success() {
        let root = tempfile::tempdir().expect("temp root");
        let target = root.path().join("cache");
        std::fs::create_dir(&target).unwrap();

        let item = item_at("a", &target, 500);
        std::fs::remove_dir_all(&target).unwrap();

        let recorder = Recorder::default();
        let report = delete_blocking(
            vec![("a".to_string(), Some(item))],
            &[root.path().to_path_buf()],
            false,
            &AtomicBool::new(false),
            &recorder.sink(),
        );

        assert_eq!(report.deleted, 1);
        assert_eq!(report.reclaimed_bytes, 500);
    }

    /// Pins the ordering of the two checks. A vanished item is reported as done
    /// rather than as an allow-list violation, because `is_within_allowed`
    /// cannot canonicalize a path that isn't there — and reporting "outside
    /// allowed roots" for a temp file that cleaned itself up would be wrong.
    /// Safe regardless of the root, since this path touches no disk.
    #[test]
    fn a_vanished_item_is_reported_as_done_not_as_a_guardrail_violation() {
        let parent = tempfile::tempdir().expect("temp parent");
        let allowed = parent.path().join("allowed");
        std::fs::create_dir(&allowed).unwrap();

        let gone = parent.path().join("outside").join("already-cleared");
        let recorder = Recorder::default();

        let report = delete_blocking(
            vec![("a".to_string(), Some(item_at("a", &gone, 42)))],
            &[allowed],
            false,
            &AtomicBool::new(false),
            &recorder.sink(),
        );

        assert_eq!(report.deleted, 1);
        assert!(
            !recorder
                .skip_reasons()
                .iter()
                .any(|r| r.contains("outside allowed roots")),
            "a missing path must not be blamed on the allow-list"
        );
    }

    #[test]
    fn a_preset_cancel_flag_deletes_nothing() {
        let root = tempfile::tempdir().expect("temp root");
        let target = root.path().join("cache");
        std::fs::create_dir(&target).unwrap();

        let recorder = Recorder::default();
        let report = delete_blocking(
            vec![("a".to_string(), Some(item_at("a", &target, 1)))],
            &[root.path().to_path_buf()],
            false,
            &AtomicBool::new(true), // already cancelled
            &recorder.sink(),
        );

        assert_eq!(report.deleted, 0);
        assert!(target.exists(), "a cancelled run must not delete");
    }

    #[test]
    fn a_delete_run_always_brackets_its_events() {
        let root = tempfile::tempdir().expect("temp root");
        let recorder = Recorder::default();

        delete_blocking(
            Vec::new(),
            &[root.path().to_path_buf()],
            false,
            &AtomicBool::new(false),
            &recorder.sink(),
        );

        let events = recorder.events.lock().unwrap();
        assert!(matches!(
            events.first(),
            Some(DeleteEvent::Started { total: 0 })
        ));
        assert!(matches!(events.last(), Some(DeleteEvent::Finished { .. })));
    }

    #[cfg(windows)]
    #[test]
    fn items_on_a_drive_that_is_gone_are_kept_with_that_reason() {
        let letter = (b'D'..=b'Z')
            .rev()
            .map(char::from)
            .find(|c| std::fs::metadata(format!("{c}:\\")).is_err())
            .expect("a free drive letter");
        let path = PathBuf::from(format!("{letter}:/x/cache"));
        let item = item_at("a", &path, 5);
        let want = format!("drive {letter}: is no longer connected");

        let recorder = Recorder::default();
        let report = delete_blocking(
            vec![("a".to_string(), Some(item.clone()))],
            std::slice::from_ref(&path),
            false,
            &AtomicBool::new(false),
            &recorder.sink(),
        );
        assert_eq!((report.deleted, report.reclaimed_bytes), (0, 0));
        assert_eq!(report.skipped_details[0].path, item.path);
        assert_eq!(report.skipped_details[0].reason, want);

        let items = HashMap::from([("a".to_string(), item)]);
        let plan = preview_delete(&["a".to_string()], &items, std::slice::from_ref(&path));
        assert_eq!(plan.items[0].reason.as_deref(), Some(want.as_str()));
    }

    #[test]
    fn a_preview_keeps_the_requested_order() {
        let root = tempfile::tempdir().unwrap();
        let mut items = HashMap::new();
        let mut ids = Vec::new();
        for i in 0..40 {
            let id = format!("i{i}");
            let dir = root.path().join(&id);
            std::fs::create_dir(&dir).unwrap();
            items.insert(id.clone(), item_at(&id, &dir, 1));
            ids.push(id);
        }
        ids.insert(7, "unknown".into());
        let plan = preview_delete(&ids, &items, &[root.path().to_path_buf()]);
        let got: Vec<&String> = plan.items.iter().map(|i| &i.id).collect();
        assert_eq!(got, ids.iter().collect::<Vec<_>>());
        assert_eq!((plan.total_bytes, plan.blocked_count), (40, 1));
        assert!(preview_delete(&[], &items, &[]).items.is_empty());
    }

    // -- git checkouts ----------------------------------------------------

    fn git(dir: &Path, args: &[&str]) {
        let out = worktrees::git_command(dir)
            .args([
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@example.com",
                "-c",
                "commit.gpgsign=false",
            ])
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?}");
    }

    /// A repository and a linked worktree of it, last used in 2020.
    fn old_worktree(root: &Path) -> (PathBuf, PathBuf, CleanupItem) {
        let (repo, wt) = (root.join("repo"), root.join("wt"));
        std::fs::create_dir(&repo).unwrap();
        git(&repo, &["init", "-q", "-b", "main"]);
        std::fs::write(repo.join("a.txt"), "a").unwrap();
        std::fs::write(repo.join(".gitignore"), "node_modules/\n").unwrap();
        git(&repo, &["add", "."]);
        git(&repo, &["commit", "-qm", "one"]);
        let at = wt.to_string_lossy().into_owned();
        git(&repo, &["worktree", "add", "-q", "-b", "feat", &at]);
        let old = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_600_000_000);
        let admin = repo.join(".git/worktrees/wt");
        for dir in [&wt, &admin, &admin.join("logs")] {
            for e in std::fs::read_dir(dir).unwrap().flatten() {
                if e.file_type().unwrap().is_file() {
                    let f = std::fs::File::options().write(true).open(e.path());
                    f.unwrap().set_modified(old).unwrap();
                }
            }
        }
        let mut item = item_at("wt", &wt, 3);
        item.git = Some(safai_rules::GitInfo {
            kind: safai_rules::CheckoutKind::Worktree,
            repo: repo.to_string_lossy().into_owned(),
            branch: Some("feat".into()),
            merged: false,
            pushed: false,
            last_active_secs: None,
        });
        (repo, wt, item)
    }

    fn delete_now(item: &CleanupItem) -> DeleteReport {
        delete_blocking(
            vec![(item.id.clone(), Some(item.clone()))],
            &[],
            false,
            &AtomicBool::new(false),
            &|_| {},
        )
    }

    /// An offload that was turned down can leave unsaved work next to a missing
    /// project. A delete must not take that for its own leftovers.
    #[test]
    fn a_stranded_offload_is_never_deleted() {
        let tmp = tempfile::tempdir().unwrap();
        let (_, wt, item) = old_worktree(tmp.path());
        let stranded = with_suffix(&wt, ".safai-offloading");
        std::fs::rename(&wt, &stranded).unwrap();
        assert!(check_deletion(&item, &[]).is_err());
        delete_now(&item);
        assert!(stranded.join("a.txt").exists());
    }

    #[test]
    fn a_finished_worktree_goes_together_with_its_record() {
        let tmp = tempfile::tempdir().unwrap();
        let (repo, wt, item) = old_worktree(tmp.path());
        let report = delete_now(&item);
        assert_eq!(report.deleted, 1, "{:?}", report.skipped_details);
        assert!(is_gone(&wt) && is_gone(&with_suffix(&wt, DELETING)));
        assert!(is_gone(&repo.join(".git/worktrees/wt")));
    }

    /// A delete that stops half way is not a success, neither then nor when it
    /// is tried again, until the files are really gone.
    #[cfg(windows)]
    #[test]
    fn a_half_deleted_worktree_is_reported_until_it_is_gone() {
        let tmp = tempfile::tempdir().unwrap();
        let (repo, wt, item) = old_worktree(tmp.path());
        std::fs::create_dir(wt.join("node_modules")).unwrap();
        std::fs::write(wt.join("node_modules/busy.bin"), "x").unwrap();
        delete_engine::deny_delete(&wt.join("node_modules"), true);

        for _ in 0..2 {
            let report = delete_now(&item);
            assert_eq!((report.deleted, report.skipped.len()), (0, 1));
            let why = &report.skipped_details[0].reason;
            assert!(
                why.contains("partly deleted") && why.contains(DELETING),
                "{why}"
            );
            assert!(!is_gone(&repo.join(".git/worktrees/wt")), "record is kept");
            // The preview must let the user try again.
            assert_eq!(check_deletion(&item, &[]), Ok(()));
        }
        let rest = with_suffix(&wt, DELETING).join("node_modules");
        delete_engine::deny_delete(&rest, false);
        assert_eq!(delete_now(&item).deleted, 1);
        assert!(is_gone(&with_suffix(&wt, DELETING)));
        assert!(is_gone(&repo.join(".git/worktrees/wt")));
    }

    #[test]
    fn a_worktree_with_new_work_is_left_in_place() {
        let tmp = tempfile::tempdir().unwrap();
        let (_, wt, item) = old_worktree(tmp.path());
        std::fs::write(wt.join("a.txt"), "edited").unwrap();
        let report = delete_now(&item);
        assert_eq!(report.deleted, 0);
        assert!(report.skipped_details[0].reason.contains("uncommitted"));
        assert_eq!(std::fs::read_to_string(wt.join("a.txt")).unwrap(), "edited");

        // The same check, on a checkout that was already moved out of reach.
        let moved = with_suffix(&wt, CHECKING);
        let kind = worktrees::classify(&wt).unwrap().kind;
        std::fs::rename(&wt, &moved).unwrap();
        let moved = worktrees::Checkout { path: moved, kind };
        let found = worktrees::risks_after_rename(&moved, false, false);
        assert!(found.join("|").contains("uncommitted"), "{found:?}");
    }

    // -- build_scan_config ------------------------------------------------

    #[test]
    fn an_empty_root_list_falls_back_to_the_defaults() {
        let cfg = build_scan_config(&[], true);
        assert_eq!(cfg.roots, safai_rules::default_roots());
        assert!(cfg.discover_large_folders);
    }

    #[test]
    fn explicit_roots_are_used_verbatim() {
        let cfg = build_scan_config(&["C:/tmp/one".to_string()], false);
        assert_eq!(cfg.roots, vec![PathBuf::from("C:/tmp/one")]);
        assert!(!cfg.discover_large_folders);
    }

    // -- path helpers -----------------------------------------------------

    #[test]
    fn slashes_are_normalized_for_display() {
        assert_eq!(
            normalize_slashes(r"C:\Users\a\AppData"),
            "C:/Users/a/AppData"
        );
    }

    #[test]
    fn the_drive_prefix_is_extracted_as_the_mount() {
        assert_eq!(drive_mount(Path::new(r"C:\Users\a")), "C:");
    }
}
