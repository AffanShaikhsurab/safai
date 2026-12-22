//! The cleanup rule table (implementation-plan.md §5 WS2).
//!
//! A [`CleanupRule`] describes *where* to look and *how safe* removal is. Two
//! shapes of location are supported:
//!   * [`PathSpec`] — a fixed, env-expandable known path (a cache dir or file).
//!   * [`DirPattern`] — artifact directory *names* to discover via the pruned
//!     walk (`node_modules`, `target`, …).
//!
//! Rules never touch the filesystem themselves; `scan.rs` drives them.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use crate::detect::{display_path, expand_all, fixed_drive_roots};
use crate::model::{Category, SafetyTier};

/// A fixed known path, expressed with env tokens understood by
/// [`crate::detect::expand`] (e.g. `%LOCALAPPDATA%/uv/cache`).
#[derive(Debug, Clone, Copy)]
pub struct PathSpec {
    pub raw: &'static str,
}

impl PathSpec {
    pub const fn new(raw: &'static str) -> Self {
        PathSpec { raw }
    }
}

/// Artifact directory names to locate via `safai_core::walk_pruned`. When a
/// directory whose name matches one of `names` is found, it is reported and the
/// walker does not descend into it.
#[derive(Debug, Clone, Copy)]
pub struct DirPattern {
    pub names: &'static [&'static str],
}

/// A single cleanup rule.
#[derive(Debug, Clone)]
pub struct CleanupRule {
    pub id: &'static str,
    pub label: &'static str,
    pub category: Category,
    pub tier: SafetyTier,
    /// Fixed known locations (env-expandable). May be empty for pattern rules.
    pub locations: Vec<PathSpec>,
    /// Directory-name pattern discovered via the pruned walk. `None` for
    /// fixed-location rules.
    pub pattern: Option<DirPattern>,
    /// Whether the target regenerates automatically after deletion.
    pub regenerates: bool,
    /// Human explanation of why removal is safe / what regenerates.
    pub note: &'static str,
    /// Gate: only surface this rule when the named tool is on PATH.
    pub requires_tool: Option<&'static str>,
}

/// Every existing path a rule covers right now: its fixed locations plus, for
/// package managers, wherever the user moved the cache to.
pub fn rule_paths(rule: &CleanupRule) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = rule
        .locations
        .iter()
        .flat_map(|spec| expand_all(spec.raw))
        .collect();
    out.extend(relocated_caches(rule.id));
    // A cache that is a link lives somewhere else: deleting the link would free
    // nothing, and deleting its target would leave the tool with a dead link.
    out.retain(|p| std::fs::symlink_metadata(p).is_ok_and(|m| !m.file_type().is_symlink()));
    let mut seen = HashSet::new();
    out.retain(|p| seen.insert(display_path(p).to_lowercase()));
    out
}

/// Is `path` exactly one of the places rule `id` covers? This lets the delete
/// engine clean a rule's own location outside the usual roots (a store on
/// another drive, `ProgramData`) without opening those folders up in general.
pub fn is_rule_path(id: &str, path: &Path) -> bool {
    let want = display_path(path).trim_end_matches('/').to_lowercase();
    all_rules()
        .iter()
        .filter(|r| r.id == id)
        .flat_map(rule_paths)
        .any(|p| display_path(&p).to_lowercase() == want)
}

/// Value of `key` in the user's `~/.npmrc`.
fn npmrc_value(key: &str) -> Option<PathBuf> {
    let home = std::env::var_os("USERPROFILE")?;
    let text = std::fs::read_to_string(PathBuf::from(home).join(".npmrc")).ok()?;
    text.lines()
        .filter_map(|l| l.split_once('='))
        .find(|(k, _)| k.trim() == key)
        .map(|(_, v)| PathBuf::from(v.trim().trim_matches('"')))
}

