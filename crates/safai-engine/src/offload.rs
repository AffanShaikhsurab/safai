//! Offload a project you aren't using, and bring it back on demand.
//!
//! Like a cloud drive's "online only" files, but the cloud is the git remote:
//! the folder stays where it was, holding only a small manifest, a
//! `RESTORE.cmd`, and the ignored files that exist nowhere else (`.env`).
//!
//! Safai never commits or pushes for you. A project with anything that isn't
//! on the remote is refused with the reason, and "on the remote" is checked
//! against the live server, not against git's local memory of it.

use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;

use safai_rules::worktrees::{self, CheckoutType};
use serde::{Deserialize, Serialize};

use crate::delete_engine::{self, DeleteOutcome};

pub const MANIFEST: &str = ".safai-offload.json";
const KEEP_DIR: &str = ".safai-keep";
const RESTORE_CMD: &str = "RESTORE.cmd";
/// Refuse to carry more than this in ignored-but-unique files: at that point
/// the "leftovers" are the project's real data.
const MAX_KEPT_BYTES: u64 = 200 * 1024 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Manifest {
    pub url: String,
    /// `None` when HEAD was detached.
    pub branch: Option<String>,
    pub head: String,
    /// Other remotes, name to URL.
    pub other_remotes: HashMap<String, String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OffloadPlan {
    pub path: String,
    pub size_bytes: u64,
    pub manifest: Manifest,
    /// Ignored files that stay in the folder.
    pub kept_files: Vec<String>,
}

fn git(dir: &Path, args: &[&str]) -> Result<String, String> {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .env("GIT_TERMINAL_PROMPT", "0")
        .output()
        .map_err(|e| format!("could not run git: {e}"))?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
    }
}

/// Drop `user:token@` from an https URL. The manifest is a plain file.
fn without_credentials(url: &str) -> String {
    match url.split_once("://") {
        Some((scheme, rest)) if scheme.starts_with("http") => {
            let (host, path) = rest.split_once('/').unwrap_or((rest, ""));
            let host = host.rsplit_once('@').map_or(host, |(_, h)| h);
            format!("{scheme}://{host}/{path}")
        }
        _ => url.to_string(),
    }
}

/// Refuse unless every branch of this clone is on one of its servers right now.
/// Git's own record of what was pushed goes stale when a branch is deleted
/// online, and this clone may then hold the only copy.
pub(crate) fn verify_online(dir: &Path) -> Result<(), String> {
    let remotes = git(dir, &["remote"])?;
    let mut missing: Option<Vec<String>> = None;
    let mut failure = None;
    for remote in remotes.lines() {
        match missing_online(dir, remote) {
            Ok(names) => {
                missing = Some(match missing {
                    Some(m) => m.into_iter().filter(|n| names.contains(n)).collect(),
                    None => names,
                })
            }
            Err(e) => failure = Some(e),
        }
    }
    match missing {
        Some(m) if m.is_empty() => Ok(()),
        Some(m) => Err(format!("no longer on the server: {}", m.join(", "))),
        None => Err(failure.unwrap_or_else(|| "has no remote".into())),
    }
}

/// Local branches (and HEAD) whose tip the server does not have right now.
fn missing_online(dir: &Path, remote: &str) -> Result<Vec<String>, String> {
    let online: Vec<String> = git(dir, &["ls-remote", "--heads", "--tags", remote])
        .map_err(|e| format!("could not reach the remote: {e}"))?
        .lines()
        .filter_map(|l| l.split_whitespace().next().map(str::to_string))
        .filter(|sha| git(dir, &["cat-file", "-e", sha]).is_ok())
        .collect();
    let mut tips = vec![("HEAD".to_string(), git(dir, &["rev-parse", "HEAD"])?)];
    let refs = git(
        dir,
        &[
            "for-each-ref",
            "--format=%(refname:short) %(objectname)",
            "refs/heads",
        ],
    )?;
    tips.extend(
        refs.lines()
            .filter_map(|l| l.rsplit_once(' '))
            .map(|(n, s)| (n.to_string(), s.to_string())),
    );
    Ok(tips
        .into_iter()
        .filter(|(_, tip)| {
            !online.contains(tip)
                && !online
                    .iter()
                    .any(|sha| git(dir, &["merge-base", "--is-ancestor", tip, sha]).is_ok())
        })
        .map(|(name, _)| name)
        .collect())
}

