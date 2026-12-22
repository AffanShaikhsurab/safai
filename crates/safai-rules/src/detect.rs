//! Environment path expansion, dev-tool detection, and default scan roots.
//!
//! Windows-first, but all OS-specific knowledge is funnelled through the env
//! variables (`LOCALAPPDATA`, `APPDATA`, `USERPROFILE`) so bringing up
//! macOS/Linux later is a config change, not a rewrite. We deliberately avoid
//! pulling in the `dirs` crate — `std::env` is enough for our needs.

use std::path::{Component, Path, PathBuf};

/// Expand an env-templated path spec into a concrete, **existing** path.
///
/// Supported tokens (Windows style, case-insensitive on the token name):
///   * `%LOCALAPPDATA%` → env `LOCALAPPDATA`
///   * `%APPDATA%`      → env `APPDATA`
///   * `%USERPROFILE%`  → env `USERPROFILE`
///   * a leading `~`    → env `USERPROFILE`
///
/// Returns `None` when the referenced variable is missing/empty, when the spec
/// references an unknown `%VAR%`, or when the resolved path does not exist on
/// disk. The remainder of the spec (after the token) is appended, with both
/// `/` and `\` accepted as separators.
pub fn expand(spec: &str) -> Option<PathBuf> {
    let expanded = expand_str(spec)?;
    let path = PathBuf::from(expanded);
    if path.exists() {
        Some(path)
    } else {
        None
    }
}

/// Like [`expand`], but a spec ending in `*` matches every sibling with that
/// prefix (`…/iPhone-Temporary-Files*`). Only the last segment may be a glob.
pub fn expand_all(spec: &str) -> Vec<PathBuf> {
    let Some(stem) = spec.strip_suffix('*') else {
        return expand(spec).into_iter().collect();
    };
    let Some(pattern) = expand_str(stem).map(PathBuf::from) else {
        return Vec::new();
    };
    let (Some(parent), Some(prefix)) = (pattern.parent(), pattern.file_name()) else {
        return Vec::new();
    };
    let prefix = prefix.to_string_lossy().to_lowercase();
    let Ok(rd) = std::fs::read_dir(parent) else {
        return Vec::new();
    };
    let mut out: Vec<PathBuf> = rd
        .flatten()
        .filter(|e| {
            e.file_name()
                .to_string_lossy()
                .to_lowercase()
                .starts_with(&prefix)
        })
        .map(|e| e.path())
        .collect();
    out.sort();
    out
}

/// Textual expansion without the existence check (kept separate so tests can
/// assert the templating logic independently of the filesystem).
fn expand_str(spec: &str) -> Option<String> {
    // Leading `~` shorthand for the user profile.
    if let Some(rest) = spec.strip_prefix('~') {
        let home = env_nonempty("USERPROFILE")?;
        return Some(join_rest(&home, rest));
    }

    // `%VAR%\rest` form.
    if let Some(after) = spec.strip_prefix('%') {
        if let Some(end) = after.find('%') {
            let var = &after[..end];
            let rest = &after[end + 1..];
            let base = match var.to_ascii_uppercase().as_str() {
                "LOCALAPPDATA" => env_nonempty("LOCALAPPDATA")?,
                "APPDATA" => env_nonempty("APPDATA")?,
                "USERPROFILE" => env_nonempty("USERPROFILE")?,
                "PROGRAMDATA" => env_nonempty("PROGRAMDATA")?,
                _ => return None, // unknown variable
            };
            return Some(join_rest(&base, rest));
        }
        // A lone unterminated `%` — not a valid spec.
        return None;
    }

    // No token: return the spec verbatim.
    Some(spec.to_string())
}

/// Join `base` with the remainder of a spec, tolerating a leading `/` or `\`
/// separator and normalizing inner separators to the platform separator.
fn join_rest(base: &str, rest: &str) -> String {
    let is_sep = |c: char| c == '/' || c == '\\';
    let trimmed = rest.trim_start_matches(is_sep);
    if trimmed.is_empty() {
        return base.to_string();
    }
    let mut path = PathBuf::from(base);
    // Split on both separators so specs can use `/` uniformly.
    for segment in trimmed.split(is_sep) {
        if !segment.is_empty() {
            path.push(segment);
        }
    }
    path.to_string_lossy().into_owned()
}