/// Caches that aren't where the tool puts them by default. Developers move
/// these off a full C: drive, and safai then used to stop seeing them.
fn relocated_caches(id: &str) -> Vec<PathBuf> {
    let var = |name: &str| std::env::var_os(name).map(PathBuf::from);
    let candidates: Vec<Option<PathBuf>> = match id {
        "npm-cache" => vec![var("npm_config_cache"), npmrc_value("cache")],
        "uv-cache" => vec![var("UV_CACHE_DIR")],
        "pip-cache" => vec![var("PIP_CACHE_DIR")],
        "yarn-cache" => vec![var("YARN_CACHE_FOLDER")],
        "bun-cache" => vec![var("BUN_INSTALL_CACHE_DIR")],
        "playwright-browsers" => vec![var("PLAYWRIGHT_BROWSERS_PATH")],
        "gradle-caches" => vec![var("GRADLE_USER_HOME").map(|p| p.join("caches"))],
        "electron-cache" => vec![var("ELECTRON_CACHE"), var("ELECTRON_BUILDER_CACHE")],
        "pnpm-store" => {
            let mut stores = vec![
                var("npm_config_store_dir"),
                npmrc_value("store-dir"),
                var("XDG_DATA_HOME").map(|p| p.join("pnpm").join("store")),
            ];
            // pnpm makes one store per drive so that it can hard-link.
            stores.extend(
                fixed_drive_roots()
                    .into_iter()
                    .map(|d| Some(d.join(".pnpm-store"))),
            );
            stores
        }
        _ => Vec::new(),
    };
    // A cache is a folder with a name: ignore blank, relative and drive-root
    // values, so a stray setting can never point the cleaner at `D:\\`.
    candidates
        .into_iter()
        .flatten()
        .filter_map(cache_folder)
        .collect()
}

