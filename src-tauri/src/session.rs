//! The last scan, kept on disk so its results still work after a restart.
//!
//! The UI only ever sends item *ids*; the backend resolves them against the
//! last scan. If that lived in memory alone, reopening the app would show
//! yesterday's findings while every cleanup of them failed as "not found".
//! Saving the report with the deletion scope it was made under fixes that.
//! Nothing here is trusted blindly: the engine re-checks every item against
//! the rules, the allowed roots and the disk before touching it.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use safai_rules::ScanReport;
use serde::{Deserialize, Serialize};

pub const FILE_NAME: &str = "last-scan.json";

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SavedScan {
    pub saved_at: u64,
    pub allowed_roots: Vec<PathBuf>,
    pub report: ScanReport,
}

impl SavedScan {
    pub fn new(report: ScanReport, allowed_roots: Vec<PathBuf>) -> Self {
        SavedScan {
            saved_at: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |d| d.as_secs()),
            allowed_roots,
            report,
        }
    }

    pub fn load(file: &Path) -> Option<Self> {
        serde_json::from_slice(&std::fs::read(file).ok()?).ok()
    }
}

/// Write JSON through a temporary file, so a crash can't leave half of it.
pub fn write_json<T: Serialize>(file: &Path, value: &T) -> std::io::Result<()> {
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = file.with_extension("json.tmp");
    std::fs::write(&tmp, serde_json::to_vec(value)?)?;
    std::fs::rename(&tmp, file)
}

/// Drop `removed` ids from a report and re-total it.
pub fn prune_report(report: &mut ScanReport, removed: &HashSet<String>) {
    if removed.is_empty() {
        return;
    }
    for group in &mut report.groups {
        group.items.retain(|item| !removed.contains(&item.id));
        group.total_bytes = group.items.iter().map(|i| i.size_bytes).sum();
    }
    report.groups.retain(|group| !group.items.is_empty());
    report.total_reclaimable_bytes = report.groups.iter().map(|g| g.total_bytes).sum();
}
