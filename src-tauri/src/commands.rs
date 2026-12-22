//! The Tauri command layer (implementation-plan.md §4).
//!
//! This layer is deliberately **thin**: all scanning/rules logic lives in
//! `safai-rules` (which itself calls `safai-core`), the shared execution cores
//! live in `safai-engine`, and the automation policy lives in `schedule`. Here
//! we only:
//!   * adapt the engine's event sink to a Tauri `Channel`,
//!   * hold the activity gate so interactive and scheduled work can't collide,
//!   * move heavy work off the async runtime via `spawn_blocking`,
//!   * and marshal results into the DTOs.

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};

use tauri::ipc::Channel;
use tauri::{AppHandle, State};

use safai_rules::usage::{map_usage_with_progress, UsageProgress};
use safai_rules::{CleanupItem, ScanEvent};

use crate::dto::{
    DeleteEvent, DeletePlan, DeleteReport, DriveEntry, DriveInfo, RecycleBin, RuleInfo, ToolInfo,
};
use crate::engine::{self, drive_mount, normalize_slashes};
use crate::error::{Result, SafaiError};
use crate::schedule::{self, AutomationStatus, ScheduleConfig};
use crate::session::SavedScan;
use crate::state::SafaiState;
use crate::winsys;

// -------------------------------------------------------------------------
// scan
// -------------------------------------------------------------------------

/// Run the rules-based scan over the selected drives/folders, streaming
/// `ScanEvent`s through `on_event` and returning the aggregated `ScanReport`.
/// The heavy walk runs on a blocking thread; progress is streamed live via the
/// (cloneable) `Channel`.
#[tauri::command]
pub async fn scan(
    request: engine::ScanRequest,
    on_event: Channel<ScanEvent>,
    state: State<'_, SafaiState>,
) -> Result<safai_rules::ScanReport> {
    // Hold the activity slot for the duration so a scheduled run can't start a
    // second scan and invalidate the id map underneath this one.
    let _hold = state
        .try_acquire()
        .ok_or_else(|| SafaiError::Other("a scan or cleanup is already running".to_string()))?;

    // Fresh run: clear any stale cancellation, then hand a clone to the worker.
    state.cancel.store(false, Ordering::SeqCst);
    state.discard.store(false, Ordering::SeqCst);
    let cancel = state.cancel.clone();

    // Validate the scope and derive every root before touching disk. This is
    // also where the deletion allow-list is decided; it is committed only once
    // the scan has actually produced a report.
    let prepared = engine::prepare_scan(&request)?;
    let cfg = prepared.cfg.clone();

    // Move the blocking rayon scan off the async runtime worker threads. The
    // engine takes a `&(dyn Fn(ScanEvent) + Send + Sync)` sink; we adapt it to
    // the Channel by cloning `on_event` into a closure and forwarding each
    // event (ignoring send errors — a dropped receiver just means no UI).
    let report = tauri::async_runtime::spawn_blocking(move || {
        let sink = move |ev: ScanEvent| {
            let _ = on_event.send(ev);
        };
        engine::scan_blocking(&cfg, &cancel, &sink)
    })
    .await
    .map_err(|e| SafaiError::Other(format!("scan task join error: {e}")))?;

    let mut report = report;
    report.warnings.extend(prepared.warnings.iter().cloned());

    // Populate the id → item map and the deletion scope together. The activity
    // gate is still held, so no delete can observe half of this update. A scan
    // the user threw away leaves the previous results in place.
    if !state.discard.load(Ordering::SeqCst) {
        engine::commit_scan(&state, &prepared, &report);
    }

    Ok(report)
}

// -------------------------------------------------------------------------
// cancel_scan
// -------------------------------------------------------------------------

/// Flip the shared cancel flag; the running scan observes it and winds down.
/// With `discard`, what a scan found so far is dropped instead of kept.
#[tauri::command]
pub fn cancel_scan(discard: bool, state: State<'_, SafaiState>) {
    state.discard.store(discard, Ordering::SeqCst);
    state.cancel.store(true, Ordering::SeqCst);
}

