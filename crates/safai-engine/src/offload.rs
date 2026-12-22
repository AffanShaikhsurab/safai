//! Offload a project you aren't using, and bring it back on demand.
//!
//! Like a cloud drive's "online only" files, but the cloud is the git remote:
//! the folder stays where it was, holding only a small manifest, a
//! `RESTORE.cmd`, and the ignored files that exist nowhere else (`.env`).
//!
//! Safai never commits or pushes for you. A project with anything that isn't
//! on the remote is refused with the reason, and "on the remote" is checked
//! against the live server, not against git's local memory of it.

use std::collections::{HashMap, HashSet};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::Stdio;

use safai_rules::worktrees::{self, CheckoutType};
use serde::{Deserialize, Serialize};

use crate::delete_engine::{self, DeleteOutcome};

pub const MANIFEST: &str = ".safai-offload.json";
const KEEP_DIR: &str = ".safai-keep";
const RESTORE_CMD: &str = "RESTORE.cmd";
const RESTORE_SCRIPT: &str = "@echo off\r\nsafai restore \"%~dp0.\" & pause & exit /b\r\n";
/// Holds the clone while it is being made. Worthless until it is complete.
/// The project is renamed to this while its stub is checked. Not the name
/// `delete` uses: a folder with that one is known to be safe to remove, while
/// this one may still hold work that turns the offload down.
const OFFLOADING: &str = ".safai-offloading";
const RESTORING: &str = ".safai-restoring";
/// The same folder once it is known to be complete. Its contents then move out
/// one by one, so an interrupted restore must go on from here, not start over.
const RESTORED: &str = ".safai-restored";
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
    /// The project is offloaded, but part of the old folder could not be
    /// removed: why, and where it is.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub warning: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub leftover: Option<String>,
}

/// What [`restore`] brought back.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Restored {
    #[serde(flatten)]
    pub manifest: Manifest,
    /// Saved files that differ from the one the repository now has in the same
    /// place. The saved copies stay in `.safai-keep`.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub conflicts: Vec<String>,
}

fn git(dir: &Path, args: &[&str]) -> Result<String, String> {
    git_with_input(dir, args, "")
}

