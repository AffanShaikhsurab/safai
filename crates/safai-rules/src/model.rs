//! Shared domain data contracts (implementation-plan.md §3.1–§3.3).
//!
//! Field names and serde casing are **normative** — they are mirrored exactly
//! by the TypeScript definitions in `src/lib/types.ts` and are what crosses the
//! Tauri IPC boundary. Do not rename fields or change casing.

use serde::{Deserialize, Serialize};

// -------------------------------------------------------------------------
// §3.1 Domain enums
// -------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Category {
    PackageCache,  // uv, npm, gradle, bun, pub, cargo registry
    EditorStorage, // Cursor/VS Code workspaceStorage, globalStorage, bloated state.vscdb
    BuildArtifact, // node_modules, target, build, .next, dist, .dart_tool
    Temp,          // %LOCALAPPDATA%\Temp, etc.
    Model,         // LM Studio / downloaded model files
    Browser,       // playwright browsers, etc.
    Worktree,      // leftover git worktrees and duplicate clones
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SafetyTier {
    Safe,    // regenerates automatically; pre-selected by default (green)
    Review,  // regenerable but user should confirm (amber)
    Caution, // user data / not pure cache; never pre-selected (red)
}

// -------------------------------------------------------------------------
// §3.2 Findings
// -------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CleanupItem {
    pub id: String,      // stable, unique (e.g. hash of path)
    pub rule_id: String, // which rule produced it (e.g. "uv-cache")
    pub label: String,   // human label ("Python uv cache")
    pub category: Category,
    pub tier: SafetyTier,
    pub path: String, // normalized, forward-slash display path
    pub size_bytes: u64,
    pub regenerates: bool,
    pub last_modified_secs: Option<u64>, // unix secs; for staleness sorting
    pub note: String,                    // why it's safe / what happens if removed
    pub selected_by_default: bool,
    /// Present only for dev-project artifacts (`node_modules`, `target`, …):
    /// which project the folder belongs to and when that project was last
    /// worked on. `None` for every other finding.
    #[serde(default)]
    pub dev: Option<DevInfo>,
    /// Present only for removable git checkouts (see `crate::worktrees`).
    #[serde(default)]
    pub git: Option<GitInfo>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum CheckoutKind {
    /// A linked worktree: its branch lives on in the main repository.
    Worktree,
    /// A separate clone whose remote is also cloned elsewhere on this machine.
    Clone,
}

/// Facts about a git checkout offered for removal.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GitInfo {
    pub kind: CheckoutKind,
    /// Main checkout (worktrees) or remote without credentials (clones).
    pub repo: String,
    /// `None` when HEAD is detached.
    pub branch: Option<String>,
    /// The work landed on the remote's default branch (squash merges count).
    pub merged: bool,
    /// Every commit in HEAD is on a remote.
    pub pushed: bool,
    pub last_active_secs: Option<u64>,
}

/// A leftover checkout Safai refuses to remove, and why.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KeptCheckout {
    pub path: String,
    pub branch: Option<String>,
    pub reasons: Vec<String>,
}

/// Project context for a dev artifact (see `crate::dev`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DevInfo {
    /// The project's root folder (git root when there is one), display path.
    pub project_root: String,
    /// Folder name of the project root, for display.
    pub project_name: String,
    /// Best guess at what the project is ("React Native", "Flutter", "Rust"…).
    pub project_kind: String,
    /// Ecosystem this particular artifact belongs to ("Node.js", "Gradle"…).
    pub ecosystem: String,
    /// Unix seconds of the newest sign of work in the project (source files,
    /// git activity), ignoring the artifact folders themselves. `None` when it
    /// couldn't be determined — such projects are never auto-cleaned.
    pub last_active_secs: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CategoryGroup {
    pub category: Category,
    pub label: String,
    pub total_bytes: u64,
    pub items: Vec<CleanupItem>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScanReport {
    pub total_reclaimable_bytes: u64,
    pub groups: Vec<CategoryGroup>,
    pub scanned_roots: Vec<String>,
    pub warnings: Vec<String>,
    /// Worktrees and duplicate clones that still hold something unique.
    #[serde(default)]
    pub kept_checkouts: Vec<KeptCheckout>,
}

// -------------------------------------------------------------------------
// §3.3 Progress event (streamed via `Channel<ScanEvent>`)
// -------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize)]
#[serde(
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    tag = "event",
    content = "data"
)]
// `Found` carries a whole item; events are short-lived IPC payloads, so the
// size difference between variants doesn't matter.
#[allow(clippy::large_enum_variant)]
pub enum ScanEvent {
    Started {
        roots: Vec<String>,
    },
    Progress {
        current_path: String,
        found_bytes: u64,
        rules_checked: u32,
        rules_total: u32,
    },
    Found {
        item: CleanupItem,
    },
    Finished {
        total_reclaimable_bytes: u64,
        item_count: u32,
    },
}