fn env_nonempty(key: &str) -> Option<String> {
    match std::env::var(key) {
        Ok(v) if !v.is_empty() => Some(v),
        _ => None,
    }
}

// -------------------------------------------------------------------------
// Tool detection
// -------------------------------------------------------------------------

/// Return `true` when an executable named `exe` (or `exe.exe` / `exe.cmd`) is
/// found on any directory listed in the `PATH` environment variable.
pub fn tool_on_path(exe: &str) -> bool {
    let path_var = match std::env::var("PATH") {
        Ok(v) => v,
        Err(_) => return false,
    };

    // Candidate file names to probe for. On Windows the launcher is usually a
    // `.exe` or (for JS tooling) a `.cmd` shim; the bare name covers POSIX.
    let candidates = [exe.to_string(), format!("{exe}.exe"), format!("{exe}.cmd")];

    for dir in std::env::split_paths(&path_var) {
        for cand in &candidates {
            let full = dir.join(cand);
            if full.is_file() {
                return true;
            }
        }
    }
    false
}

/// Detect the dev tools Safai cares about for rule gating and UI chips.
///
/// Returns `(id, label, detected)` triples. The `id` matches the
/// `requires_tool` values used by the rule table in `rules.rs`.
pub fn detect_tools() -> Vec<(String, String, bool)> {
    // (id, label, list of executables that satisfy the tool).
    let specs: &[(&str, &str, &[&str])] = &[
        ("uv", "uv (Python)", &["uv"]),
        ("npm", "npm", &["npm"]),
        ("pnpm", "pnpm", &["pnpm"]),
        ("yarn", "Yarn", &["yarn"]),
        ("node", "Node.js", &["node"]),
        ("bun", "Bun", &["bun"]),
        ("gradle", "Gradle", &["gradle"]),
        ("cargo", "Cargo (Rust)", &["cargo"]),
        ("go", "Go", &["go"]),
        ("python", "Python", &["python", "python3"]),
        ("pip", "pip", &["pip", "pip3"]),
        ("dart", "Dart / Flutter", &["dart", "flutter"]),
        ("git", "Git", &["git"]),
    ];

    specs
        .iter()
        .map(|(id, label, exes)| {
            let detected = exes.iter().any(|e| tool_on_path(e));
            (id.to_string(), label.to_string(), detected)
        })
        .collect()
}

// -------------------------------------------------------------------------
// Default scan roots
// -------------------------------------------------------------------------

/// Suggested scan roots: the user profile plus any known cache parents that
/// currently exist on disk. Only existing directories are returned so callers
/// never have to filter.
pub fn default_roots() -> Vec<PathBuf> {
    let mut roots: Vec<PathBuf> = Vec::new();

    // The user profile is the primary root.
    if let Some(home) = env_nonempty("USERPROFILE") {
        let home = PathBuf::from(home);
        if home.exists() {
            roots.push(home);
        }
    }

    // Known cache parents worth surfacing directly.
    let cache_parents = ["%LOCALAPPDATA%", "%APPDATA%"];
    for spec in cache_parents {
        if let Some(p) = expand(spec) {
            if !roots.iter().any(|existing| existing == &p) {
                roots.push(p);
            }
        }
    }

    roots
}

