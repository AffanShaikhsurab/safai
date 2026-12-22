//! App-managed state (implementation-plan.md §4).
//!
//! Holds the deletion allow-list, the shared cancellation flag, the last scan's
//! items keyed by `id` — so `preview_delete`/`delete` resolve `id → path`
//! server-side rather than trusting client-supplied paths — and the activity
//! gate that keeps interactive and scheduled work from colliding.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use safai_rules::{CleanupItem, ScanReport};

use crate::session::{self, SavedScan};

/// The single piece of state registered with `app.manage(...)`.
pub struct SafaiState {
    /// Known cleanup roots; deletions must resolve inside one of these.
    pub allowed_roots: Mutex<Vec<PathBuf>>,
    /// Shared cancellation flag checked by the running scan.
    pub cancel: Arc<AtomicBool>,
    /// The scan being cancelled should be thrown away, not shown.
    pub discard: AtomicBool,
    /// Last scan's items, keyed by their stable `id`.
    pub last_items: Mutex<HashMap<String, CleanupItem>>,
    /// The scan `last_items` came from, mirrored to `session_file`.
    last_scan: Mutex<Option<SavedScan>>,
    /// Where the last scan is saved. Unset until `restore_scan` runs.
    session_file: OnceLock<PathBuf>,

    /// A scan or deletion is executing right now (from either the UI or the
    /// scheduler).
    ///
    /// Both share one flag because both mutate `last_items`: two concurrent
    /// scans would leave the id→item map describing neither of them.
    busy: AtomicBool,
    /// The user is mid-flow in the Clean screens (scanning/results/cleaning).
    ///
    /// Separate from `busy` because a user sitting on the Results screen with a
    /// selection built up isn't running anything — but an automatic scan would
    /// still invalidate every id they've ticked, so automation stays out of the
    /// way until they're done.
    ui_engaged: AtomicBool,
}

impl SafaiState {
    /// Build fresh state, seeding `allowed_roots` from the rules crate's
    /// suggested default roots (user profile + known cache parents).
    pub fn new() -> Self {
        SafaiState {
            allowed_roots: Mutex::new(safai_rules::default_roots()),
            cancel: Arc::new(AtomicBool::new(false)),
            discard: AtomicBool::new(false),
            last_items: Mutex::new(HashMap::new()),
            last_scan: Mutex::new(None),
            session_file: OnceLock::new(),
            busy: AtomicBool::new(false),
            ui_engaged: AtomicBool::new(false),
        }
    }

    /// Adopt a finished scan: its items become the ones ids resolve against.
    pub fn remember_scan(&self, report: &ScanReport, allowed_roots: Vec<PathBuf>) {
        self.adopt(SavedScan::new(report.clone(), allowed_roots));
        self.save_scan();
    }

    /// Load the scan saved by an earlier run of the app, if there is one.
    pub fn restore_scan(&self, file: PathBuf) {
        if let Some(saved) = SavedScan::load(&file) {
            self.adopt(saved);
        }
        let _ = self.session_file.set(file);
    }

    /// Forget items that were removed from disk.
    pub fn forget_items(&self, removed: &HashSet<String>) {
        if removed.is_empty() {
            return;
        }
        self.last_items
            .lock()
            .unwrap()
            .retain(|id, _| !removed.contains(id));
        if let Some(saved) = self.last_scan.lock().unwrap().as_mut() {
            session::prune_report(&mut saved.report, removed);
        }
        self.save_scan();
    }

    pub fn last_scan(&self) -> Option<SavedScan> {
        self.last_scan.lock().unwrap().clone()
    }

    fn adopt(&self, saved: SavedScan) {
        *self.allowed_roots.lock().unwrap() = saved.allowed_roots.clone();
        *self.last_items.lock().unwrap() = saved
            .report
            .groups
            .iter()
            .flat_map(|group| &group.items)
            .map(|item| (item.id.clone(), item.clone()))
            .collect();
        *self.last_scan.lock().unwrap() = Some(saved);
    }

    /// Best effort: losing the file only means scanning again next time.
    fn save_scan(&self) {
        let saved = self.last_scan.lock().unwrap();
        if let (Some(file), Some(saved)) = (self.session_file.get(), saved.as_ref()) {
            let _ = session::write_json(file, saved);
        }
    }

    /// Is a scan or deletion running?
    pub fn is_busy(&self) -> bool {
        self.busy.load(Ordering::SeqCst)
    }

    /// Is the user mid-flow in the Clean screens?
    pub fn is_ui_engaged(&self) -> bool {
        self.ui_engaged.load(Ordering::SeqCst)
    }

    /// Mark (or clear) the user being mid-flow in the Clean screens.
    pub fn set_ui_engaged(&self, engaged: bool) {
        self.ui_engaged.store(engaged, Ordering::SeqCst);
    }

    /// Claim the activity slot, or `None` if something already holds it.
    ///
    /// The returned guard releases on drop, so an early return or a panic in a
    /// command handler can't leave the app permanently "busy".
    pub fn try_acquire(&self) -> Option<ActivityHold<'_>> {
        self.busy
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .ok()
            .map(|_| ActivityHold { state: self })
    }
}

impl Default for SafaiState {
    fn default() -> Self {
        Self::new()
    }
}

/// RAII guard for the activity slot. See [`SafaiState::try_acquire`].
pub struct ActivityHold<'a> {
    state: &'a SafaiState,
}

impl Drop for ActivityHold<'_> {
    fn drop(&mut self) {
        self.state.busy.store(false, Ordering::SeqCst);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use safai_rules::{Category, CategoryGroup, SafetyTier};

    fn report() -> ScanReport {
        let item = |id: &str, size_bytes| CleanupItem {
            id: id.into(),
            rule_id: "node-modules".into(),
            label: id.into(),
            category: Category::BuildArtifact,
            tier: SafetyTier::Safe,
            path: format!("C:/work/{id}"),
            size_bytes,
            regenerates: true,
            last_modified_secs: None,
            note: String::new(),
            selected_by_default: true,
            dev: None,
            git: None,
        };
        ScanReport {
            total_reclaimable_bytes: 30,
            groups: vec![CategoryGroup {
                category: Category::BuildArtifact,
                label: "Build".into(),
                total_bytes: 30,
                items: vec![item("a", 10), item("b", 20)],
            }],
            ..Default::default()
        }
    }

    #[test]
    fn a_scan_still_resolves_after_a_restart_minus_what_was_removed() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("app").join(session::FILE_NAME);
        let roots = vec![PathBuf::from("C:/work")];

        let first = SafaiState::new();
        first.restore_scan(file.clone());
        assert!(first.last_scan().is_none());
        first.remember_scan(&report(), roots.clone());
        first.forget_items(&HashSet::from(["a".to_string()]));

        let second = SafaiState::new();
        second.restore_scan(file);
        assert_eq!(*second.allowed_roots.lock().unwrap(), roots);
        let items = second.last_items.lock().unwrap();
        assert!(items.contains_key("b") && !items.contains_key("a"));
        assert_eq!(
            second.last_scan().unwrap().report.total_reclaimable_bytes,
            20
        );
    }

    #[test]
    fn a_damaged_file_is_ignored() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join(session::FILE_NAME);
        std::fs::write(&file, "{ not json").unwrap();
        let state = SafaiState::new();
        state.restore_scan(file);
        assert!(state.last_scan().is_none());
    }
}
