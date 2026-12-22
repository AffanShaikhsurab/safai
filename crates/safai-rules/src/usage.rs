//! "What is filling my drive?" Every byte of a drive, by category.
//!
//! The cleanup scan only reports what it can remove. This answers the question
//! that comes first, and also names the things Safai will never delete
//! (photos, databases, virtual disks) so nothing large stays a mystery.

use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use safai_core::usage::{walk_usage, UsageEntry};
use serde::Serialize;

use crate::detect::display_path;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum UsageKind {
    Projects,
    Worktrees,
    Dependencies,
    BuildOutput,
    GitData,
    PackageCaches,
    AgentsAndEditors,
    Containers,
    Sdks,
    Browsers,
    Apps,
    AppData,
    Media,
    Personal,
    PhoneFiles,
    Temp,
    Windows,
    RecycleBin,
    Other,
}

impl UsageKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Projects => "Project source & data",
            Self::Worktrees => "Git worktrees",
            Self::Dependencies => "Project dependencies",
            Self::BuildOutput => "Build output",
            Self::GitData => "Git history",
            Self::PackageCaches => "Package caches & stores",
            Self::AgentsAndEditors => "Coding agents & editors",
            Self::Containers => "Containers & WSL disks",
            Self::Sdks => "SDKs & toolchains",
            Self::Browsers => "Browsers",
            Self::Apps => "Installed apps",
            Self::AppData => "Other app data",
            Self::Media => "Photos, videos & music",
            Self::Personal => "Documents & downloads",
            Self::PhoneFiles => "Phone firmware & backups",
            Self::Temp => "Temporary files",
            Self::Windows => "Windows",
            Self::RecycleBin => "Recycle Bin",
            Self::Other => "Other",
        }
    }

    /// May something more specific inside this folder claim its own category?
    fn is_open(self) -> bool {
        matches!(
            self,
            Self::Projects | Self::AppData | Self::Personal | Self::Other
        )
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageFolder {
    pub path: String,
    pub bytes: u64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageGroup {
    pub kind: UsageKind,
    pub label: &'static str,
    pub bytes: u64,
    /// Largest folders first.
    pub folders: Vec<UsageFolder>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageReport {
    pub root: String,
    pub counted_bytes: u64,
    pub groups: Vec<UsageGroup>,
    /// Folders that need administrator rights to read.
    pub unreadable_folders: u64,
}

/// How far a running map has got.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageProgress {
    pub bytes: u64,
    pub files: u64,
    /// A folder being read right now.
    pub current_path: String,
}

/// Least time between two progress reports.
const PROGRESS_INTERVAL: Duration = Duration::from_millis(120);

#[derive(Clone)]
struct State {
    kind: UsageKind,
    /// Folder the bytes are reported under.
    bucket: Arc<str>,
    depth: usize,
    in_repo: bool,
}

const AGENTS: &[&str] = &[
    ".claude",
    ".codex",
    ".cursor",
    ".gemini",
    ".kiro",
    ".trae",
    ".windsurf",
    ".codeium",
    ".vscode",
    ".nightshift",
    ".agents",
    ".paseo",
    ".serena",
    ".copilot",
    ".continue",
    ".factory",
    ".roo",
    ".cline",
    ".qwen",
    ".openclaw",
    "opencode",
    "kilo",
];
const EDITOR_DATA: &[&str] = &[
    "code",
    "cursor",
    "kiro",
    "kiro-cli",
    "trae",
    "windsurf",
    "vscodium",
    "jetbrains",
    "claude",
    "claude-data",
    "hermes",
];

/// The category a folder switches to, judged by its name and its parents'.
fn category_of(state: &State, path: &Path, name: &str) -> Option<UsageKind> {
    use UsageKind::*;
    let low = name.to_ascii_lowercase();
    let n = low.as_str();
    let ancestor = |up: usize| {
        path.ancestors()
            .nth(up)
            .and_then(Path::file_name)
            .map(|s| s.to_string_lossy().to_ascii_lowercase())
            .unwrap_or_default()
    };
    let parent = ancestor(1);

    if state.depth == 0 {
        match n {
            "windows"
            | "system volume information"
            | "recovery"
            | "$winreagent"
            | "perflogs"
            | "config.msi"
            | "$sysreset" => return Some(Windows),
            "program files" | "program files (x86)" | "programdata" | "xboxgames" => {
                return Some(Apps)
            }
            "$recycle.bin" => return Some(RecycleBin),
            _ => {}
        }
    }
    // Reached through ProgramData, so this has to beat the closed `Apps`.
    if matches!(
        n,
        "ampdevicesagent" | "mobilesync" | "iphone software updates"
    ) {
        return Some(PhoneFiles);
    }
    if !state.kind.is_open() {
        // Worktrees hide inside agents' own folders.
        let inside_agent = state.kind == AgentsAndEditors && parent == "worktrees";
        return inside_agent.then_some(Worktrees);
    }

    if parent == ".worktrees" || parent == "worktrees" || parent.ends_with("-worktrees") {
        return Some(Worktrees);
    }
    match n {
        "node_modules" | ".venv" | "venv" | "site-packages" => return Some(Dependencies),
        ".git" => return Some(GitData),
        "npm-cache" | ".npm" | "pnpm" | "pnpm-store" | ".pnpm-store" | "pnpm-cache" | "uv"
        | "pip" | "yarn" | ".gradle" | ".m2" | ".nuget" | ".cargo" | ".bun" | "ms-playwright"
        | "electron-builder" | "go-build" | ".cache" => return Some(PackageCaches),
        ".rustup" | ".shorebird" | "vcpkg" | "flutter" | ".dotnet" => return Some(Sdks),
        "sdk" if parent == "android" => return Some(Sdks),
        "mod" if parent == "pkg" => return Some(PackageCaches),
        "containers" if parent == "share" => return Some(Containers),
        "docker" | "wsl" if state.kind == AppData => return Some(Containers),
        _ if AGENTS.contains(&n) => return Some(AgentsAndEditors),
        _ => {}
    }
    if state.in_repo && matches!(n, "target" | ".next" | "dist" | "build" | ".turbo" | "out") {
        return Some(BuildOutput);
    }
    if state.kind == AppData {
        return match n {
            "temp" => Some(Temp),
            "programs" => Some(Apps),
            "chrome" | "edge" | "bravesoftware" | "mozilla" | "comet" => Some(Browsers),
            _ if EDITOR_DATA.contains(&n) && matches!(parent.as_str(), "local" | "roaming") => {
                Some(AgentsAndEditors)
            }
            _ => None,
        };
    }
    // Folders of the user profile itself (`C:\Users\<name>\…`).
    if ancestor(2) == "users" {
        return match n {
            "appdata" => Some(AppData),
            "pictures" | "videos" | "music" => Some(Media),
            "documents" | "downloads" | "desktop" | "onedrive" => Some(Personal),
            _ => None,
        };
    }
    None
}

/// The state a walk of the whole drive would have on reaching `root`, so that
/// mapping `C:\Users\me\Pictures` calls it the same thing as mapping `C:\`.
fn state_at(root: &Path) -> State {
    let bucket: Arc<str> = display_path(root).into();
    let mut state = State {
        kind: UsageKind::Other,
        bucket,
        depth: 0,
        in_repo: false,
    };
    let mut above: Vec<&Path> = root.ancestors().collect();
    above.reverse();
    for dir in above.into_iter().skip(1) {
        let name = dir.file_name().unwrap_or_default().to_string_lossy();
        if let Some(kind) = category_of(&state, dir, &name) {
            state.kind = kind;
        }
        // Names such as `Windows` only mean something directly on a drive.
        state.depth = 1;
        if dir != root && !state.in_repo && state.kind.is_open() && dir.join(".git").exists() {
            state.in_repo = true;
            state.kind = if dir.join(".git").is_dir() {
                UsageKind::Projects
            } else {
                UsageKind::Worktrees
            };
        }
    }
    state
}

/// Account for every byte under `root`.
pub fn map_usage(root: &Path, cancel: &AtomicBool) -> UsageReport {
    map_usage_with_progress(root, cancel, &|_| {})
}

/// [`map_usage`], reporting progress a few times a second. `on_progress` is
/// called from worker threads, one at a time.
///
/// Once `cancel` is set the walk stops within moments and the report holds
/// what was counted so far.
pub fn map_usage_with_progress(
    root: &Path,
    cancel: &AtomicBool,
    on_progress: &(dyn Fn(UsageProgress) + Sync),
) -> UsageReport {
    // The listing uses `\\?\` paths, which cannot be relative.
    let root = std::path::absolute(root).unwrap_or_else(|_| root.to_path_buf());
    map_from(&root, state_at(&root), cancel, on_progress)
}

fn map_from(
    root: &Path,
    initial: State,
    cancel: &AtomicBool,
    on_progress: &(dyn Fn(UsageProgress) + Sync),
) -> UsageReport {
    type Totals = HashMap<(UsageKind, Arc<str>), u64>;
    let totals: Mutex<Totals> = Mutex::default();
    let (bytes_seen, files_seen) = (AtomicU64::new(0), AtomicU64::new(0));
    let last_report = Mutex::new(Instant::now());

    let visit = |mut state: State, dir: &Path, entries: &[UsageEntry]| {
        let files = entries.iter().filter(|e| !e.is_dir).count() as u64;
        files_seen.fetch_add(files, Ordering::Relaxed);
        if let Ok(mut last) = last_report.try_lock() {
            if last.elapsed() >= PROGRESS_INTERVAL {
                *last = Instant::now();
                on_progress(UsageProgress {
                    bytes: bytes_seen.load(Ordering::Relaxed),
                    files: files_seen.load(Ordering::Relaxed),
                    current_path: display_path(dir),
                });
            }
        }
        if !state.in_repo && state.kind.is_open() {
            if let Some(git) = entries.iter().find(|e| e.name == ".git") {
                state.in_repo = true;
                state.kind = if git.is_dir {
                    UsageKind::Projects
                } else {
                    UsageKind::Worktrees
                };
                state.bucket = display_path(dir).into();
            }
        }
        state
    };
    let enter = |state: &State, child: &Path, name: &str| {
        let mut next = state.clone();
        next.depth += 1;
        match category_of(state, child, name) {
            Some(kind) => {
                next.kind = kind;
                next.bucket = display_path(child).into();
            }
            // Keep unnamed areas readable: one line per folder near the top.
            None if state.kind.is_open() && !state.in_repo && state.depth < 5 => {
                next.bucket = display_path(child).into();
            }
            None => {}
        }
        next
    };
    let add = |state: &State, _: &Path, bytes: u64| {
        bytes_seen.fetch_add(bytes, Ordering::Relaxed);
        *totals
            .lock()
            .unwrap()
            .entry((state.kind, state.bucket.clone()))
            .or_default() += bytes;
    };
    let unreadable_folders = walk_usage(root, initial, cancel, &visit, &enter, &add);

    let mut groups: HashMap<UsageKind, Vec<UsageFolder>> = HashMap::new();
    for ((kind, bucket), bytes) in totals.into_inner().unwrap() {
        groups.entry(kind).or_default().push(UsageFolder {
            path: bucket.to_string(),
            bytes,
        });
    }
    let mut groups: Vec<UsageGroup> = groups
        .into_iter()
        .map(|(kind, mut folders)| {
            folders.sort_by(|a, b| b.bytes.cmp(&a.bytes).then_with(|| a.path.cmp(&b.path)));
            UsageGroup {
                kind,
                label: kind.label(),
                bytes: folders.iter().map(|f| f.bytes).sum(),
                folders,
            }
        })
        .collect();
    groups.sort_by_key(|g| (std::cmp::Reverse(g.bytes), g.kind));
    UsageReport {
        root: display_path(root),
        counted_bytes: groups.iter().map(|g| g.bytes).sum(),
        groups,
        unreadable_folders,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn put(root: &Path, rel: &str) {
        let p = root.join(rel);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        // Big enough not to be stored inside the MFT record (0 allocated).
        fs::write(p, vec![7u8; 16 * 1024]).unwrap();
    }

    #[test]
    fn folders_land_in_the_right_category_and_nothing_is_lost() {
        let tmp = tempfile::tempdir().unwrap();
        let r = tmp.path();
        put(r, "code/app/.git/objects/pack");
        put(r, "code/app/src/main.rs");
        put(r, "code/app/target/x.exe");
        put(r, "code/app/node_modules/a/index.js");
        put(r, "code/app/.claude/worktrees/feat/node_modules/a.js");
        put(r, "x-worktrees/t1/a.txt");
        put(r, "tool/.pnpm-store/v11/f");
        put(r, "Users/me/Pictures/a.mov");
        put(r, "Users/me/AppData/Local/Temp/t");
        put(r, "ProgramData/Apple/AMPDevicesAgent/i.dmg");

        // As if the test folder were a drive: it really sits inside `Temp`.
        let drive = State {
            kind: UsageKind::Other,
            bucket: display_path(r).into(),
            depth: 0,
            in_repo: false,
        };
        let report = map_from(r, drive, &AtomicBool::new(false), &|_| {});
        let kinds: Vec<UsageKind> = report.groups.iter().map(|g| g.kind).collect();
        for want in [
            UsageKind::GitData,
            UsageKind::Projects,
            UsageKind::BuildOutput,
            UsageKind::Dependencies,
            UsageKind::Worktrees,
            UsageKind::PackageCaches,
            UsageKind::Media,
            UsageKind::Temp,
            UsageKind::PhoneFiles,
        ] {
            assert!(kinds.contains(&want), "missing {want:?} in {kinds:?}");
        }
        let worktrees = report
            .groups
            .iter()
            .find(|g| g.kind == UsageKind::Worktrees)
            .unwrap();
        assert_eq!(worktrees.folders.len(), 2);
        assert_eq!(report.counted_bytes, 10 * 16 * 1024);
    }

    #[test]
    fn a_folder_mapped_directly_keeps_its_category() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("app");
        put(&repo, ".git/HEAD");
        put(&repo, "src/a.rs");
        let kind = |p: &str| state_at(Path::new(p)).kind;
        #[cfg(windows)]
        {
            assert_eq!(kind(r"C:\Users\me\Pictures\2026"), UsageKind::Media);
            assert_eq!(kind(r"C:\Windows\System32"), UsageKind::Windows);
            assert_eq!(kind(r"D:\x\node_modules"), UsageKind::Dependencies);
            assert_eq!(kind(r"D:\backup\Windows"), UsageKind::Other);
        }
        assert_eq!(kind("/"), UsageKind::Other);

        // A cancelled map stops and still returns a report.
        let report = map_usage(&repo, &AtomicBool::new(true));
        assert_eq!(report.counted_bytes, 0);
    }
}