/// Targeted roots for the pattern-rule discovery walk (hunting `node_modules`,
/// `target`, build dirs, …).
///
/// This is deliberately **not** the whole user profile + `AppData`: a recursive
/// walk of `AppData` (npm/pip/browser caches, Electron app storage) is enormous
/// and virtually never contains the project artifacts we want, which is what
/// made scans stall. Instead we return the handful of common places developers
/// keep code — only those that actually exist on disk, so callers never filter.
pub fn project_scan_roots() -> Vec<PathBuf> {
    let mut roots: Vec<PathBuf> = Vec::new();

    if let Some(home) = env_nonempty("USERPROFILE") {
        let home = PathBuf::from(home);
        // Common dev/project folder names directly under the user profile.
        // Windows paths are case-insensitive, so a single spelling suffices.
        const DEV_DIR_NAMES: &[&str] = &[
            "Desktop",
            "Documents",
            "Downloads",
            "source",
            "src",
            "code",
            "dev",
            "projects",
            "repos",
            "work",
            "git",
            "GitHub",
            "Development",
            "workspace",
        ];
        for name in DEV_DIR_NAMES {
            let p = home.join(name);
            if p.exists() && !roots.iter().any(|e| e == &p) {
                roots.push(p);
            }
        }
        // GitHub Desktop's default clone location.
        let gh = home.join("Documents").join("GitHub");
        if gh.exists() && !roots.iter().any(|e| e == &gh) {
            roots.push(gh);
        }
    }

    roots
}

/// Roots of every fixed local drive (`C:\`, `D:\`). Network, optical and
/// removable drives are left out. Empty on other platforms.
pub fn fixed_drive_roots() -> Vec<PathBuf> {
    #[cfg(windows)]
    {
        extern "system" {
            fn GetDriveTypeW(root: *const u16) -> u32;
        }
        const DRIVE_FIXED: u32 = 3;
        (b'A'..=b'Z')
            .map(|c| format!("{}:\\", c as char))
            .filter(|root| {
                let wide: Vec<u16> = root.encode_utf16().chain(Some(0)).collect();
                // SAFETY: `wide` is a NUL-terminated UTF-16 string.
                unsafe { GetDriveTypeW(wide.as_ptr()) == DRIVE_FIXED }
            })
            .map(PathBuf::from)
            .collect()
    }
    #[cfg(not(windows))]
    {
        Vec::new()
    }
}

