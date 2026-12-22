//! Leftover git worktrees and duplicate clones.
//!
//! Coding agents create a fresh checkout per task: `.claude/worktrees/…`,
//! `.cursor/worktrees/…`, `D:\my-worktrees\…`, or a plain `git clone`
//! into some random folder. Once the branch is merged nobody deletes the
//! folder, and each one carries its own `node_modules` and ignored files.
//!
//! A checkout is only ever offered for removal when we can **prove** nothing
//! would be lost ([`inspect`] returns no risks). "Can't tell" counts as a risk.
//! In particular:
//!
//! * uncommitted, untracked or hidden (`assume-unchanged`) edits are risks;
//! * *ignored* files are risks too, unless a tool regenerates them or the main
//!   checkout holds an identical copy. `git worktree remove` silently deletes
//!   those, which is how people lose their `.env`;
//! * a linked worktree's branch and stashes live in the main repository, so
//!   unpushed commits on a branch survive. Commits on a detached HEAD do not;
//! * a clone owns all of its refs, so everything in it must be on a remote.

use std::collections::{HashMap, HashSet};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};

use crate::detect::display_path;
use crate::dev;
use crate::model::{CheckoutKind, GitInfo, KeptCheckout};

pub const WORKTREE_RULE_ID: &str = "git-worktree";
pub const CLONE_RULE_ID: &str = "git-duplicate-clone";

/// A checkout touched more recently than this is treated as in use.
pub const MIN_IDLE_SECS: u64 = 24 * 60 * 60;

/// Ignored files compared against the main checkout before giving up (and
/// treating them as unique).
const IGNORED_FILE_BUDGET: usize = 20_000;
/// While scanning, files up to this size are compared byte for byte and larger
/// ones by size plus their first and last [`SAMPLE_BYTES`]. Before a delete,
/// every byte is compared ([`Compare::Full`]).
const FULL_COMPARE_BYTES: u64 = 1024 * 1024;
const SAMPLE_BYTES: u64 = 64 * 1024;

/// How closely ignored files are compared with the main checkout's copy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Compare {
    Sampled,
    Full,
}

// ---------------------------------------------------------------------------
// Discovery
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CheckoutType {
    /// `.git` is a folder: a normal clone (or `git init`).
    Clone,
    /// `.git` is a file pointing at `<repo>/.git/worktrees/<name>`.
    Linked { admin: PathBuf },
    /// A linked worktree whose repository metadata no longer exists.
    Orphan,
}

#[derive(Debug, Clone)]
pub struct Checkout {
    pub path: PathBuf,
    pub kind: CheckoutType,
}

/// Classify the folder holding a `.git` entry. `None` for submodules (they
/// belong to their parent checkout) and for anything that isn't a repository.
pub fn classify(path: &Path) -> Option<Checkout> {
    let dot_git = path.join(".git");
    let md = std::fs::symlink_metadata(&dot_git).ok()?;
    let kind = if md.is_dir() {
        if !dot_git.join("HEAD").is_file() {
            return None;
        }
        CheckoutType::Clone
    } else {
        let text = std::fs::read_to_string(&dot_git).ok()?;
        let target = PathBuf::from(text.trim().strip_prefix("gitdir:")?.trim());
        let admin = if target.is_absolute() {
            target
        } else {
            path.join(target)
        };
        if admin.parent()?.file_name()?.to_str()? != "worktrees" {
            return None;
        }
        if admin.join("HEAD").is_file() {
            CheckoutType::Linked { admin }
        } else {
            CheckoutType::Orphan
        }
    };
    Some(Checkout {
        path: path.to_path_buf(),
        kind,
    })
}

/// Existing worktrees registered with the clone at `repo`, wherever they live.
/// This is how checkouts in places the walk never visits are still found.
fn registered_worktrees(repo: &Path) -> Vec<PathBuf> {
    let Ok(rd) = std::fs::read_dir(repo.join(".git").join("worktrees")) else {
        return Vec::new();
    };
    rd.flatten()
        .filter_map(|e| {
            let text = std::fs::read_to_string(e.path().join("gitdir")).ok()?;
            let raw = PathBuf::from(text.trim());
            let dot_git = if raw.is_absolute() {
                raw
            } else {
                e.path().join(raw)
            };
            let wt = dot_git.parent()?.to_path_buf();
            wt.join(".git").exists().then_some(wt)
        })
        .collect()
}

fn path_key(path: &Path) -> String {
    let canon = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    display_path(&canon)
        .trim_start_matches("//?/")
        .trim_end_matches('/')
        .to_lowercase()
}

/// Turn the folders the drive walk found a `.git` in into checkouts, adding
/// every registered worktree the walk itself could not reach, as long as it is
/// inside `scope`: a scan of one folder must not offer folders elsewhere.
pub fn collect(git_dirs: &[PathBuf], scope: &[PathBuf], cancel: &AtomicBool) -> Vec<Checkout> {
    let scope: Vec<String> = scope.iter().map(|r| path_key(r)).collect();
    let in_scope = |key: &str| {
        scope.iter().any(|root| {
            key.strip_prefix(root.as_str())
                .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
        })
    };
    let mut seen: HashSet<String> = HashSet::new();
    let mut out: Vec<Checkout> = Vec::new();
    let mut queue: Vec<PathBuf> = git_dirs.to_vec();
    while let Some(path) = queue.pop() {
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        let key = path_key(&path);
        if !in_scope(&key) || !seen.insert(key) {
            continue;
        }
        let Some(checkout) = classify(&path) else {
            continue;
        };
        if checkout.kind == CheckoutType::Clone {
            queue.extend(registered_worktrees(&path));
        }
        out.push(checkout);
    }
    out.sort_by(|a, b| a.path.cmp(&b.path));
    out
}

// ---------------------------------------------------------------------------
// git plumbing
// ---------------------------------------------------------------------------