/// Run git, feeding it `input`.
fn git_with_input(dir: &Path, args: &[&str], input: &str) -> Result<String, String> {
    let run = || -> io::Result<std::process::Output> {
        // Written from another thread: git may fill its output pipe before it
        // has read all of its input.
        let mut child = worktrees::git_command(dir)
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        let mut stdin = child.stdin.take().expect("piped");
        std::thread::scope(|s| {
            s.spawn(move || {
                // Fails when git stops reading early; its exit code tells.
                let _ = stdin.write_all(input.as_bytes());
            });
            child.wait_with_output()
        })
    };
    let out = run().map_err(|e| format!("could not run git: {e}"))?;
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

/// Refuse unless every branch and tag of this clone is on one of its servers right now.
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

/// [`verify_online`] for every submodule: each has a server of its own.
pub(crate) fn verify_submodules_online(dir: &Path, submodules: &[PathBuf]) -> Result<(), String> {
    for sub in submodules {
        verify_online(sub).map_err(|e| {
            let name = sub.strip_prefix(dir).unwrap_or(sub);
            format!("submodule {}: {e}", safai_rules::detect::display_path(name))
        })?;
    }
    Ok(())
}

/// HEAD and the local branches and tags whose commits the server does not have
/// right now.
fn missing_online(dir: &Path, remote: &str) -> Result<Vec<String>, String> {
    let listed = git(dir, &["ls-remote", "--heads", "--tags", remote])
        .map_err(|e| format!("could not reach the remote: {e}"))?;
    let shas: String = listed
        .lines()
        .filter_map(|l| l.split_whitespace().next())
        .map(|sha| format!("{sha}\n"))
        .collect();
    // Only what this clone has too can prove anything about its own commits.
    let online: HashSet<String> = git_with_input(dir, &["cat-file", "--batch-check"], &shas)?
        .lines()
        .filter(|l| !l.ends_with(" missing"))
        .filter_map(|l| l.split_whitespace().next().map(str::to_string))
        .collect();

    let mut tips = vec![("HEAD".to_string(), git(dir, &["rev-parse", "HEAD"])?)];
    let refs = git(
        dir,
        &[
            "for-each-ref",
            "--format=%(refname:short) %(objectname)",
            "refs/heads",
            "refs/tags",
        ],
    )?;
    tips.extend(
        refs.lines()
            .filter_map(|l| l.rsplit_once(' '))
            .map(|(n, s)| (n.to_string(), s.to_string())),
    );
    tips.retain(|(_, tip)| !online.contains(tip));

    let excluded: String = online.iter().map(|sha| format!("^{sha}\n")).collect();
    // Is there a commit in `tips` that nothing online leads to?
    let unpushed = |tips: &[(String, String)]| {
        let wanted: String = tips.iter().map(|(_, tip)| format!("{tip}\n")).collect();
        git_with_input(
            dir,
            &["rev-list", "--max-count=1", "--stdin"],
            &format!("{wanted}{excluded}"),
        )
        .map(|found| !found.is_empty())
    };
    if tips.is_empty() || !unpushed(&tips)? {
        return Ok(Vec::new());
    }
    let mut missing = Vec::new();
    for tip in tips {
        if unpushed(std::slice::from_ref(&tip))? {
            missing.push(tip.0);
        }
    }
    Ok(missing)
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
    if safai_rules::dev::resolves_to_home_or_root(path) {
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
        match worktrees::submodules(path) {
            Some(subs) => risks.extend(verify_submodules_online(path, &subs).err()),
            None => risks.push("git could not read its submodules".into()),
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
        warning: None,
        leftover: None,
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

/// Did the project change between making the stub and moving the project out of
/// reach at `old`? The stub would then be missing something.
fn changed_since(plan: &OffloadPlan, stub: &Path, old: &Path) -> Result<(), Vec<String>> {
    let moved = worktrees::Checkout {
        path: old.to_path_buf(),
        kind: CheckoutType::Clone,
    };
    let mut found = worktrees::risks_after_rename(&moved, true, false);
    let head = git(old, &["rev-parse", "HEAD"]).ok();
    let branch = git(old, &["symbolic-ref", "-q", "--short", "HEAD"]).ok();
    if head.as_ref() != Some(&plan.manifest.head) || branch != plan.manifest.branch {
        found.push("another commit or branch was checked out meanwhile".into());
    }
    let saved = |rel: &Path| {
        let copy = stub.join(KEEP_DIR).join(rel);
        worktrees::same_content(&old.join(rel), &copy, worktrees::Compare::Full)
    };
    match worktrees::unique_ignored(old) {
        Some(files) if files.iter().all(|rel| saved(rel)) => {}
        _ => found.push("its ignored files changed meanwhile".into()),
    }
    if found.is_empty() {
        Ok(())
    } else {
        Err(found)
    }
}

/// Replace the project with its stub. Re-plans first, and checks once more when
/// no program can reach the project any longer, so nothing that changed since
/// the preview can be lost.
pub fn offload(path: &Path) -> Result<OffloadPlan, Vec<String>> {
    let mut plan = plan(path)?;
    let io_err = |what: &str| {
        let what = what.to_string();
        move |e: io::Error| vec![format!("{what}: {e}")]
    };
    let stub = sibling(path, ".safai-stub");
    let old = sibling(path, OFFLOADING);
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
        std::fs::write(stub.join(RESTORE_CMD), RESTORE_SCRIPT)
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
    let placed = changed_since(&plan, &stub, &old)
        .and_then(|()| std::fs::rename(&stub, path).map_err(io_err("could not place the stub")));
    if let Err(mut reasons) = placed {
        if let Err(e) = std::fs::rename(&old, path) {
            reasons.push(format!(
                "the project is untouched but now at {}, because it could not be renamed back ({e})",
                old.display()
            ));
        }
        let _ = std::fs::remove_dir_all(&stub);
        return Err(reasons);
    }
    // From here on the project is offloaded, whatever happens to the old files.
    if let DeleteOutcome::Error(e) = delete_engine::delete_path(&old, false) {
        plan.warning = Some(format!("some old files could not be deleted: {e}"));
        plan.leftover = Some(safai_rules::detect::display_path(&old));
    }
    Ok(plan)
}

/// Clone into `fresh` and put it on the recorded commit.
fn clone_recorded(path: &Path, fresh: &Path, manifest: &Manifest) -> Result<(), String> {
    git(path, &["clone", "--quiet", "--", &manifest.url, RESTORING])?;
    let head = manifest.head.as_str();
    let commit = format!("{head}^{{commit}}");
    if git(fresh, &["cat-file", "-e", &commit]).is_err() {
        // On the server, but no branch leads there any more.
        git(fresh, &["fetch", "--quiet", "origin", head])
            .map_err(|e| format!("commit {head} is no longer on the server: {e}"))?;
    }
    match &manifest.branch {
        // The branch may have moved on, or been merged and deleted, since. What
        // comes back is what was there; `git pull` does the rest.
        Some(b) => {
            git(fresh, &["switch", "--quiet", "--no-track", "-C", b, head])?;
            // Fails when the branch is gone online; then there is none to track.
            let _ = git(
                fresh,
                &[
                    "branch",
                    "--quiet",
                    &format!("--set-upstream-to=origin/{b}"),
                ],
            );
        }
        None => {
            git(fresh, &["switch", "--quiet", "--detach", head])?;
        }
    }
    git(
        fresh,
        &["submodule", "--quiet", "update", "--init", "--recursive"],
    )?;
    for (name, url) in &manifest.other_remotes {
        git(fresh, &["remote", "add", "--", name, url])?;
    }
    if git(fresh, &["rev-parse", "HEAD"])? != head {
        return Err(format!("could not check out commit {head}"));
    }
    Ok(())
}

/// Where the finished clone waits. Named after the commit, so nothing in that
/// commit can have the same name.
fn ready_dir(path: &Path, head: &str) -> PathBuf {
    path.join(format!("{RESTORED}-{}", &head[..12]))
}

/// Bring an offloaded project back into its folder, on the commit and branch it
/// was on. A restore that stops half way can simply be run again.
pub fn restore(path: &Path) -> Result<Restored, String> {
    let text = std::fs::read_to_string(path.join(MANIFEST))
        .map_err(|_| format!("{} is not an offloaded project", path.display()))?;
    let manifest: Manifest =
        serde_json::from_str(&text).map_err(|e| format!("damaged manifest: {e}"))?;
    let hex = |s: &str| s.len() >= 40 && s.bytes().all(|b| b.is_ascii_hexdigit());
    let is_option = |s: &str| s.starts_with('-');
    if is_option(&manifest.url)
        || !hex(&manifest.head)
        || manifest.branch.as_deref().is_some_and(is_option)
    {
        return Err("damaged manifest".into());
    }
    let fail = |e: io::Error| format!("could not finish restoring, run it again to go on: {e}");
    let ready = ready_dir(path, &manifest.head);
    let fresh = path.join(RESTORING);
    if !ready.exists() {
        if fresh.exists() {
            // Left by a restore that was interrupted; it is only ever a clone.
            delete_engine::remove_dir_all_robust(&fresh).map_err(fail)?;
        }
        clone_recorded(path, &fresh, &manifest)?;
        std::fs::rename(&fresh, &ready).map_err(fail)?;
    }

    // Move entries rather than the folder: RESTORE.cmd runs from inside it.
    let ours = |p: &Path| std::fs::read(p).is_ok_and(|b| b == RESTORE_SCRIPT.as_bytes());
    let mut moves = Vec::new();
    for entry in std::fs::read_dir(&ready).map_err(fail)? {
        let entry = entry.map_err(fail)?;
        let target = path.join(entry.file_name());
        // Renaming would silently replace a file that was put here since.
        if std::fs::symlink_metadata(&target).is_ok() && !ours(&target) {
            return Err(format!(
                "{} is in the way; move it somewhere else and restore again",
                target.display()
            ));
        }
        moves.push((entry.path(), target));
    }
    for (from, to) in moves {
        std::fs::rename(from, to).map_err(fail)?;
    }

    let keep = path.join(KEEP_DIR);
    let mut conflicts = Vec::new();
    if keep.is_dir() {
        put_back(&keep, path, &mut conflicts).map_err(fail)?;
    }
    let script = path.join(RESTORE_CMD);
    // Only our script, not a RESTORE.cmd the project itself tracks.
    if ours(&script) && git(path, &["ls-files", "--error-unmatch", RESTORE_CMD]).is_err() {
        let _ = std::fs::remove_file(script);
    }
    // Without the manifest this is a normal project again, so it goes last.
    std::fs::remove_file(path.join(MANIFEST)).map_err(fail)?;
    let _ = std::fs::remove_dir(&ready);
    Ok(Restored {
        manifest,
        conflicts: conflicts
            .iter()
            .map(|p| safai_rules::detect::display_path(p.strip_prefix(&keep).unwrap_or(p)))
            .collect(),
    })
}

/// Move saved files back to where they were, dropping folders that end up
/// empty. A saved file never replaces a different one: it stays, and is listed
/// in `conflicts`.
fn put_back(from: &Path, to: &Path, conflicts: &mut Vec<PathBuf>) -> io::Result<()> {
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let (saved, target) = (entry.path(), to.join(entry.file_name()));
        let there = std::fs::symlink_metadata(&target).ok();
        match there {
            Some(md) if entry.file_type()?.is_dir() && md.is_dir() => {
                put_back(&saved, &target, conflicts)?;
            }
            Some(_) if worktrees::same_content(&saved, &target, worktrees::Compare::Full) => {
                std::fs::remove_file(&saved)?;
            }
            Some(_) => conflicts.push(saved),
            None => std::fs::rename(&saved, &target)?,
        }
    }
    if std::fs::read_dir(from)?.next().is_none() {
        std::fs::remove_dir(from)?;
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

    /// A repository with one commit, and the stub of a project cloned from it.
    fn stub_of(root: &Path, branch: &str) -> (PathBuf, PathBuf, String) {
        let (server, work) = (root.join("s"), root.join("stub"));
        fs::create_dir_all(&server).unwrap();
        run(&server, &["init", "-q", "-b", "main"]);
        fs::write(server.join("a.txt"), "a").unwrap();
        run(&server, &["add", "."]);
        run(&server, &["commit", "-qm", "one"]);
        let head = git(&server, &["rev-parse", "HEAD"]).unwrap();

        fs::create_dir_all(work.join(KEEP_DIR).join("apps")).unwrap();
        fs::write(work.join(KEEP_DIR).join("apps/.env"), "K=1").unwrap();
        fs::write(work.join(RESTORE_CMD), RESTORE_SCRIPT).unwrap();
        let manifest = Manifest {
            url: server.to_string_lossy().into_owned(),
            branch: Some(branch.into()),
            head: head.clone(),
            other_remotes: HashMap::new(),
        };
        fs::write(work.join(MANIFEST), serde_json::to_vec(&manifest).unwrap()).unwrap();
        (server, work, head)
    }

    #[test]
    fn restore_returns_to_the_recorded_commit() {
        let tmp = tempfile::tempdir().unwrap();
        let (server, work, head) = stub_of(tmp.path(), "main");
        run(&server, &["commit", "-q", "--allow-empty", "-m", "newer"]);
        restore(&work).unwrap();
        assert_eq!(git(&work, &["rev-parse", "HEAD"]).unwrap(), head);
        assert_eq!(git(&work, &["branch", "--show-current"]).unwrap(), "main");
        let behind = git(&work, &["rev-list", "--count", "HEAD..@{upstream}"]);
        assert_eq!(behind.unwrap(), "1");
    }

    #[test]
    fn restore_keeps_a_saved_file_that_differs_from_the_repository() {
        let tmp = tempfile::tempdir().unwrap();
        let (_, work, _) = stub_of(tmp.path(), "main");
        fs::write(work.join(KEEP_DIR).join("a.txt"), "mine").unwrap();
        let done = restore(&work).unwrap();
        assert_eq!(done.conflicts, ["a.txt"]);
        assert_eq!(fs::read_to_string(work.join("a.txt")).unwrap(), "a");
        assert_eq!(fs::read_to_string(work.join("apps/.env")).unwrap(), "K=1");
        let saved = work.join(KEEP_DIR).join("a.txt");
        assert_eq!(fs::read_to_string(saved).unwrap(), "mine");
    }

    #[test]
    fn an_interrupted_restore_can_be_run_again() {
        let tmp = tempfile::tempdir().unwrap();
        let (_, work, head) = stub_of(tmp.path(), "main");
        // Something the user put here since blocks it, and is not overwritten.
        fs::write(work.join("a.txt"), "new").unwrap();
        let err = restore(&work).unwrap_err();
        assert!(err.contains("a.txt is in the way"), "{err}");
        assert_eq!(fs::read_to_string(work.join("a.txt")).unwrap(), "new");
        fs::remove_file(work.join("a.txt")).unwrap();
        // As if it had stopped after moving the first entry.
        let ready = ready_dir(&work, &head);
        fs::rename(ready.join(".git"), work.join(".git")).unwrap();

        restore(&work).unwrap();
        assert_eq!(fs::read_to_string(work.join("a.txt")).unwrap(), "a");
        assert_eq!(git(&work, &["rev-parse", "HEAD"]).unwrap(), head);
        assert_eq!(git(&work, &["status", "--porcelain"]).unwrap(), "?? apps/");
        assert!(!ready.exists() && !work.join(MANIFEST).exists());
    }

    #[test]
    fn restore_brings_back_branch_and_kept_files() {
        let tmp = tempfile::tempdir().unwrap();
        let (_, work, head) = stub_of(tmp.path(), "gone-online");
        assert!(restore(&work).unwrap().conflicts.is_empty());
        assert_eq!(fs::read_to_string(work.join("a.txt")).unwrap(), "a");
        assert_eq!(fs::read_to_string(work.join("apps/.env")).unwrap(), "K=1");
        assert_eq!(git(&work, &["rev-parse", "HEAD"]).unwrap(), head);
        assert_eq!(
            git(&work, &["branch", "--show-current"]).unwrap(),
            "gone-online"
        );
        for leftover in [MANIFEST, RESTORE_CMD, KEEP_DIR, RESTORING] {
            assert!(!work.join(leftover).exists(), "{leftover}");
        }
        assert!(!ready_dir(&work, &head).exists());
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
        assert!(!sibling(&work, OFFLOADING).exists());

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
    fn a_commit_held_only_by_a_tag_must_be_online_too() {
        let tmp = tempfile::tempdir().unwrap();
        let (_, work) = cloned_project(tmp.path());
        run(&work, &["switch", "-q", "--detach"]);
        run(&work, &["commit", "-q", "--allow-empty", "-m", "tagged"]);
        run(&work, &["tag", "v1"]);
        run(&work, &["switch", "-q", "main"]);
        assert_eq!(missing_online(&work, "origin").unwrap(), ["v1"]);
        run(&work, &["push", "-q", "origin", "v1"]);
        assert!(missing_online(&work, "origin").unwrap().is_empty());
    }

    #[test]
    fn a_submodule_is_checked_against_its_own_server() {
        let tmp = tempfile::tempdir().unwrap();
        let (_, work) = cloned_project(tmp.path());
        // A stand-in for an initialised submodule: a clone inside the clone.
        let lib = tmp.path().join("lib");
        fs::create_dir(&lib).unwrap();
        let (server, sub) = cloned_project(&lib);
        let subs = std::slice::from_ref(&sub);
        assert_eq!(verify_submodules_online(&work, subs), Ok(()));
        run(&sub, &["switch", "-qc", "feat"]);
        run(&sub, &["commit", "-q", "--allow-empty", "-m", "two"]);
        run(&sub, &["push", "-q", "origin", "feat"]);
        run(&server, &["update-ref", "-d", "refs/heads/feat"]);
        let err = verify_submodules_online(&work, subs).unwrap_err();
        assert!(
            err.starts_with("submodule ") && err.contains("feat"),
            "{err}"
        );
    }

    #[test]
    fn work_added_while_offloading_is_noticed() {
        let tmp = tempfile::tempdir().unwrap();
        let (_, work) = cloned_project(tmp.path());
        fs::write(work.join(".env"), "K=1").unwrap();
        let plan = plan(&work).unwrap();
        let stub = tmp.path().join("stub");
        copy_into(&work.join(".env"), &stub.join(KEEP_DIR).join(".env")).unwrap();
        assert_eq!(changed_since(&plan, &stub, &work), Ok(()));

        fs::write(work.join(".env"), "K=2").unwrap();
        let why = changed_since(&plan, &stub, &work).unwrap_err().join("|");
        assert!(why.contains("ignored files changed"), "{why}");
        fs::write(work.join(".env"), "K=1").unwrap();
        fs::write(work.join("a.txt"), "edited").unwrap();
        let why = changed_since(&plan, &stub, &work).unwrap_err().join("|");
        assert!(why.contains("uncommitted"), "{why}");
    }

    /// The offload itself worked, so it must not be reported as a failure.
    #[cfg(windows)]
    #[test]
    fn old_files_that_cannot_be_deleted_are_a_warning() {
        let tmp = tempfile::tempdir().unwrap();
        let (_, work) = cloned_project(tmp.path());
        fs::create_dir(work.join("node_modules")).unwrap();
        fs::write(work.join("node_modules/busy.bin"), "x").unwrap();
        delete_engine::deny_delete(&work.join("node_modules"), true);
        let done = offload(&work).unwrap();
        assert!(work.join(MANIFEST).exists());
        let left = done.leftover.expect("the busy file is still there");
        assert!(done.warning.is_some() && Path::new(&left).exists());
        delete_engine::deny_delete(&Path::new(&left).join("node_modules"), false);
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