// -------------------------------------------------------------------------
// preview_delete
// -------------------------------------------------------------------------

/// Dry run: resolve ids server-side, re-check the guardrails (including
/// dev-artifact revalidation), and report what would happen without touching
/// the disk.
#[tauri::command]
pub async fn preview_delete(ids: Vec<String>, state: State<'_, SafaiState>) -> Result<DeletePlan> {
    let roots = state.allowed_roots.lock().unwrap().clone();
    let map = state.last_items.lock().unwrap().clone();
    // Checking git checkouts takes seconds, so neither the lock nor the async
    // runtime may be held while it happens.
    tauri::async_runtime::spawn_blocking(move || engine::preview_delete(&ids, &map, &roots))
        .await
        .map_err(|e| SafaiError::Other(format!("preview task join error: {e}")))
}

// -------------------------------------------------------------------------
// delete
// -------------------------------------------------------------------------

/// Delete the selected items (Recycle Bin by default). Resolves ids
/// server-side, re-checks the guardrail per item, streams `DeleteEvent`s, and
/// returns a `DeleteReport`.
#[tauri::command]
pub async fn delete(
    ids: Vec<String>,
    to_recycle_bin: bool,
    on_event: Channel<DeleteEvent>,
    state: State<'_, SafaiState>,
) -> Result<DeleteReport> {
    let _hold = state
        .try_acquire()
        .ok_or_else(|| SafaiError::Other("a scan or cleanup is already running".to_string()))?;

    // A cancelled scan leaves the shared flag set; clear it so the deletion
    // doesn't abort on its first item.
    state.cancel.store(false, Ordering::SeqCst);
    let cancel = state.cancel.clone();

    let roots = state.allowed_roots.lock().unwrap().clone();

    // Resolve ids → items up front (locks can't be held across the blocking
    // task); pair each id with its stored item (or `None` if unknown).
    let resolved: Vec<(String, Option<CleanupItem>)> = {
        let map = state.last_items.lock().unwrap();
        ids.iter()
            .map(|id| (id.clone(), map.get(id).cloned()))
            .collect()
    };

    let removed: Arc<Mutex<HashSet<String>>> = Arc::default();
    let sink_removed = removed.clone();
    let report = tauri::async_runtime::spawn_blocking(move || {
        let sink = move |ev: DeleteEvent| {
            if let DeleteEvent::Deleted { id, .. } = &ev {
                sink_removed.lock().unwrap().insert(id.clone());
            }
            let _ = on_event.send(ev);
        };
        engine::delete_blocking(resolved, &roots, to_recycle_bin, &cancel, &sink)
    })
    .await
    .map_err(|e| SafaiError::Other(format!("delete task join error: {e}")));
    state.forget_items(&removed.lock().unwrap());
    let report = report?;

    Ok(report)
}

// -------------------------------------------------------------------------
// open_path
// -------------------------------------------------------------------------

/// Reveal (highlight) a path in the system file explorer.
#[tauri::command]
pub fn open_path(path: String, app: AppHandle) -> Result<()> {
    use tauri_plugin_opener::OpenerExt;
    app.opener()
        .reveal_item_in_dir(&path)
        .map_err(|e| SafaiError::Other(e.to_string()))?;
    Ok(())
}

// -------------------------------------------------------------------------
// list_drives / detect_tools / default_roots / cleanup_rules
// -------------------------------------------------------------------------

/// Every readable fixed drive, with label and free space.
#[tauri::command]
pub fn list_drives() -> Vec<DriveEntry> {
    winsys::drive_details()
        .into_iter()
        .map(DriveEntry::from)
        .collect()
}