/// Normalize a path for display: forward slashes, per §7.
pub fn display_path(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

/// Normalize a drive mount spec (`"c:"`, `"C:/"`, `"C:\\"`) to `"C:"`.
///
/// Returns `None` for anything that is not exactly one drive letter plus an
/// optional separator. Used by both the backend and the scan-scope validation,
/// so a client cannot smuggle in a UNC path or a relative folder as a "drive".
pub fn normalize_mount(mount: &str) -> Option<String> {
    let trimmed = mount.trim().trim_end_matches(['\\', '/']);
    let mut chars = trimmed.chars();
    let letter = chars.next()?;
    if !letter.is_ascii_alphabetic() {
        return None;
    }
    if chars.next() != Some(':') || chars.next().is_some() {
        return None;
    }
    Some(format!("{}:", letter.to_ascii_uppercase()))
}

/// The drive mount a path lives on (`"C:"`), or `None` for UNC/device paths.
///
/// Handles Windows verbatim prefixes (`\\?\C:\...`), which is what
/// `std::fs::canonicalize` returns. Without that arm, a canonicalized path
/// would be reported as `//?/C:` and fail every mount comparison.
pub fn mount_key(path: &Path) -> Option<String> {
    match path.components().next()? {
        Component::Prefix(prefix) => match prefix.kind() {
            std::path::Prefix::Disk(letter) | std::path::Prefix::VerbatimDisk(letter) => {
                Some(format!("{}:", (letter as char).to_ascii_uppercase()))
            }
            // UNC shares, device namespaces and verbatim UNC paths are not
            // local drive letters and are deliberately excluded from drive
            // scope.
            _ => None,
        },
        _ => None,
    }
}

/// Is `path` on one of `drives`? An empty `drives` list means "no filter".
pub fn path_is_on_drives(path: &Path, drives: &[String]) -> bool {
    drives.is_empty()
        || mount_key(path)
            .is_some_and(|mount| drives.iter().any(|d| d.eq_ignore_ascii_case(&mount)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Mutex, MutexGuard, OnceLock};

    /// Serialises the tests that mutate `USERPROFILE`.
    ///
    /// Environment variables are process-global, but Rust runs tests in parallel
    /// threads *within one process*. Three tests below each set `USERPROFILE` to
    /// a different value and then assert on the result, so without this lock
    /// they clobber each other and fail on an unlucky interleaving — roughly one
    /// run in eight, which is exactly the kind of flake that randomly fails CI
    /// on unrelated pull requests.
    fn env_lock() -> MutexGuard<'static, ()> {
        static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
        // A poisoned lock only means some other test panicked while holding it;
        // the env var is still ours to overwrite, so recover rather than cascade
        // one failure into three.
        match LOCK.get_or_init(|| Mutex::new(())).lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        }
    }

    /// Restores `USERPROFILE` on drop so these tests can't leak a fake home into
    /// any test that runs afterwards.
    struct HomeGuard {
        previous: Option<String>,
        _lock: MutexGuard<'static, ()>,
    }

    impl HomeGuard {
        fn set(value: &str) -> Self {
            let lock = env_lock();
            let previous = std::env::var("USERPROFILE").ok();
            std::env::set_var("USERPROFILE", value);
            HomeGuard {
                previous,
                _lock: lock,
            }
        }
    }

    impl Drop for HomeGuard {
        fn drop(&mut self) {
            match &self.previous {
                Some(v) => std::env::set_var("USERPROFILE", v),
                None => std::env::remove_var("USERPROFILE"),
            }
        }
    }

    #[test]
    fn expand_resolves_set_var() {
        // Set a variable and confirm the token resolves against it.
        let _home = HomeGuard::set("C:\\Users\\tester");
        // Use the internal textual expander to avoid depending on the path
        // actually existing on disk.
        let out = expand_str("%USERPROFILE%/.gradle/caches").expect("expands");
        let normalized = out.replace('\\', "/");
        assert!(
            normalized.ends_with("tester/.gradle/caches"),
            "unexpected expansion: {normalized}"
        );
    }

    #[test]
    fn expand_tilde_uses_userprofile() {
        let _home = HomeGuard::set("C:\\Users\\tilde");
        let out = expand_str("~/.bun/install/cache").expect("expands");
        let normalized = out.replace('\\', "/");
        assert!(
            normalized.ends_with("tilde/.bun/install/cache"),
            "unexpected expansion: {normalized}"
        );
    }

    #[test]
    fn expand_missing_var_returns_none() {
        std::env::remove_var("SAFAI_NOPE");
        // Unknown variable token yields None from the textual expander.
        assert!(expand_str("%SAFAI_NOPE%/x").is_none());
    }

    #[test]
    fn expand_nonexistent_path_returns_none() {
        let _home = HomeGuard::set("C:\\Users\\definitely-missing-xyz");
        // The full `expand` includes an existence check, so a bogus path is
        // rejected even though the variable is set.
        assert!(expand("%USERPROFILE%/this/does/not/exist/xyzzy").is_none());
    }

    #[test]
    fn mount_specs_normalize_to_a_single_letter() {
        assert_eq!(normalize_mount("c:").as_deref(), Some("C:"));
        assert_eq!(normalize_mount("D:/").as_deref(), Some("D:"));
        assert_eq!(normalize_mount(r"E:\").as_deref(), Some("E:"));
        assert_eq!(normalize_mount("C:\\Users"), None);
        assert_eq!(normalize_mount("CC:"), None);
        assert_eq!(normalize_mount("1:"), None);
    }

    #[cfg(windows)]
    #[test]
    fn mount_key_handles_verbatim_paths() {
        assert_eq!(mount_key(Path::new(r"C:\Users\a")), Some("C:".into()));
        assert_eq!(mount_key(Path::new(r"\\?\C:\Users\a")), Some("C:".into()));
        assert_eq!(mount_key(Path::new(r"\\server\share\x")), None);
    }

    #[test]
    fn an_empty_drive_filter_accepts_everything() {
        assert!(path_is_on_drives(Path::new("anything"), &[]));
    }
}