/// Settings a parent process (a git hook, an agent) may have left behind that
/// make git ignore the folder it is pointed at.
const GIT_OVERRIDES: &[&str] = &[
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_INDEX_FILE",
    "GIT_COMMON_DIR",
    "GIT_OBJECT_DIRECTORY",
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    "GIT_NAMESPACE",
];

/// `git -C dir`, silent, never prompting, and judging that folder only.
pub fn git_command(dir: &Path) -> Command {
    let mut cmd = Command::new("git");
    // Never take locks or refresh the index: a scan must not disturb an agent
    // working in the same repository.
    cmd.arg("--no-optional-locks")
        .arg("-C")
        .arg(dir)
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(Stdio::null())
        .stderr(Stdio::null());
    for name in GIT_OVERRIDES {
        cmd.env_remove(name);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    cmd
}

/// stdout of a successful git call; `None` on any failure.
pub(crate) fn git(dir: &Path, args: &[&str]) -> Option<String> {
    let out = git_command(dir).args(args).output().ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

fn git_count(dir: &Path, args: &[&str]) -> Option<u64> {
    git(dir, args)?.trim().parse().ok()
}

/// Remote URLs of the repository at `dir`.
fn remote_urls(dir: &Path) -> Vec<String> {
    git(dir, &["config", "--get-regexp", r"^remote\..*\.url$"])
        .unwrap_or_default()
        .lines()
        .filter_map(|l| l.split_once(' ').map(|(_, url)| url.trim().to_string()))
        .collect()
}

/// Is this URL another machine? A remote that is just a folder on this disk is
/// no backup.
fn is_network_url(url: &str) -> bool {
    if let Some((scheme, _)) = url.split_once("://") {
        return !scheme.eq_ignore_ascii_case("file");
    }
    // scp style `git@host:owner/repo`, but not `C:\repo`.
    match url.split_once(':') {
        Some((host, _)) => host.len() > 1 && !host.contains(['/', '\\']),
        None => false,
    }
}

/// `https://github.com/o/r.git` and `git@github.com:o/r` compare equal.
fn normalize_url(url: &str) -> String {
    let u = url.trim().to_lowercase();
    let u = u.split_once("://").map_or(u.as_str(), |(_, rest)| rest);
    let u = u.rsplit_once('@').map_or(u, |(_, rest)| rest);
    u.trim_end_matches('/')
        .trim_end_matches(".git")
        .replace(':', "/")
}

// ---------------------------------------------------------------------------
// Would anything be lost?
// ---------------------------------------------------------------------------

/// Ignored files and folders that tools recreate on their own.
fn is_regenerable(path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
        return false;
    };
    let low = name.to_ascii_lowercase();
    const FOLDERS: &[&str] = &["node_modules", "__pycache__", ".vite", ".cache"];
    // Ordinary words: only build output when a project sits right beside them.
    const PROJECT_FOLDERS: &[&str] = &["dist", "dist-electron", "coverage"];
    const FILES: &[&str] = &[
        ".ds_store",
        "thumbs.db",
        ".eslintcache",
        "next-env.d.ts",
        // Crash logs of the package managers. Any other log may be a result.
        "npm-debug.log",
        "yarn-debug.log",
        "yarn-error.log",
        "pnpm-debug.log",
        "lerna-debug.log",
    ];
    const EXTENSIONS: &[&str] = &["pyc", "tsbuildinfo"];
    if std::fs::symlink_metadata(path).is_ok_and(|m| m.is_dir()) {
        if FOLDERS.contains(&low.as_str()) {
            return true;
        }
        let parent = path.parent();
        if PROJECT_FOLDERS.contains(&low.as_str())
            && parent.is_some_and(|p| dev::has_any(p, dev::PROJECT_MANIFESTS))
        {
            return true;
        }
        // Hook launchers that husky and vite-plus write on install.
        let parent = parent.and_then(Path::file_name);
        if low == "_" && parent.is_some_and(|p| p == ".husky" || p == ".vite-hooks") {
            return true;
        }
        // Generic names (`build`, `target`, `.env`) need their marker files.
        return dev::validate(path).is_some();
    }
    FILES.contains(&low.as_str())
        || path
            .extension()
            .and_then(|x| x.to_str())
            .is_some_and(|x| EXTENSIONS.contains(&x.to_ascii_lowercase().as_str()))
}

fn read_range(path: &Path, from: u64, len: u64) -> Option<Vec<u8>> {
    let mut f = std::fs::File::open(path).ok()?;
    f.seek(SeekFrom::Start(from)).ok()?;
    let mut buf = Vec::new();
    f.take(len).read_to_end(&mut buf).ok()?;
    Some(buf)
}

fn same_bytes(a: &Path, b: &Path) -> Option<bool> {
    let (mut a, mut b) = (std::fs::File::open(a).ok()?, std::fs::File::open(b).ok()?);
    let (mut x, mut y) = (Vec::new(), Vec::new());
    loop {
        x.clear();
        y.clear();
        a.by_ref()
            .take(FULL_COMPARE_BYTES)
            .read_to_end(&mut x)
            .ok()?;
        b.by_ref()
            .take(FULL_COMPARE_BYTES)
            .read_to_end(&mut y)
            .ok()?;
        if x != y {
            return Some(false);
        }
        if x.is_empty() {
            return Some(true);
        }
    }
}

/// Do two files hold the same data?
pub fn same_content(a: &Path, b: &Path, compare: Compare) -> bool {
    let (Ok(ma), Ok(mb)) = (std::fs::metadata(a), std::fs::metadata(b)) else {
        return false;
    };
    let len = ma.len();
    if !mb.is_file() || len != mb.len() {
        return false;
    }
    let same = |from, n| match (read_range(a, from, n), read_range(b, from, n)) {
        (Some(x), Some(y)) => x == y,
        _ => false,
    };
    if compare == Compare::Full || len <= FULL_COMPARE_BYTES {
        same_bytes(a, b) == Some(true)
    } else {
        same(0, SAMPLE_BYTES) && same(len - SAMPLE_BYTES, SAMPLE_BYTES)
    }
}

/// A file, and where the main checkout would have its copy.
type Candidate = (PathBuf, Option<PathBuf>);

/// List the files under `path` (a file or folder) that no tool regenerates,
/// each with its counterpart below `main`. `None` for "too many to verify".
fn list_files(path: PathBuf, main: Option<PathBuf>, out: &mut Vec<Candidate>) -> Option<()> {
    match std::fs::symlink_metadata(&path) {
        Ok(md) if md.file_type().is_symlink() => return Some(()), // holds no data of its own
        Ok(md) if md.is_dir() => {}
        Ok(_) => {
            out.push((path, main));
            return Some(());
        }
        Err(_) => {
            out.push((path, None));
            return Some(());
        }
    }
    // `std` here, not the fast reader: an unreadable folder must not look empty.
    let Ok(rd) = std::fs::read_dir(&path) else {
        out.push((path, None));
        return Some(());
    };
    for entry in rd {
        let entry = entry.ok()?;
        if out.len() > IGNORED_FILE_BUDGET {
            return None;
        }
        let child = entry.path();
        if is_regenerable(&child) {
            continue;
        }
        let counterpart = main.as_ref().map(|m| m.join(entry.file_name()));
        list_files(child, counterpart, out)?;
    }
    Some(())
}

fn plural(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

/// Parsed `git status`: changed + untracked count, and ignored paths.
fn read_status(dir: &Path) -> Option<(usize, usize, Vec<String>)> {
    let raw = git(
        dir,
        &[
            "status",
            "--porcelain=v1",
            "-z",
            "--ignored=traditional",
            "--untracked-files=normal",
            "--ignore-submodules=none",
        ],
    )?;
    let (mut changed, mut untracked, mut ignored) = (0, 0, Vec::new());
    let mut fields = raw.split('\0').filter(|s| !s.is_empty());
    while let Some(f) = fields.next() {
        let (code, path) = f.split_at_checked(3)?;
        match &code[..2] {
            "!!" => ignored.push(path.trim_end_matches('/').to_string()),
            "??" => untracked += 1,
            c => {
                changed += 1;
                if c.contains(['R', 'C']) {
                    fields.next(); // the rename's original path
                }
            }
        }
    }
    Some((changed, untracked, ignored))
}

/// Ignored files that exist nowhere else, relative to `dir`. `None` when
/// that couldn't be established.
pub fn unique_ignored(dir: &Path) -> Option<Vec<PathBuf>> {
    let (_, _, ignored) = read_status(dir)?;
    unique_among(dir, ignored, None, Compare::Sampled)
}

fn unique_among(
    dir: &Path,
    ignored: Vec<String>,
    main: Option<&Path>,
    compare: Compare,
) -> Option<Vec<PathBuf>> {
    use rayon::prelude::*;

    let mut files = Vec::new();
    for rel in ignored {
        let path = dir.join(&rel);
        if is_regenerable(&path) {
            continue;
        }
        list_files(path, main.map(|m| m.join(&rel)), &mut files)?;
    }
    // Reading both copies is what takes the time, so do it side by side: one
    // checkout with thousands of ignored files used to hold up a whole scan.
    Some(
        files
            .into_par_iter()
            .filter(|(file, copy)| {
                !copy
                    .as_ref()
                    .is_some_and(|copy| same_content(file, copy, compare))
            })
            .map(|(p, _)| p.strip_prefix(dir).map(Path::to_path_buf).unwrap_or(p))
            .collect(),
    )
}

/// Everything in the working files of `dir` that a delete would destroy.
/// `allow_ignored` leaves ignored files to the caller (offload keeps them).
fn working_tree_risks(
    dir: &Path,
    main: Option<&Path>,
    allow_ignored: bool,
    compare: Compare,
) -> Vec<String> {
    let Some((changed, untracked, ignored)) = read_status(dir) else {
        return vec!["git could not read this checkout".into()];
    };
    let mut risks = Vec::new();
    if changed > 0 {
        risks.push(plural(changed, "uncommitted change", "uncommitted changes"));
    }
    if untracked > 0 {
        risks.push(plural(untracked, "untracked path", "untracked paths"));
    }
    // Files hidden from `git status` on purpose may still hold edits. `S` is
    // also how sparse checkouts mark absent files, so only existing ones count.
    match git(dir, &["ls-files", "-v", "-z"]) {
        Some(list) => {
            let hidden = list
                .split('\0')
                .filter_map(|l| l.split_at_checked(2))
                .filter(|(tag, path)| {
                    let t = tag.as_bytes()[0];
                    t.is_ascii_lowercase() || (t == b'S' && dir.join(path).exists())
                })
                .count();
            if hidden > 0 {
                risks.push(format!("{hidden} files are hidden from git status"));
            }
        }
        None => risks.push("git could not list this checkout's files".into()),
    }
    if !allow_ignored {
        match unique_among(dir, ignored, main, compare) {
            Some(files) if files.is_empty() => {}
            Some(files) => {
                let sample: Vec<String> = files.iter().take(3).map(|p| display_path(p)).collect();
                risks.push(format!(
                    "{} only here: {}{}",
                    plural(files.len(), "ignored file exists", "ignored files exist"),
                    sample.join(", "),
                    if files.len() > 3 { ", …" } else { "" }
                ));
            }
            None => risks.push("too many ignored files to verify".into()),
        }
    }
    risks
}

/// Paths of initialised submodules, or `None` if git can't say.
pub fn submodules(dir: &Path) -> Option<Vec<PathBuf>> {
    if !dir.join(".gitmodules").exists() {
        return Some(Vec::new());
    }
    let text = git(dir, &["submodule", "status", "--recursive"])?;
    Some(
        text.lines()
            .filter(|l| !l.starts_with('-'))
            .filter_map(|l| {
                let (_, rest) = l.get(1..)?.split_once(' ')?;
                let rel = rest.rsplit_once(" (").map_or(rest, |(p, _)| p);
                Some(dir.join(rel))
            })
            .collect(),
    )
}

const IN_PROGRESS: &[&str] = &[
    "rebase-merge",
    "rebase-apply",
    "MERGE_HEAD",
    "CHERRY_PICK_HEAD",
    "REVERT_HEAD",
    "BISECT_LOG",
];

/// Commits reachable from `revs` that `excluded` does not contain.
fn commit_risk(dir: &Path, revs: &[&str], excluded: &[&str], what: &str) -> Option<String> {
    let mut args = vec!["rev-list", "--count"];
    args.extend(revs);
    args.push("--not");
    args.extend(excluded);
    match git_count(dir, &args) {
        Some(0) => None,
        Some(n) => Some(format!("{n} {what}")),
        None => Some("git could not check for unpushed commits".into()),
    }
}

/// Everything a full removal of `checkout` would lose. Empty = safe.
pub fn risks(checkout: &Checkout, allow_ignored: bool, compare: Compare) -> Vec<String> {
    let dir = checkout.path.as_path();
    let mut out = Vec::new();
    let (git_dir, main) = match &checkout.kind {
        CheckoutType::Orphan => {
            return vec!["its repository is gone, so its contents can't be verified".into()]
        }
        CheckoutType::Linked { admin } => {
            if admin.join("locked").exists() {
                out.push("locked by the tool that created it".into());
            }
            // Branches and stashes live in the main repo and survive.
            out.extend(commit_risk(
                dir,
                &["HEAD"],
                &["--branches", "--tags", "--remotes"],
                "commits on a detached HEAD that no branch holds",
            ));
            (admin.clone(), main_checkout(admin))
        }
        CheckoutType::Clone => {
            let urls = remote_urls(dir);
            if !urls.iter().any(|u| is_network_url(u)) {
                out.push("has no online remote".into());
            }
            out.extend(commit_risk(
                dir,
                &["HEAD", "--branches", "--tags"],
                &["--remotes"],
                "commits not on any remote",
            ));
            if git(dir, &["rev-parse", "--verify", "-q", "refs/stash"]).is_some() {
                out.push("has stashed changes".into());
            }
            let attached = registered_worktrees(dir).len();
            if attached > 0 {
                out.push(format!(
                    "{} it",
                    plural(attached, "worktree depends on", "worktrees depend on")
                ));
            }
            (dir.join(".git"), None)
        }
    };
    if IN_PROGRESS.iter().any(|f| git_dir.join(f).exists()) {
        out.push("a merge or rebase is in progress".into());
    }
    out.extend(working_tree_risks(
        dir,
        main.as_deref(),
        allow_ignored,
        compare,
    ));

    match submodules(dir) {
        Some(subs) => {
            for sub in subs {
                let rel = sub.strip_prefix(dir).unwrap_or(&sub).to_path_buf();
                let counterpart = main.as_ref().map(|m| m.join(&rel));
                let mut found = working_tree_risks(&sub, counterpart.as_deref(), false, compare);
                found.extend(commit_risk(
                    &sub,
                    &["HEAD", "--branches", "--tags"],
                    &["--remotes"],
                    "commits not on any remote",
                ));
                if git(&sub, &["rev-parse", "--verify", "-q", "refs/stash"]).is_some() {
                    found.push("has stashed changes".into());
                }
                out.extend(
                    found
                        .into_iter()
                        .map(|r| format!("submodule {}: {r}", display_path(&rel))),
                );
            }
        }
        None => out.push("git could not read its submodules".into()),
    }
    out
}

/// The main checkout for a linked worktree's admin folder
/// (`<repo>/.git/worktrees/<name>`); `None` for bare repositories.
fn main_checkout(admin: &Path) -> Option<PathBuf> {
    let common = admin.parent()?.parent()?;
    (common.file_name()? == ".git").then(|| common.parent().map(Path::to_path_buf))?
}

// ---------------------------------------------------------------------------
// Merged / pushed / last used
// ---------------------------------------------------------------------------

/// Has HEAD's work landed on the remote's default branch? Handles squash and
/// rebase merges by trial-merging HEAD: if that changes nothing, it landed.
fn is_merged(dir: &Path) -> bool {
    let base = git(
        dir,
        &["symbolic-ref", "-q", "--short", "refs/remotes/origin/HEAD"],
    )
    .map(|s| s.trim().to_string())
    .or_else(|| {
        ["origin/main", "origin/master"]
            .into_iter()
            .find(|r| git(dir, &["rev-parse", "--verify", "-q", r]).is_some())
            .map(str::to_string)
    });
    let Some(base) = base else { return false };
    if git(dir, &["merge-base", "--is-ancestor", "HEAD", &base]).is_some() {
        return true;
    }
    let Some(tree) = git(dir, &["rev-parse", &format!("{base}^{{tree}}")]) else {
        return false;
    };
    let Some(objects) = git(
        dir,
        &[
            "rev-parse",
            "--path-format=absolute",
            "--git-path",
            "objects",
        ],
    ) else {
        return false;
    };
    // `merge-tree` writes objects. Send them to a throwaway folder so that
    // scanning never adds anything to the user's repository.
    let scratch = std::env::temp_dir().join(format!(
        "safai-merge-{}-{}",
        std::process::id(),
        crate::scan::stable_id(&display_path(dir))
    ));
    if std::fs::create_dir_all(&scratch).is_err() {
        return false;
    }
    let out = git_command(dir)
        .env("GIT_OBJECT_DIRECTORY", &scratch)
        .env("GIT_ALTERNATE_OBJECT_DIRECTORIES", objects.trim())
        .args(["merge-tree", "--write-tree", &base, "HEAD"])
        .output();
    let _ = std::fs::remove_dir_all(&scratch);
    out.is_ok_and(|o| {
        o.status.success() && String::from_utf8_lossy(&o.stdout).trim() == tree.trim()
    })
}

fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Facts about a checkout for display and for the automation policy.
/// `merged` is left for the caller to fill in.
fn describe(checkout: &Checkout) -> GitInfo {
    let dir = checkout.path.as_path();
    let branch = git(dir, &["symbolic-ref", "-q", "--short", "HEAD"]).map(|s| s.trim().to_string());
    let (kind, repo) = match &checkout.kind {
        CheckoutType::Linked { admin } => (
            CheckoutKind::Worktree,
            main_checkout(admin).map(|p| display_path(&p)),
        ),
        CheckoutType::Orphan => (CheckoutKind::Worktree, None),
        CheckoutType::Clone => (
            CheckoutKind::Clone,
            // Strip credentials: this ends up in reports and logs.
            remote_urls(dir).first().map(|u| normalize_url(u)),
        ),
    };
    GitInfo {
        kind,
        repo: repo.unwrap_or_default(),
        branch,
        merged: false,
        pushed: git_count(dir, &["rev-list", "--count", "HEAD", "--not", "--remotes"]) == Some(0),
        last_active_secs: dev::last_active_secs(dir, now_secs()),
    }
}

// ---------------------------------------------------------------------------
// Scan + deletion entry points
// ---------------------------------------------------------------------------

/// A checkout and the verdict on it.
#[derive(Debug, Clone)]
pub struct Inspected {
    pub checkout: Checkout,
    pub info: GitInfo,
    /// Why it must stay. Empty = removable.
    pub risks: Vec<String>,
}

impl Inspected {
    pub fn kept(&self) -> KeptCheckout {
        KeptCheckout {
            path: display_path(&self.checkout.path),
            branch: self.info.branch.clone(),
            reasons: self.risks.clone(),
        }
    }
}

fn idle_risk(info: &GitInfo, now: u64) -> Option<String> {
    match info.last_active_secs {
        Some(t) if now.saturating_sub(t) >= MIN_IDLE_SECS => None,
        Some(_) => Some("used in the last 24 hours".into()),
        None => Some("could not tell when it was last used".into()),
    }
}

/// Judge every linked worktree, and every clone that shares its remote with
/// another clone on this machine. A repository's only clone is a project, not
/// a leftover, so those are not reported (see the offload command instead).
/// Once `cancel` is set, checkouts not judged yet are left out.
pub fn inspect_all(checkouts: &[Checkout], cancel: &AtomicBool) -> Vec<Inspected> {
    use rayon::prelude::*;

    let clones: Vec<(&Checkout, String)> = checkouts
        .par_iter()
        .filter(|c| c.kind == CheckoutType::Clone && !cancel.load(Ordering::Relaxed))
        .filter_map(|c| {
            let url = remote_urls(&c.path).into_iter().next()?;
            Some((c, normalize_url(&url)))
        })
        .collect();
    let mut per_url: HashMap<&str, usize> = HashMap::new();
    for (_, url) in &clones {
        *per_url.entry(url).or_default() += 1;
    }

    let candidates: Vec<(&Checkout, Option<&str>)> = checkouts
        .iter()
        .filter(|c| c.kind != CheckoutType::Clone)
        .map(|c| (c, None))
        .chain(
            clones
                .iter()
                .filter(|(_, url)| per_url[url.as_str()] > 1)
                .map(|(c, url)| (*c, Some(url.as_str()))),
        )
        .collect();

    let now = now_secs();
    let mut judged: Vec<(Inspected, Option<&str>)> = candidates
        .into_par_iter()
        .filter(|_| !cancel.load(Ordering::Relaxed))
        .map(|(c, url)| {
            let mut info = describe(c);
            let mut risks = risks(c, false, Compare::Sampled);
            risks.extend(idle_risk(&info, now));
            // Only a removable checkout is shown with these, and the trial
            // merge is the slowest check of all.
            if risks.is_empty() {
                info.merged = is_merged(&c.path);
            }
            let inspected = Inspected {
                checkout: c.clone(),
                info,
                risks,
            };
            (inspected, url)
        })
        .collect();

    // Always leave one clone per remote: if every copy is removable, keep the
    // most recently used one.
    for url in per_url.keys() {
        let mut same: Vec<&mut Inspected> = judged
            .iter_mut()
            .filter(|(_, u)| u.as_ref() == Some(url))
            .map(|(i, _)| i)
            .collect();
        if !same.is_empty() && same.iter().all(|i| i.risks.is_empty()) {
            if let Some(newest) = same.iter_mut().max_by_key(|i| i.info.last_active_secs) {
                newest
                    .risks
                    .push("the most recently used clone of this repository".into());
            }
        }
    }
    judged.into_iter().map(|(i, _)| i).collect()
}

/// Re-check one checkout. Use [`Compare::Full`] immediately before removal.
pub fn revalidate(path: &Path, compare: Compare) -> Result<Checkout, String> {
    if dev::resolves_to_home_or_root(path) {
        return Err("refusing to remove a profile or drive root".into());
    }
    if std::env::current_dir().is_ok_and(|cwd| path_key(&cwd).starts_with(&path_key(path))) {
        return Err("Safai is running from inside this folder".into());
    }
    let checkout = classify(path).ok_or("no longer a git checkout")?;
    let mut found = risks(&checkout, false, compare);
    found.extend(match dev::last_active_secs(path, now_secs()) {
        Some(t) if now_secs().saturating_sub(t) >= MIN_IDLE_SECS => None,
        _ => Some("used in the last 24 hours".to_string()),
    });
    if found.is_empty() {
        Ok(checkout)
    } else {
        Err(found.join("; "))
    }
}

/// Judge a checkout again after it was renamed out of everyone's reach, which
/// closes the gap between the last check and the delete.
///
/// `had_submodules`: git finds a linked worktree's submodules by their old
/// location, so only the checkout itself can be read after the rename. Judge
/// such a worktree with [`Compare::Full`] before renaming it.
pub fn risks_after_rename(
    checkout: &Checkout,
    allow_ignored: bool,
    had_submodules: bool,
) -> Vec<String> {
    if !had_submodules || checkout.kind == CheckoutType::Clone {
        return risks(checkout, allow_ignored, Compare::Full);
    }
    let args = ["status", "--porcelain=v1", "--ignore-submodules=all"];
    match git(&checkout.path, &args) {
        Some(s) if s.is_empty() => Vec::new(),
        Some(_) => vec!["changed while it was being checked".into()],
        None => vec!["git could not read this checkout".into()],
    }
}

/// The linked worktree that `repo` has on record at `path`, even when the
/// folder itself is gone.
pub fn recorded_worktree(repo: &Path, path: &Path) -> Option<Checkout> {
    // One folder can be spelled several ways (short names, links), so compare
    // where the paths lead. The checkout may be gone; its parent is not.
    let real = |checkout: &Path| {
        let parent = std::fs::canonicalize(checkout.parent()?).ok()?;
        Some(display_path(&parent.join(checkout.file_name()?)).to_lowercase())
    };
    let want = real(path)?;
    std::fs::read_dir(repo.join(".git").join("worktrees"))
        .ok()?
        .flatten()
        .find(|e| {
            std::fs::read_to_string(e.path().join("gitdir"))
                .is_ok_and(|t| Path::new(t.trim()).parent().and_then(real).as_ref() == Some(&want))
        })
        .map(|e| Checkout {
            path: path.to_path_buf(),
            kind: CheckoutType::Linked { admin: e.path() },
        })
}

/// Drop a removed worktree's record from its repository. Best effort: git
/// prunes stale records by itself eventually.
pub fn forget(checkout: &Checkout) {
    if let CheckoutType::Linked { admin } = &checkout.kind {
        if let Some(common) = admin.parent().and_then(Path::parent) {
            let _ = git_command(common)
                .args(["worktree", "remove", "--force"])
                .arg(&checkout.path)
                .output();
        }
    }
}

/// Agent tools keep worktrees inside hidden folders the project walk skips.
/// Given a hidden folder, return the worktree folder(s) inside it. Links are
/// left out: their target is walked at its own place.
pub fn hidden_worktree_dirs(hidden: &Path) -> Vec<PathBuf> {
    let real_dir = |p: &Path| std::fs::symlink_metadata(p).is_ok_and(|m| m.is_dir());
    if hidden.file_name().is_some_and(|n| n == ".worktrees") {
        return vec![hidden.to_path_buf()];
    }
    let data = hidden.join("data");
    let mut out = vec![hidden.join("worktrees")];
    if real_dir(&data) {
        out.push(data.join("worktrees"));
    }
    out.retain(|p| real_dir(p));
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn unique_ignored_vs(dir: &Path, main: &Path) -> Option<Vec<PathBuf>> {
        let (_, _, ignored) = read_status(dir)?;
        unique_among(dir, ignored, Some(main), Compare::Sampled)
    }

    #[test]
    fn deleting_compares_large_files_in_full() {
        let tmp = tempfile::tempdir().unwrap();
        let (a, b) = (tmp.path().join("a"), tmp.path().join("b"));
        let mut data = vec![7u8; 3 << 20];
        fs::write(&a, &data).unwrap();
        fs::write(&b, &data).unwrap();
        assert!(same_content(&a, &b, Compare::Full));
        data[3 << 19] = 8;
        fs::write(&b, &data).unwrap();
        assert!(same_content(&a, &b, Compare::Sampled));
        assert!(!same_content(&a, &b, Compare::Full));
    }

    struct Lab {
        _tmp: tempfile::TempDir,
        root: PathBuf,
        repo: PathBuf,
    }

    fn run(dir: &Path, args: &[&str]) {
        let out = Command::new("git")
            .arg("-C")
            .arg(dir)
            .args([
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@example.com",
                "-c",
                "commit.gpgsign=false",
                "-c",
                "core.autocrlf=false",
            ])
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    /// A repo with one commit, a (fake) pushed `origin/main`, and `.env`,
    /// `node_modules`, `data` ignored.
    fn lab() -> Lab {
        let tmp = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(tmp.path()).unwrap();
        let root = PathBuf::from(display_path(&root).trim_start_matches("//?/"));
        let repo = root.join("repo");
        fs::create_dir_all(&repo).unwrap();
        run(&repo, &["init", "-q", "-b", "main"]);
        fs::write(repo.join(".gitignore"), ".env\nnode_modules\ndata\n").unwrap();
        fs::write(repo.join("a.txt"), "one\n").unwrap();
        run(&repo, &["add", "."]);
        run(&repo, &["commit", "-qm", "one"]);
        run(
            &repo,
            &["remote", "add", "origin", "https://example.invalid/o/r.git"],
        );
        run(&repo, &["update-ref", "refs/remotes/origin/main", "HEAD"]);
        Lab {
            _tmp: tmp,
            root,
            repo,
        }
    }

    fn worktree(lab: &Lab, name: &str, args: &[&str]) -> Checkout {
        let path = lab.root.join(name);
        let p = path.to_string_lossy().into_owned();
        let mut all = vec!["worktree", "add", "-q"];
        all.extend(args);
        all.push(&p);
        run(&lab.repo, &all);
        classify(&path).unwrap()
    }

    #[test]
    fn clean_worktree_has_no_risks_and_is_found_through_its_repo() {
        let lab = lab();
        let wt = worktree(&lab, "wt", &["-b", "feat"]);
        assert!(matches!(wt.kind, CheckoutType::Linked { .. }));
        assert_eq!(risks(&wt, false, Compare::Full), Vec::<String>::new());
        // Only the main repo was walked; the worktree comes from its registry.
        let go = AtomicBool::new(false);
        let repos = std::slice::from_ref(&lab.repo);
        let all = collect(repos, std::slice::from_ref(&lab.root), &go);
        assert_eq!(all.len(), 2);
        // Scanning only the repository must not offer a folder outside it.
        let only_repo = collect(repos, repos, &go);
        assert_eq!(only_repo.len(), 1);
        assert_eq!(only_repo[0].path, lab.repo);
        let stop = AtomicBool::new(true);
        assert!(inspect_all(&all, &stop).is_empty());
    }

    #[test]
    fn uncommitted_untracked_and_locked_are_risks() {
        let lab = lab();
        let wt = worktree(&lab, "wt", &["-b", "feat"]);
        fs::write(wt.path.join("a.txt"), "changed\n").unwrap();
        fs::write(wt.path.join("new.txt"), "new").unwrap();
        run(&lab.repo, &["worktree", "lock", &wt.path.to_string_lossy()]);
        let r = risks(&wt, false, Compare::Full).join("|");
        assert!(r.contains("1 uncommitted change"), "{r}");
        assert!(r.contains("1 untracked path"), "{r}");
        assert!(r.contains("locked"), "{r}");
    }

    #[test]
    fn hidden_edits_are_a_risk() {
        let lab = lab();
        let wt = worktree(&lab, "wt", &["-b", "feat"]);
        run(&wt.path, &["update-index", "--assume-unchanged", "a.txt"]);
        fs::write(wt.path.join("a.txt"), "secret edit\n").unwrap();
        assert!(risks(&wt, false, Compare::Full)
            .join("|")
            .contains("hidden from git"));
    }

    #[test]
    fn ignored_files_only_count_when_they_are_unique() {
        let lab = lab();
        let wt = worktree(&lab, "wt", &["-b", "feat"]);
        fs::create_dir_all(wt.path.join("node_modules/x")).unwrap();
        fs::write(wt.path.join("node_modules/x/i.js"), "x").unwrap();
        fs::create_dir_all(wt.path.join("data")).unwrap();
        fs::write(wt.path.join("data/run.json"), "same").unwrap();
        fs::write(wt.path.join(".env"), "KEY=worktree").unwrap();

        // Nothing in the main checkout yet: both are unique.
        let found = unique_ignored_vs(&wt.path, &lab.repo).unwrap();
        assert_eq!(found.len(), 2);

        // Same size, different content is still unique.
        fs::create_dir_all(lab.repo.join("data")).unwrap();
        fs::write(lab.repo.join("data/run.json"), "same").unwrap();
        fs::write(lab.repo.join(".env"), "KEY=mainmain").unwrap();
        assert_eq!(
            unique_ignored_vs(&wt.path, &lab.repo).unwrap(),
            vec![PathBuf::from(".env")]
        );
        fs::write(lab.repo.join(".env"), "KEY=worktree").unwrap();
        assert!(risks(&wt, false, Compare::Full).is_empty());
    }

    #[test]
    fn branch_commits_survive_but_detached_ones_do_not() {
        let lab = lab();
        let on_branch = worktree(&lab, "wt1", &["-b", "feat"]);
        fs::write(on_branch.path.join("b.txt"), "b").unwrap();
        run(&on_branch.path, &["add", "."]);
        run(&on_branch.path, &["commit", "-qm", "b"]);
        assert!(risks(&on_branch, false, Compare::Full).is_empty());
        let info = describe(&on_branch);
        assert!(!info.pushed && !is_merged(&on_branch.path));

        let detached = worktree(&lab, "wt2", &["--detach"]);
        fs::write(detached.path.join("c.txt"), "c").unwrap();
        run(&detached.path, &["add", "."]);
        run(&detached.path, &["commit", "-qm", "c"]);
        assert!(risks(&detached, false, Compare::Full)
            .join("|")
            .contains("detached HEAD"));
    }

    #[test]
    fn squash_merge_is_recognised() {
        let lab = lab();
        let wt = worktree(&lab, "wt", &["-b", "feat"]);
        fs::write(wt.path.join("b.txt"), "b").unwrap();
        run(&wt.path, &["add", "."]);
        run(&wt.path, &["commit", "-qm", "b"]);
        assert!(!is_merged(&wt.path));
        // The same change lands on main as a different commit.
        fs::write(lab.repo.join("b.txt"), "b").unwrap();
        fs::write(lab.repo.join("other.txt"), "o").unwrap();
        run(&lab.repo, &["add", "."]);
        run(&lab.repo, &["commit", "-qm", "squashed"]);
        run(
            &lab.repo,
            &["update-ref", "refs/remotes/origin/main", "HEAD"],
        );
        assert!(is_merged(&wt.path));
    }

    #[test]
    fn clone_with_unpushed_work_stash_or_local_remote_is_a_risk() {
        let lab = lab();
        let me = classify(&lab.repo).unwrap();
        assert_eq!(risks(&me, false, Compare::Full), Vec::<String>::new());

        // An unpushed commit on a branch that isn't checked out.
        run(&lab.repo, &["switch", "-qc", "side"]);
        fs::write(lab.repo.join("s.txt"), "s").unwrap();
        run(&lab.repo, &["add", "."]);
        run(&lab.repo, &["commit", "-qm", "s"]);
        run(&lab.repo, &["switch", "-q", "main"]);
        assert!(risks(&me, false, Compare::Full)
            .join("|")
            .contains("not on any remote"));
        run(&lab.repo, &["branch", "-qD", "side"]);

        fs::write(lab.repo.join("a.txt"), "stash me\n").unwrap();
        run(&lab.repo, &["stash", "-q"]);
        assert!(risks(&me, false, Compare::Full)
            .join("|")
            .contains("stashed"));
        run(&lab.repo, &["stash", "drop", "-q"]);

        run(&lab.repo, &["remote", "set-url", "origin", "C:/backup/r"]);
        assert!(risks(&me, false, Compare::Full)
            .join("|")
            .contains("no online remote"));
    }

    #[test]
    fn clone_with_attached_worktrees_is_kept() {
        let lab = lab();
        worktree(&lab, "wt", &["-b", "feat"]);
        let r = risks(&classify(&lab.repo).unwrap(), false, Compare::Full).join("|");
        assert!(r.contains("1 worktree depends on it"), "{r}");
    }

    #[test]
    fn orphan_and_recent_checkouts_are_refused() {
        let lab = lab();
        let wt = worktree(&lab, "wt", &["-b", "feat"]);
        assert!(revalidate(&wt.path, Compare::Full)
            .unwrap_err()
            .contains("24 hours"));
        fs::remove_dir_all(lab.repo.join(".git/worktrees")).unwrap();
        let orphan = classify(&wt.path).unwrap();
        assert_eq!(orphan.kind, CheckoutType::Orphan);
        assert!(!risks(&orphan, false, Compare::Full).is_empty());
    }

    #[test]
    fn forget_drops_the_record_of_a_deleted_worktree() {
        let lab = lab();
        let wt = worktree(&lab, "wt", &["-b", "feat"]);
        fs::remove_dir_all(&wt.path).unwrap();
        forget(&wt);
        assert!(!lab.repo.join(".git/worktrees/wt").exists());
        assert!(git(&lab.repo, &["rev-parse", "--verify", "-q", "feat"]).is_some());
    }

    #[cfg(windows)]
    #[test]
    fn record_is_found_when_the_path_is_spelled_differently() {
        let lab = lab();
        let wt = worktree(&lab, "wt", &["-b", "feat"]);
        let alias = lab.root.join("alias");
        let link = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(alias.to_string_lossy().replace('/', "\\"))
            .arg(
                wt.path
                    .parent()
                    .unwrap()
                    .to_string_lossy()
                    .replace('/', "\\"),
            )
            .output()
            .unwrap();
        assert!(link.status.success());
        fs::remove_dir_all(&wt.path).unwrap();

        let found = recorded_worktree(&lab.repo, &alias.join("wt")).expect("record");
        forget(&found);
        assert!(!lab.repo.join(".git/worktrees/wt").exists());
        assert!(recorded_worktree(&lab.repo, &alias.join("other")).is_none());
    }

    #[test]
    fn one_clone_per_remote_always_stays() {
        let lab = lab();
        let copy = lab.root.join("copy");
        fs::create_dir_all(&copy).unwrap();
        run(
            &lab.root,
            &["clone", "-q", &lab.repo.to_string_lossy(), "copy"],
        );
        run(
            &copy,
            &["remote", "set-url", "origin", "git@example.invalid:o/r"],
        );
        let go = AtomicBool::new(false);
        let all = collect(
            &[lab.repo.clone(), copy],
            std::slice::from_ref(&lab.root),
            &go,
        );
        let judged = inspect_all(&all, &go);
        assert_eq!(judged.len(), 2, "same remote in two URL styles");
        assert!(judged.iter().any(|i| !i.risks.is_empty()));
    }

    #[test]
    fn results_that_look_like_build_output_are_unique() {
        let lab = lab();
        fs::write(lab.repo.join(".gitignore"), "*.log\ndist\nout/\n").unwrap();
        run(&lab.repo, &["commit", "-qam", "ignore"]);
        let wt = worktree(&lab, "wt", &["-b", "feat"]);
        fs::write(wt.path.join("experiment.log"), "42").unwrap();
        fs::write(wt.path.join("npm-debug.log"), "x").unwrap();
        fs::write(wt.path.join("dist"), "a file, not a folder").unwrap();
        // A `dist` folder with no project beside it is just a folder.
        fs::create_dir_all(wt.path.join("out/dist")).unwrap();
        fs::write(wt.path.join("out/dist/result.bin"), "r").unwrap();
        let mut found = unique_ignored(&wt.path).unwrap();
        found.sort();
        assert_eq!(
            found,
            ["dist", "experiment.log", "out/dist/result.bin"].map(PathBuf::from)
        );
    }

    #[test]
    fn a_submodule_commit_held_only_by_a_tag_is_a_risk() {
        let lab = lab();
        run(
            &lab.repo,
            &[
                "-c",
                "protocol.file.allow=always",
                "submodule",
                "add",
                "-q",
                &lab.repo.to_string_lossy(),
                "sub",
            ],
        );
        run(&lab.repo, &["commit", "-qm", "sub"]);
        run(
            &lab.repo,
            &["update-ref", "refs/remotes/origin/main", "HEAD"],
        );
        let me = classify(&lab.repo).unwrap();
        assert_eq!(risks(&me, false, Compare::Full), Vec::<String>::new());

        let sub = lab.repo.join("sub");
        run(&sub, &["commit", "-q", "--allow-empty", "-m", "only here"]);
        run(&sub, &["tag", "keep-me"]);
        run(&sub, &["reset", "-q", "--hard", "HEAD~1"]);
        let r = risks(&me, false, Compare::Full).join("|");
        assert!(
            r.contains("submodule sub: 1 commits not on any remote"),
            "{r}"
        );
    }

    /// A git hook exports `GIT_DIR`; obeying it would judge the wrong repo.
    #[test]
    fn inherited_git_settings_are_dropped() {
        let cmd = git_command(Path::new("."));
        for name in GIT_OVERRIDES {
            assert!(
                cmd.get_envs().any(|(k, v)| k == *name && v.is_none()),
                "{name}"
            );
        }
    }

    #[cfg(windows)]
    #[test]
    fn a_linked_worktree_folder_is_not_entered() {
        let tmp = tempfile::tempdir().unwrap();
        let real = tmp.path().join("projects");
        let hidden = tmp.path().join(".claude");
        fs::create_dir_all(&real).unwrap();
        fs::create_dir_all(&hidden).unwrap();
        let ok = Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(hidden.join("worktrees"))
            .arg(&real)
            .output()
            .unwrap();
        assert!(ok.status.success());
        assert!(hidden_worktree_dirs(&hidden).is_empty());
        fs::create_dir_all(hidden.join("data/worktrees")).unwrap();
        assert_eq!(hidden_worktree_dirs(&hidden).len(), 1);
    }

    #[test]
    fn url_helpers() {
        assert_eq!(
            normalize_url("https://user:tok@github.com/O/R.git"),
            normalize_url("git@github.com:o/r")
        );
        assert!(is_network_url("git@github.com:o/r"));
        assert!(!is_network_url("C:/x/r"));
        assert!(!is_network_url("file:///x/r"));
        assert!(!is_network_url("../r"));
    }
}