/// Which dev tools are installed (UI chips + rule gating).
#[tauri::command]
pub fn detect_tools() -> Vec<ToolInfo> {
    safai_rules::detect_tools()
        .into_iter()
        .map(|(id, label, detected)| ToolInfo {
            id,
            label,
            detected,
        })
        .collect()
}

/// Suggested scan roots as forward-slash display strings.
#[tauri::command]
pub fn default_roots(_app: AppHandle) -> Vec<String> {
    safai_rules::default_roots()
        .iter()
        .map(|p| normalize_slashes(&p.to_string_lossy()))
        .collect()
}

/// The full cleanup rule table, so the Automation screen can offer a per-rule
/// opt-in for autopilot instead of making the user trust a category blanket.
#[tauri::command]
pub fn cleanup_rules() -> Vec<RuleInfo> {
    safai_rules::rules::all_rules()
        .into_iter()
        .map(|rule| RuleInfo {
            id: rule.id.to_string(),
            label: rule.label.to_string(),
            category: rule.category,
            tier: rule.tier,
            regenerates: rule.regenerates,
            note: rule.note.to_string(),
            // Pattern rules are discovered by directory name, not a fixed path.
            pattern_based: rule.pattern.is_some(),
        })
        .collect()
}

// -------------------------------------------------------------------------
// drive_info
// -------------------------------------------------------------------------

/// Free/total bytes for the drive containing `path` (header gauge).
///
/// Backed by `GetDiskFreeSpaceExW` on Windows (see [`crate::winsys`]); other
/// platforms report zeros, as Safai is Windows-first.
#[tauri::command]
pub fn drive_info(path: String) -> Result<DriveInfo> {
    // A bare `"C:"` means "the current directory on C:" to Win32. Normalize it
    // to the volume root before asking for free space.
    let p = match safai_rules::normalize_mount(&path) {
        Some(mount) => PathBuf::from(format!("{mount}/")),
        None => PathBuf::from(&path),
    };
    let mount = drive_mount(&p);

    match winsys::disk_free_total(&p) {
        Some((free_bytes, total_bytes)) => Ok(DriveInfo {
            mount,
            free_bytes,
            total_bytes,
        }),
        None if cfg!(windows) => Err(SafaiError::Other(format!(
            "failed to query disk space for {path}"
        ))),
        // Non-Windows fallback: report zeros rather than failing the UI.
        None => Ok(DriveInfo {
            mount,
            free_bytes: 0,
            total_bytes: 0,
        }),
    }
}

// -------------------------------------------------------------------------
// Automation
// -------------------------------------------------------------------------

/// Current automation config + schedule + audit trail.
#[tauri::command]
pub fn automation_status(app: AppHandle) -> AutomationStatus {
    schedule::status(&app)
}

/// Persist a new automation config. Sanitizes the input, reconciles the OS
/// logon entry, and re-evaluates the schedule immediately.
#[tauri::command]
pub fn set_automation_config(app: AppHandle, config: ScheduleConfig) -> AutomationStatus {
    schedule::apply_config(&app, config)
}

/// Queue an immediate automation run, bypassing cadence and constraints.
#[tauri::command]
pub fn run_automation_now(app: AppHandle) {
    schedule::runtime(&app).request_run();
}

/// Ask the in-flight automation run to wind down.
#[tauri::command]
pub fn stop_automation(app: AppHandle) {
    schedule::runtime(&app).cancel_run();
}

/// Tell the backend whether the user is mid-flow in the Clean screens, so
/// automation stays out of the way instead of invalidating their selection.
#[tauri::command]
pub fn set_ui_engaged(engaged: bool, state: State<'_, SafaiState>) {
    state.set_ui_engaged(engaged);
}

/// Hide the main window to the tray (used by the "close to tray" affordance).
#[tauri::command]
pub fn hide_to_tray(app: AppHandle) {
    use tauri::Manager;
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.hide();
    }
}