/// The real folder a cache setting points at, unless that is a profile or drive
/// root however it is spelled (`%USERPROFILE%\cache\..`).
fn cache_folder(setting: PathBuf) -> Option<PathBuf> {
    if !setting.is_absolute() || !setting.is_dir() {
        return None;
    }
    if std::fs::symlink_metadata(&setting).ok()?.is_symlink()
        || crate::dev::resolves_to_home_or_root(&setting)
    {
        return None;
    }
    let real = std::fs::canonicalize(&setting).ok()?;
    let text = real.to_string_lossy();
    if text.starts_with(r"\\?\UNC\") {
        return None; // a network share is somebody else's disk
    }
    Some(PathBuf::from(
        text.strip_prefix(r"\\?\").unwrap_or(&text).to_string(),
    ))
}

/// The full seed rule set. Order is roughly by category for stable output.
pub fn all_rules() -> Vec<CleanupRule> {
    vec![
        // ---------------------------------------------------------------
        // Package-manager caches (regenerate on next install).
        // ---------------------------------------------------------------
        CleanupRule {
            id: "uv-cache",
            label: "Python uv cache",
            category: Category::PackageCache,
            tier: SafetyTier::Safe,
            locations: vec![PathSpec::new("%LOCALAPPDATA%/uv/cache")],
            pattern: None,
            regenerates: true,
            note: "Cached wheels and source distributions downloaded by uv. \
                   Safe to remove; uv re-downloads packages on the next install.",
            requires_tool: Some("uv"),
        },
        CleanupRule {
            id: "npm-cache",
            label: "npm cache",
            category: Category::PackageCache,
            tier: SafetyTier::Safe,
            locations: vec![PathSpec::new("%LOCALAPPDATA%/npm-cache")],
            pattern: None,
            regenerates: true,
            note: "npm's package download cache. Safe to remove; npm rebuilds \
                   it automatically. Equivalent to `npm cache clean --force`.",
            requires_tool: Some("npm"),
        },
        CleanupRule {
            id: "gradle-caches",
            label: "Gradle caches",
            category: Category::PackageCache,
            tier: SafetyTier::Safe,
            locations: vec![PathSpec::new("%USERPROFILE%/.gradle/caches")],
            pattern: None,
            regenerates: true,
            note: "Downloaded dependencies and build caches for Gradle. Safe to \
                   remove; Gradle re-downloads and re-derives them on the next build.",
            requires_tool: Some("gradle"),
        },
        CleanupRule {
            id: "bun-cache",
            label: "Bun install cache",
            category: Category::PackageCache,
            tier: SafetyTier::Safe,
            locations: vec![PathSpec::new("%USERPROFILE%/.bun/install/cache")],
            pattern: None,
            regenerates: true,
            note: "Bun's global package install cache. Safe to remove; Bun \
                   re-populates it on the next install.",
            requires_tool: Some("bun"),
        },
        CleanupRule {
            id: "dart-pub-cache",
            label: "Dart pub cache",
            category: Category::PackageCache,
            tier: SafetyTier::Safe,
            locations: vec![
                PathSpec::new("%LOCALAPPDATA%/Pub/Cache"),
                PathSpec::new("%LOCALAPPDATA%/.dartServer"),
            ],
            pattern: None,
            regenerates: true,
            note: "Dart/Flutter package cache (Pub) and analysis-server scratch \
                   data. Safe to remove; pub re-fetches packages and the analyzer \
                   rebuilds its index on the next run.",
            requires_tool: Some("dart"),
        },
        CleanupRule {
            id: "pnpm-store",
            label: "pnpm content store",
            category: Category::PackageCache,
            tier: SafetyTier::Caution,
            locations: vec![
                PathSpec::new("%LOCALAPPDATA%/pnpm/store"),
                PathSpec::new("%USERPROFILE%/.local/share/pnpm/store"),
            ],
            pattern: None,
            regenerates: false,
            note: "pnpm's package store. Run `pnpm store prune` instead: it removes \
                   only what no project uses. Newer pnpm versions link every \
                   project's node_modules into this folder, so deleting it can \
                   break them all until each is reinstalled.",
            requires_tool: Some("pnpm"),
        },
        CleanupRule {
            id: "pnpm-metadata",
            label: "pnpm metadata cache",
            category: Category::PackageCache,
            tier: SafetyTier::Safe,
            locations: vec![PathSpec::new("%LOCALAPPDATA%/pnpm-cache")],
            pattern: None,
            regenerates: true,
            note: "Package metadata pnpm downloaded. Refetched when needed.",
            requires_tool: Some("pnpm"),
        },
        CleanupRule {
            id: "electron-cache",
            label: "Electron download cache",
            category: Category::PackageCache,
            tier: SafetyTier::Safe,
            locations: vec![
                PathSpec::new("%LOCALAPPDATA%/electron/Cache"),
                PathSpec::new("%LOCALAPPDATA%/electron-builder/Cache"),
            ],
            pattern: None,
            regenerates: true,
            note: "Electron binaries and packaging tools. Downloaded again by the \
                   next Electron install or build.",
            requires_tool: None,
        },
        CleanupRule {
            id: "yarn-cache",
            label: "Yarn cache",
            category: Category::PackageCache,
            tier: SafetyTier::Safe,
            locations: vec![PathSpec::new("%LOCALAPPDATA%/Yarn/Cache")],
            pattern: None,
            regenerates: true,
            note: "Yarn's global package cache. Safe to remove; Yarn rebuilds \
                   it on the next install.",
            requires_tool: Some("yarn"),
        },
        CleanupRule {
            id: "cargo-registry",
            label: "Cargo registry cache",
            category: Category::PackageCache,
            tier: SafetyTier::Safe,
            locations: vec![
                PathSpec::new("%USERPROFILE%/.cargo/registry/cache"),
                PathSpec::new("%USERPROFILE%/.cargo/registry/src"),
            ],
            pattern: None,
            regenerates: true,
            note: "Downloaded crate archives and unpacked sources for Cargo. \
                   Safe to remove; Cargo re-downloads crates on the next build.",
            requires_tool: Some("cargo"),
        },
        CleanupRule {
            id: "pip-cache",
            label: "pip download cache",
            category: Category::PackageCache,
            tier: SafetyTier::Safe,
            locations: vec![PathSpec::new("%LOCALAPPDATA%/pip/cache")],
            pattern: None,
            regenerates: true,
            note: "pip's wheel/download cache. Safe to remove; pip re-downloads \
                   packages when needed.",
            requires_tool: Some("pip"),
        },
        CleanupRule {
            id: "go-cache",
            label: "Go build & module cache",
            category: Category::PackageCache,
            tier: SafetyTier::Safe,
            locations: vec![
                PathSpec::new("%LOCALAPPDATA%/go-build"),
                PathSpec::new("%USERPROFILE%/go/pkg/mod/cache"),
            ],
            pattern: None,
            regenerates: true,
            note: "Go's compiled build cache and module download cache. Safe to \
                   remove; the toolchain rebuilds and re-downloads as needed.",
            requires_tool: Some("go"),
        },
        // ---------------------------------------------------------------
        // Browser binaries downloaded by tooling.
        // ---------------------------------------------------------------
        CleanupRule {
            id: "playwright-browsers",
            label: "Playwright browsers",
            category: Category::Browser,
            tier: SafetyTier::Safe,
            locations: vec![PathSpec::new("%LOCALAPPDATA%/ms-playwright")],
            pattern: None,
            regenerates: true,
            note: "Chromium/Firefox/WebKit builds downloaded by Playwright. \
                   Safe to remove; re-downloaded via `npx playwright install` \
                   when tests next need them.",
            requires_tool: None,
        },
        // ---------------------------------------------------------------
        // Temp.
        // ---------------------------------------------------------------
        CleanupRule {
            id: "windows-temp",
            label: "User temp files",
            category: Category::Temp,
            tier: SafetyTier::Safe,
            locations: vec![PathSpec::new("%LOCALAPPDATA%/Temp")],
            pattern: None,
            regenerates: true,
            note: "Per-user temporary files. Generally safe to remove; running \
                   programs recreate anything they still need. Files locked by a \
                   running process are skipped automatically.",
            requires_tool: None,
        },
        CleanupRule {
            id: "apple-device-temp",
            label: "iPhone update leftovers",
            category: Category::Temp,
            tier: SafetyTier::Review,
            locations: vec![
                PathSpec::new("%PROGRAMDATA%/Apple/AMPDevicesAgent/iPhone-Temporary-Files*"),
                PathSpec::new("%APPDATA%/Apple Computer/iTunes/iPhone Software Updates"),
            ],
            pattern: None,
            regenerates: true,
            note: "iOS firmware the Apple Devices app unpacked for an update or \
                   restore and never cleaned up, often 10 GB per attempt. Don't \
                   remove it while a phone is being updated.",
            requires_tool: None,
        },
        // ---------------------------------------------------------------
        // Coding agents.
        // ---------------------------------------------------------------
        CleanupRule {
            id: "agent-snapshots",
            label: "Agent undo snapshots",
            category: Category::EditorStorage,
            tier: SafetyTier::Review,
            locations: vec![
                PathSpec::new("%USERPROFILE%/.local/share/opencode/snapshot"),
                PathSpec::new("%USERPROFILE%/.local/share/kilo/snapshot"),
            ],
            pattern: None,
            regenerates: false,
            note: "Copies of your projects that coding agents keep to undo their \
                   edits. Your code is not affected, but undo stops working for \
                   past sessions.",
            requires_tool: None,
        },
        CleanupRule {
            id: "agent-transcripts",
            label: "Agent session transcripts",
            category: Category::EditorStorage,
            tier: SafetyTier::Caution,
            locations: vec![
                PathSpec::new("%USERPROFILE%/.claude/projects"),
                PathSpec::new("%USERPROFILE%/.codex/sessions"),
            ],
            pattern: None,
            regenerates: false,
            note: "Past Claude Code and Codex conversations. Removing them means \
                   those sessions can't be resumed or searched.",
            requires_tool: None,
        },
        // ---------------------------------------------------------------
        // Editor storage.
        // ---------------------------------------------------------------
        CleanupRule {
            id: "editor-state-vscdb",
            label: "Editor UI state database",
            category: Category::EditorStorage,
            tier: SafetyTier::Caution,
            locations: vec![
                // VS Code and common forks all keep a global `state.vscdb`.
                PathSpec::new("%APPDATA%/Code/User/globalStorage/state.vscdb"),
                PathSpec::new("%APPDATA%/Code/User/globalStorage/state.vscdb.backup"),
                PathSpec::new("%APPDATA%/Cursor/User/globalStorage/state.vscdb"),
                PathSpec::new("%APPDATA%/Cursor/User/globalStorage/state.vscdb.backup"),
                PathSpec::new("%APPDATA%/Windsurf/User/globalStorage/state.vscdb"),
                PathSpec::new("%APPDATA%/Windsurf/User/globalStorage/state.vscdb.backup"),
                PathSpec::new("%APPDATA%/Trae/User/globalStorage/state.vscdb"),
                PathSpec::new("%APPDATA%/Trae/User/globalStorage/state.vscdb.backup"),
                PathSpec::new("%APPDATA%/VSCodium/User/globalStorage/state.vscdb"),
                PathSpec::new("%APPDATA%/VSCodium/User/globalStorage/state.vscdb.backup"),
            ],
            pattern: None,
            regenerates: true,
            note: "A VS Code-family editor's global UI state store (recent \
                   files, view layout, some extension state). Removing it resets \
                   UI state but not your code. Contains user data, so it is \
                   never pre-selected.",
            requires_tool: None,
        },
        CleanupRule {
            id: "editor-extension-downloads",
            label: "Editor extension installers",
            category: Category::EditorStorage,
            tier: SafetyTier::Safe,
            locations: vec![
                PathSpec::new("%APPDATA%/Code/CachedExtensionVSIXs"),
                PathSpec::new("%APPDATA%/Cursor/CachedExtensionVSIXs"),
                PathSpec::new("%APPDATA%/Windsurf/CachedExtensionVSIXs"),
                PathSpec::new("%APPDATA%/Trae/CachedExtensionVSIXs"),
                PathSpec::new("%APPDATA%/Kiro/CachedExtensionVSIXs"),
                PathSpec::new("%APPDATA%/VSCodium/CachedExtensionVSIXs"),
            ],
            pattern: None,
            regenerates: true,
            note: "Installers of extensions that are already installed.",
            requires_tool: None,
        },
        CleanupRule {
            id: "editor-workspace-storage",
            label: "Editor workspace storage",
            category: Category::EditorStorage,
            tier: SafetyTier::Review,
            locations: vec![
                PathSpec::new("%APPDATA%/Code/User/workspaceStorage"),
                PathSpec::new("%APPDATA%/Cursor/User/workspaceStorage"),
                PathSpec::new("%APPDATA%/Windsurf/User/workspaceStorage"),
                PathSpec::new("%APPDATA%/Trae/User/workspaceStorage"),
                PathSpec::new("%APPDATA%/VSCodium/User/workspaceStorage"),
            ],
            pattern: None,
            regenerates: true,
            note: "Per-workspace cache for VS Code-family editors (indexes, \
                   panel layout, some extension caches). Regenerates as you \
                   reopen projects; review before removing since it clears \
                   per-project UI state.",
            requires_tool: None,
        },
        CleanupRule {
            id: "jetbrains-caches",
            label: "JetBrains IDE caches",
            category: Category::EditorStorage,
            tier: SafetyTier::Review,
            locations: vec![PathSpec::new("%LOCALAPPDATA%/JetBrains")],
            pattern: None,
            regenerates: true,
            note: "Caches and indexes for JetBrains IDEs (IntelliJ, PyCharm, \
                   etc.). Regenerated on next launch; review before removing.",
            requires_tool: None,
        },
        // ---------------------------------------------------------------
        // Downloaded models.
        // ---------------------------------------------------------------
        CleanupRule {
            id: "lmstudio-models",
            label: "LM Studio models",
            category: Category::Model,
            tier: SafetyTier::Caution,
            locations: vec![
                PathSpec::new("%USERPROFILE%/.lmstudio"),
                PathSpec::new("%USERPROFILE%/.cache/lm-studio"),
            ],
            pattern: None,
            regenerates: false,
            note: "Local LLM weights downloaded via LM Studio. These are large \
                   but must be re-downloaded (often many GB) if removed. Treated \
                   as user data and never pre-selected.",
            requires_tool: None,
        },
        CleanupRule {
            id: "huggingface-cache",
            label: "Hugging Face model cache",
            category: Category::Model,
            tier: SafetyTier::Caution,
            locations: vec![
                PathSpec::new("%USERPROFILE%/.cache/huggingface"),
                PathSpec::new("%USERPROFILE%/.cache/torch"),
            ],
            pattern: None,
            regenerates: false,
            note: "Model weights/datasets cached by Hugging Face / PyTorch. \
                   Large, but must be re-downloaded if removed. Treated as user \
                   data and never pre-selected.",
            requires_tool: None,
        },
        // Project build artifacts (node_modules, target, .gradle, …) are not
        // rules in this table: they are discovered across whole drives and
        // validated per ecosystem by `crate::dev`.
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_cache_setting_never_resolves_to_the_profile_or_a_link() {
        let home = PathBuf::from(
            std::env::var_os("USERPROFILE")
                .or_else(|| std::env::var_os("HOME"))
                .unwrap(),
        );
        let tmp = tempfile::tempdir().unwrap();
        let cache = tmp.path().join("cache");
        std::fs::create_dir(&cache).unwrap();
        assert!(cache_folder(cache.clone()).is_some());
        assert!(cache_folder(home.clone()).is_none());
        assert!(cache_folder(home.join(".")).is_none());
        let inside = std::fs::read_dir(&home)
            .unwrap()
            .flatten()
            .find(|e| e.file_type().is_ok_and(|t| t.is_dir()));
        if let Some(dir) = inside {
            assert!(cache_folder(dir.path().join("..")).is_none());
        }
        #[cfg(windows)]
        {
            let link = tmp.path().join("link");
            let made = std::process::Command::new("cmd")
                .args(["/C", "mklink", "/J"])
                .arg(&link)
                .arg(&home)
                .output()
                .unwrap();
            assert!(made.status.success());
            assert!(cache_folder(link).is_none());
        }
    }
}