/// Check a project and describe what offloading would do. Touches nothing.
pub fn plan(path: &Path) -> Result<OffloadPlan, Vec<String>> {
    let one = |e: String| vec![e];
    let checkout =
        worktrees::classify(path).ok_or_else(|| one("not a git repository".to_string()))?;
    if checkout.kind != CheckoutType::Clone {
        return Err(one(
            "this is a linked worktree; remove it with `safai scan` and `safai delete`".into(),
        ));
    }
    if safai_rules::dev::is_home_or_root(path) {
        return Err(one("refusing to offload a profile or drive root".into()));
    }
    let mut risks = worktrees::risks(&checkout, true, worktrees::Compare::Full);

    let remotes = git(path, &["remote"]).map_err(one)?;
    let names: Vec<&str> = remotes.lines().collect();
    let main = if names.contains(&"origin") {
        "origin"
    } else {
        names.first().copied().unwrap_or("origin")
    };
    if risks.is_empty() {
        match missing_online(path, main) {
            Ok(missing) if missing.is_empty() => {}
            Ok(missing) => risks.push(format!("not on {main} right now: {}", missing.join(", "))),
            Err(e) => risks.push(e),
        }
    }
    let kept = worktrees::unique_ignored(path);
    let kept_bytes: u64 = kept
        .iter()
        .flatten()
        .filter_map(|f| std::fs::metadata(path.join(f)).ok())
        .map(|m| m.len())
        .sum();
    if kept.is_none() {
        risks.push("has too many ignored files to check".into());
    } else if kept_bytes > MAX_KEPT_BYTES {
        risks.push(format!(
            "holds {} MB of ignored files that exist nowhere else",
            kept_bytes / 1024 / 1024
        ));
    }
    if !risks.is_empty() {
        return Err(risks);
    }

    let url_of = |name: &str| git(path, &["remote", "get-url", name]);
    let url = without_credentials(&url_of(main).map_err(one)?);
    let other_remotes = names
        .iter()
        .filter(|n| **n != main)
        .filter_map(|n| Some((n.to_string(), without_credentials(&url_of(n).ok()?))))
        .collect();
    let manifest = Manifest {
        url,
        branch: git(path, &["symbolic-ref", "-q", "--short", "HEAD"]).ok(),
        head: git(path, &["rev-parse", "HEAD"]).map_err(one)?,
        other_remotes,
    };
    Ok(OffloadPlan {
        path: safai_rules::detect::display_path(path),
        size_bytes: safai_core::allocated_size(path, &std::sync::atomic::AtomicBool::new(false)),
        manifest,
        kept_files: kept
            .unwrap_or_default()
            .iter()
            .map(|p| safai_rules::detect::display_path(p))
            .collect(),
    })
}

fn sibling(path: &Path, suffix: &str) -> PathBuf {
    let mut s = path.as_os_str().to_owned();
    s.push(suffix);
    PathBuf::from(s)
}

fn copy_into(from: &Path, to: &Path) -> io::Result<()> {
    if let Some(parent) = to.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::copy(from, to).map(|_| ())
}