/// The newest scan, from this session or an earlier one.
#[tauri::command]
pub fn last_scan(state: State<'_, SafaiState>) -> Option<SavedScan> {
    state.last_scan()
}

/// What the Recycle Bin holds. `None` when Windows won't say.
#[tauri::command]
pub async fn recycle_bin() -> Option<RecycleBin> {
    tauri::async_runtime::spawn_blocking(winsys::recycle_bin)
        .await
        .ok()
        .flatten()
}

/// Permanently empty the Recycle Bin. The UI asks first.
#[tauri::command]
pub async fn empty_recycle_bin(state: State<'_, SafaiState>) -> Result<()> {
    let _hold = state
        .try_acquire()
        .ok_or_else(|| SafaiError::Other("a scan or cleanup is already running".to_string()))?;
    tauri::async_runtime::spawn_blocking(winsys::empty_recycle_bin)
        .await
        .map_err(|e| SafaiError::Other(format!("recycle bin task join error: {e}")))?
        .map_err(SafaiError::Other)
}

/// Folders listed per category on the Storage screen.
const MAP_FOLDERS: usize = 30;

/// Measure what fills each of `drives`. Read-only, one drive after another.
///
/// Returns `null` when the user stopped it: a partial map would show wrong
/// totals as if they were right.
#[tauri::command]
pub async fn map_storage(
    drives: Vec<String>,
    on_progress: Channel<UsageProgress>,
    state: State<'_, SafaiState>,
    app: AppHandle,
) -> Result<Option<serde_json::Value>> {
    let _hold = state
        .try_acquire()
        .ok_or_else(|| SafaiError::Other("a scan or cleanup is already running".to_string()))?;
    state.cancel.store(false, Ordering::SeqCst);
    let cancel = state.cancel.clone();

    // Only real fixed drives, never an arbitrary path from the UI.
    let roots: Vec<PathBuf> = winsys::fixed_drives()
        .into_iter()
        .filter(|root| {
            let mount = safai_rules::mount_key(root);
            drives
                .iter()
                .any(|d| safai_rules::normalize_mount(d).is_some_and(|m| Some(m) == mount))
        })
        .collect();

    if roots.is_empty() {
        return Err(SafaiError::Other("no drive to measure".to_string()));
    }

    let reports = tauri::async_runtime::spawn_blocking(move || {
        let mut reports = Vec::new();
        // The mapper counts per drive; the UI shows one running total.
        let (mut bytes, mut files) = (0, 0);
        for root in &roots {
            let last = Mutex::new((0, 0));
            let mut report = map_usage_with_progress(root, &cancel, &|mut progress| {
                *last.lock().unwrap() = (progress.bytes, progress.files);
                progress.bytes += bytes;
                progress.files += files;
                let _ = on_progress.send(progress);
            });
            bytes += report.counted_bytes;
            files += last.into_inner().unwrap().1;
            if cancel.load(Ordering::SeqCst) {
                return None;
            }
            for group in &mut report.groups {
                group.folders.truncate(MAP_FOLDERS);
            }
            reports.push(report);
        }
        Some(reports)
    })
    .await
    .map_err(|e| SafaiError::Other(format!("storage map task join error: {e}")))?;

    let Some(reports) = reports else {
        return Ok(None);
    };
    let map = serde_json::json!({
        "savedAt": schedule::config::now_secs(),
        "drives": reports,
    });
    if let Some(file) = storage_map_file(&app) {
        let _ = crate::session::write_json(&file, &map);
    }
    Ok(Some(map))
}

/// The map from the last time it was measured, if any.
#[tauri::command]
pub fn last_storage_map(app: AppHandle) -> Option<serde_json::Value> {
    serde_json::from_slice(&std::fs::read(storage_map_file(&app)?).ok()?).ok()
}

fn storage_map_file(app: &AppHandle) -> Option<PathBuf> {
    use tauri::Manager;
    Some(app.path().app_data_dir().ok()?.join("storage-map.json"))
}
