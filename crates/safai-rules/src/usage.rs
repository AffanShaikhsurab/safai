//! "What is filling my drive?" Every byte of a drive, by category.
//!
//! The cleanup scan only reports what it can remove. This answers the question
//! that comes first, and also names the things Safai will never delete
//! (photos, databases, virtual disks) so nothing large stays a mystery.

use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};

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

/// Account for every byte under `root`.
pub fn map_usage(root: &Path, cancel: &AtomicBool) -> UsageReport {
    type Totals = HashMap<(UsageKind, Arc<str>), u64>;
    let totals: Mutex<Totals> = Mutex::default();

    let initial = State {
        kind: UsageKind::Other,
        bucket: display_path(root).into(),
        depth: 0,
        in_repo: false,
    };
    let visit = |mut state: State, dir: &Path, entries: &[UsageEntry]| {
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

        let report = map_usage(r, &AtomicBool::new(false));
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
}