/// Replace the project with its stub. Re-plans first, so nothing that changed
/// since the preview can be lost.
pub fn offload(path: &Path) -> Result<OffloadPlan, Vec<String>> {
    let plan = plan(path)?;
    let io_err = |what: &str| {
        let what = what.to_string();
        move |e: io::Error| vec![format!("{what}: {e}")]
    };
    let stub = sibling(path, ".safai-stub");
    let old = sibling(path, ".safai-deleting");
    for p in [&stub, &old] {
        if p.exists() {
            return Err(vec![format!("{} already exists", p.display())]);
        }
    }

    let build = || -> io::Result<()> {
        std::fs::create_dir_all(&stub)?;
        for rel in &plan.kept_files {
            copy_into(&path.join(rel), &stub.join(KEEP_DIR).join(rel))?;
        }
        std::fs::write(
            stub.join(MANIFEST),
            serde_json::to_vec_pretty(&plan.manifest)?,
        )?;
        std::fs::write(
            stub.join(RESTORE_CMD),
            "@echo off\r\nsafai restore \"%~dp0.\" & pause & exit /b\r\n",
        )
    };
    if let Err(e) = build() {
        let _ = std::fs::remove_dir_all(&stub);
        return Err(io_err("could not prepare the stub")(e));
    }
    // Renaming fails while any program is working inside, leaving it intact.
    if let Err(e) = std::fs::rename(path, &old) {
        let _ = std::fs::remove_dir_all(&stub);
        return Err(io_err("the project is in use")(e));
    }
    if let Err(e) = std::fs::rename(&stub, path) {
        let _ = std::fs::rename(&old, path);
        let _ = std::fs::remove_dir_all(&stub);
        return Err(io_err("could not place the stub")(e));
    }
    match delete_engine::delete_path(&old, false) {
        DeleteOutcome::Success => Ok(plan),
        DeleteOutcome::Error(e) => Err(vec![format!(
            "offloaded, but some old files remain in {}: {e}",
            old.display()
        )]),
        DeleteOutcome::Timeout => unreachable!("permanent deletes have no timeout"),
    }
}

/// Clone an offloaded project back into its folder.
pub fn restore(path: &Path) -> Result<Manifest, String> {
    let text = std::fs::read_to_string(path.join(MANIFEST))
        .map_err(|_| format!("{} is not an offloaded project", path.display()))?;
    let manifest: Manifest =
        serde_json::from_str(&text).map_err(|e| format!("damaged manifest: {e}"))?;
    if manifest.url.starts_with('-') || manifest.head.starts_with('-') {
        return Err("damaged manifest".into());
    }
    let fresh = path.join(".safai-restoring");
    if fresh.exists() {
        // Left by a restore that was interrupted; it is only ever a clone.
        delete_engine::remove_dir_all_robust(&fresh).map_err(|e| e.to_string())?;
    }

    git(
        path,
        &[
            "clone",
            "--quiet",
            "--recurse-submodules",
            "--",
            &manifest.url,
            ".safai-restoring",
        ],
    )?;
    match &manifest.branch {
        // The branch may have been merged and deleted online since: the commit
        // is what matters, so recreate it from there if need be.
        Some(b) if git(&fresh, &["switch", "--quiet", b]).is_ok() => {}
        Some(b) => {
            git(&fresh, &["switch", "--quiet", "-c", b, &manifest.head])?;
        }
        None => {
            git(&fresh, &["switch", "--quiet", "--detach", &manifest.head])?;
        }
    }
    git(&fresh, &["submodule", "update", "--init", "--recursive"])?;
    for (name, url) in &manifest.other_remotes {
        git(&fresh, &["remote", "add", "--", name, url])?;
    }

    let fail = |e: io::Error| format!("could not finish restoring: {e}");
    // Move entries rather than the folder: RESTORE.cmd runs from inside it.
    for entry in std::fs::read_dir(&fresh).map_err(fail)? {
        let entry = entry.map_err(fail)?;
        std::fs::rename(entry.path(), path.join(entry.file_name())).map_err(fail)?;
    }
    std::fs::remove_dir(&fresh).map_err(fail)?;
    let keep = path.join(KEEP_DIR);
    if keep.is_dir() {
        put_back(&keep, path).map_err(fail)?;
        std::fs::remove_dir_all(&keep).map_err(fail)?;
    }
    std::fs::remove_file(path.join(MANIFEST)).map_err(fail)?;
    let script = path.join(RESTORE_CMD);
    // Only our script, not a RESTORE.cmd the project itself tracks.
    if git(path, &["ls-files", "--error-unmatch", RESTORE_CMD]).is_err() {
        let _ = std::fs::remove_file(script);
    }
    Ok(manifest)
}

fn put_back(from: &Path, to: &Path) -> io::Result<()> {
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let target = to.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            put_back(&entry.path(), &target)?;
        } else if !target.exists() {
            copy_into(&entry.path(), &target)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn run(dir: &Path, args: &[&str]) {
        let mut all = vec![
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@example.com",
            "-c",
            "commit.gpgsign=false",
        ];
        all.extend(args);
        git(dir, &all).unwrap();
    }

    #[test]
    fn credentials_never_reach_the_manifest() {
        assert_eq!(
            without_credentials("https://me:tok@github.com/o/r.git"),
            "https://github.com/o/r.git"
        );
        assert_eq!(
            without_credentials("git@github.com:o/r.git"),
            "git@github.com:o/r.git"
        );
    }

    /// The server's view decides, even when git's local memory says "pushed".
    #[test]
    fn detects_branches_the_server_lost() {
        let tmp = tempfile::tempdir().unwrap();
        let (server, work) = (tmp.path().join("s.git"), tmp.path().join("w"));
        fs::create_dir_all(&server).unwrap();
        fs::create_dir_all(&work).unwrap();
        run(&server, &["init", "-q", "--bare"]);
        run(&work, &["init", "-q", "-b", "main"]);
        run(&work, &["commit", "-q", "--allow-empty", "-m", "one"]);
        run(
            &work,
            &["remote", "add", "origin", &server.to_string_lossy()],
        );
        run(&work, &["push", "-q", "origin", "main"]);
        assert!(missing_online(&work, "origin").unwrap().is_empty());

        run(&work, &["switch", "-qc", "feat"]);
        run(&work, &["commit", "-q", "--allow-empty", "-m", "two"]);
        run(&work, &["push", "-q", "origin", "feat"]);
        run(&server, &["update-ref", "-d", "refs/heads/feat"]);
        assert_eq!(
            missing_online(&work, "origin").unwrap(),
            vec!["HEAD".to_string(), "feat".to_string()]
        );
    }

    #[test]
    fn restore_brings_back_branch_and_kept_files() {
        let tmp = tempfile::tempdir().unwrap();
        let (server, work) = (tmp.path().join("s"), tmp.path().join("stub"));
        fs::create_dir_all(&server).unwrap();
        run(&server, &["init", "-q", "-b", "main"]);
        fs::write(server.join("a.txt"), "a").unwrap();
        run(&server, &["add", "."]);
        run(&server, &["commit", "-qm", "one"]);
        let head = git(&server, &["rev-parse", "HEAD"]).unwrap();

        fs::create_dir_all(work.join(KEEP_DIR).join("apps")).unwrap();
        fs::write(work.join(KEEP_DIR).join("apps/.env"), "K=1").unwrap();
        fs::write(work.join(RESTORE_CMD), "x").unwrap();
        let manifest = Manifest {
            url: server.to_string_lossy().into_owned(),
            branch: Some("gone-online".into()),
            head: head.clone(),
            other_remotes: HashMap::new(),
        };
        fs::write(work.join(MANIFEST), serde_json::to_vec(&manifest).unwrap()).unwrap();

        restore(&work).unwrap();
        assert_eq!(fs::read_to_string(work.join("a.txt")).unwrap(), "a");
        assert_eq!(fs::read_to_string(work.join("apps/.env")).unwrap(), "K=1");
        assert_eq!(git(&work, &["rev-parse", "HEAD"]).unwrap(), head);
        assert_eq!(
            git(&work, &["branch", "--show-current"]).unwrap(),
            "gone-online"
        );
        for leftover in [MANIFEST, RESTORE_CMD, KEEP_DIR, ".safai-restoring"] {
            assert!(!work.join(leftover).exists(), "{leftover}");
        }
    }

    /// A repository whose remote looks like a web address but is served from a
    /// local folder, so the whole flow runs without a network.
    fn cloned_project(root: &Path) -> (PathBuf, PathBuf) {
        let (server, work) = (root.join("s.git"), root.join("work"));
        fs::create_dir_all(&server).unwrap();
        fs::create_dir_all(&work).unwrap();
        run(&server, &["init", "-q", "--bare", "-b", "main"]);
        run(&work, &["init", "-q", "-b", "main"]);
        let local = server.to_string_lossy().replace('\\', "/");
        run(
            &work,
            &[
                "config",
                &format!("url.{local}.insteadOf"),
                "https://example.test/r.git",
            ],
        );
        run(
            &work,
            &["remote", "add", "origin", "https://example.test/r.git"],
        );
        fs::write(work.join(".gitignore"), ".env\nnode_modules/\n").unwrap();
        fs::write(work.join("a.txt"), "a").unwrap();
        run(&work, &["add", "."]);
        run(&work, &["commit", "-qm", "one"]);
        run(&work, &["push", "-qu", "origin", "main"]);
        (server, work)
    }

    #[test]
    fn offload_leaves_a_stub_with_the_secrets() {
        let tmp = tempfile::tempdir().unwrap();
        let (_, work) = cloned_project(tmp.path());
        let head = git(&work, &["rev-parse", "HEAD"]).unwrap();
        fs::write(work.join(".env"), "K=1").unwrap();
        fs::create_dir(work.join("node_modules")).unwrap();
        fs::write(work.join("node_modules/x.js"), "x").unwrap();

        let done = offload(&work).unwrap();
        assert_eq!(done.manifest.head, head);
        assert_eq!(
            fs::read_to_string(work.join(KEEP_DIR).join(".env")).unwrap(),
            "K=1"
        );
        assert!(work.join(MANIFEST).exists() && work.join(RESTORE_CMD).exists());
        for gone in [".git", "a.txt", "node_modules"] {
            assert!(!work.join(gone).exists(), "{gone}");
        }
        assert!(!sibling(&work, ".safai-deleting").exists());

        restore(&work).unwrap();
        assert_eq!(fs::read_to_string(work.join("a.txt")).unwrap(), "a");
        assert_eq!(fs::read_to_string(work.join(".env")).unwrap(), "K=1");
        assert_eq!(git(&work, &["rev-parse", "HEAD"]).unwrap(), head);
        assert!(!work.join(MANIFEST).exists());
    }

    #[test]
    fn a_clone_is_kept_when_its_branch_vanished_online() {
        let tmp = tempfile::tempdir().unwrap();
        let (server, work) = cloned_project(tmp.path());
        assert_eq!(verify_online(&work), Ok(()));
        run(&work, &["switch", "-qc", "feat"]);
        run(&work, &["commit", "-q", "--allow-empty", "-m", "two"]);
        run(&work, &["push", "-q", "origin", "feat"]);
        assert_eq!(verify_online(&work), Ok(()));
        run(&server, &["update-ref", "-d", "refs/heads/feat"]);
        let err = verify_online(&work).unwrap_err();
        assert!(err.contains("feat"), "{err}");
    }

    #[test]
    fn refuses_projects_with_local_work() {
        let tmp = tempfile::tempdir().unwrap();
        run(tmp.path(), &["init", "-q", "-b", "main"]);
        fs::write(tmp.path().join("a.txt"), "a").unwrap();
        let reasons = offload(tmp.path()).unwrap_err().join("|");
        assert!(reasons.contains("untracked"), "{reasons}");
        assert!(tmp.path().join("a.txt").exists());
    }
}
