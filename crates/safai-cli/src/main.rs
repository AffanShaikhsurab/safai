//! Safai headless CLI — agent-facing scan/cleanup without the desktop UI.

mod select;
mod session;

use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::atomic::AtomicBool;

use clap::{Parser, Subcommand};
use safai_engine::{
    build_scan_config, delete_blocking, disk, drive_mount, preview_delete, scan_blocking, DriveInfo,
};
use safai_rules::{CleanupItem, ScanEvent};
use serde::Serialize;

use session::{
    default_session_path, load_session, save_preview_token, save_session, verify_token, ScanSession,
};

#[derive(Parser, Debug)]
#[command(
    name = "safai",
    version,
    about = "Safai — headless disk cleanup for agents (scan, preview, delete)"
)]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand, Debug)]
enum Commands {
    /// Print default scan roots (JSON).
    Roots,

    /// Detect installed developer tools (JSON).
    #[command(name = "detect-tools")]
    DetectTools,

    /// Free/total space for a drive (JSON).
    #[command(name = "drive-info")]
    DriveInfo {
        /// Path on the volume to query (default: first default root or C:\).
        #[arg(long)]
        mount: Option<String>,
    },

    /// Show what fills each drive, by category. Read-only.
    Map {
        /// Drives or folders (default: every fixed drive).
        paths: Vec<PathBuf>,

        /// Largest folders to list per category.
        #[arg(long, default_value_t = 5)]
        top: usize,

        /// JSON instead of a table.
        #[arg(long)]
        json: bool,
    },

    /// Replace unused projects with a small stub that `restore` re-clones.
    /// Only checks and reports unless --yes is given.
    Offload {
        /// Project folders.
        #[arg(required = true)]
        paths: Vec<PathBuf>,

        /// Actually do it. Only pass after the user approved the check.
        #[arg(long)]
        yes: bool,
    },

    /// Bring an offloaded project back.
    Restore {
        /// The offloaded project's folder.
        path: PathBuf,
    },

    /// Scan for reclaimable developer junk (JSON report; persists session).
    Scan {
        /// Scan root (repeatable). Empty = Safai defaults.
        #[arg(long = "root")]
        roots: Vec<String>,

        /// Quick mode: skip large-folder discovery (default is deep).
        #[arg(long)]
        quick: bool,

        /// Write the session file here (default: %LOCALAPPDATA%/safai/last-scan.json).
        #[arg(long)]
        out: Option<PathBuf>,

        /// Print progress lines on stderr.
        #[arg(long)]
        progress: bool,
    },

    /// Dry-run a deletion plan for item ids from the last scan (JSON + confirm token).
    Preview {
        /// Comma-separated item ids from the last scan.
        #[arg(long, value_delimiter = ',')]
        ids: Vec<String>,

        /// Select by rule id(s), e.g. `node-modules,git-worktree`.
        #[arg(long, value_delimiter = ',')]
        rule: Vec<String>,

        /// Select by category (`worktree`, `buildArtifact`, `packageCache`, …).
        #[arg(long, value_delimiter = ',')]
        category: Vec<String>,

        /// Select by safety tier (`safe`, `review`, `caution`).
        #[arg(long, value_delimiter = ',')]
        tier: Vec<String>,

        /// Session file (default: last scan).
        #[arg(long)]
        session: Option<PathBuf>,
    },

    /// Delete items from the last scan. Requires --token from preview and --yes.
    Delete {
        /// Comma-separated item ids. Omit to delete exactly what was previewed.
        #[arg(long, value_delimiter = ',')]
        ids: Vec<String>,

        /// Confirm token returned by `safai preview`.
        #[arg(long)]
        token: String,

        /// Required. Only pass after the user explicitly approved the preview.
        #[arg(long)]
        yes: bool,

        /// Permanently delete instead of Recycle Bin (default: Recycle Bin).
        #[arg(long)]
        permanent: bool,

        /// Session file (default: last scan).
        #[arg(long)]
        session: Option<PathBuf>,
    },
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    match run(cli) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            let payload = ErrorOut {
                error: err.message,
                code: err.code,
            };
            // Always emit JSON errors on stdout so agents can parse failures.
            if let Ok(json) = serde_json::to_string_pretty(&payload) {
                println!("{json}");
            } else {
                eprintln!("{}", payload.error);
            }
            ExitCode::from(err.exit)
        }
    }
}

#[derive(Debug)]
pub(crate) struct CliError {
    message: String,
    code: String,
    exit: u8,
}

impl CliError {
    pub(crate) fn new(code: &str, message: impl Into<String>, exit: u8) -> Self {
        Self {
            message: message.into(),
            code: code.to_string(),
            exit,
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ErrorOut {
    error: String,
    code: String,
}

fn run(cli: Cli) -> Result<(), CliError> {
    match cli.command {
        Commands::Roots => {
            let roots: Vec<String> = safai_rules::default_roots()
                .into_iter()
                .map(|p| safai_engine::normalize_slashes(&p.to_string_lossy()))
                .collect();
            print_json(&roots)?;
        }
        Commands::DetectTools => {
            #[derive(Serialize)]
            #[serde(rename_all = "camelCase")]
            struct Tool {
                id: String,
                label: String,
                detected: bool,
            }
            let tools: Vec<Tool> = safai_rules::detect_tools()
                .into_iter()
                .map(|(id, label, detected)| Tool {
                    id,
                    label,
                    detected,
                })
                .collect();
            print_json(&tools)?;
        }
        Commands::DriveInfo { mount } => {
            let path = resolve_drive_path(mount.as_deref())?;
            let label = drive_mount(&path);
            let info = disk::drive_info_for(&path, label).unwrap_or(DriveInfo {
                mount: drive_mount(&path),
                free_bytes: 0,
                total_bytes: 0,
            });
            print_json(&info)?;
        }
        Commands::Scan {
            roots,
            quick,
            out,
            progress,
        } => {
            let discover = !quick;
            let cfg = build_scan_config(&roots, discover);
            let cancel = AtomicBool::new(false);
            let progress_flag = progress;
            let sink = move |ev: ScanEvent| {
                if !progress_flag {
                    return;
                }
                if let ScanEvent::Progress {
                    current_path,
                    found_bytes,
                    rules_checked,
                    rules_total,
                } = ev
                {
                    eprintln!(
                        "progress rules={rules_checked}/{rules_total} found={found_bytes} path={current_path}"
                    );
                }
            };
            let report = scan_blocking(&cfg, &cancel, &sink);

            let session_path = out.unwrap_or_else(default_session_path);
            // Data-drive roots too: large folders found there are deletable,
            // exactly as in the desktop app.
            let allowed: Vec<PathBuf> = cfg
                .roots
                .iter()
                .chain(&cfg.discovery_roots)
                .cloned()
                .collect();
            let session = ScanSession::from_report(report.clone(), &allowed);
            save_session(&session_path, &session).map_err(|e| {
                CliError::new("session_write", format!("failed to write session: {e}"), 2)
            })?;

            #[derive(Serialize)]
            #[serde(rename_all = "camelCase")]
            struct ScanOut {
                report: safai_rules::ScanReport,
                session_path: String,
            }
            print_json(&ScanOut {
                report,
                session_path: safai_engine::normalize_slashes(&session_path.to_string_lossy()),
            })?;
        }
        Commands::Map { paths, top, json } => {
            let roots = if paths.is_empty() {
                safai_rules::fixed_drive_roots()
            } else {
                paths
                    .into_iter()
                    .map(|p| std::path::absolute(&p).unwrap_or(p))
                    .collect()
            };
            let cancel = AtomicBool::new(false);
            let reports: Vec<_> = roots
                .iter()
                .map(|r| safai_rules::usage::map_usage(r, &cancel))
                .collect();
            if json {
                print_json(&reports)?;
            } else {
                for (root, report) in roots.iter().zip(&reports) {
                    print_map(root, report, top);
                }
            }
        }
        Commands::Offload { paths, yes } => {
            #[derive(Serialize)]
            #[serde(rename_all = "camelCase")]
            struct Outcome {
                path: String,
                offloaded: bool,
                #[serde(skip_serializing_if = "Option::is_none")]
                plan: Option<safai_engine::offload::OffloadPlan>,
                #[serde(skip_serializing_if = "Vec::is_empty")]
                blocked_by: Vec<String>,
            }
            let outcomes: Vec<Outcome> = paths
                .iter()
                .map(|p| {
                    let path = std::path::absolute(p).unwrap_or_else(|_| p.clone());
                    let result = if yes {
                        safai_engine::offload::offload(&path)
                    } else {
                        safai_engine::offload::plan(&path)
                    };
                    Outcome {
                        path: safai_engine::normalize_slashes(&path.to_string_lossy()),
                        offloaded: yes && result.is_ok(),
                        blocked_by: result.as_ref().err().cloned().unwrap_or_default(),
                        plan: result.ok(),
                    }
                })
                .collect();
            print_json(&outcomes)?;
        }
        Commands::Restore { path } => {
            let path = std::path::absolute(&path).unwrap_or(path);
            let manifest = safai_engine::offload::restore(&path)
                .map_err(|e| CliError::new("restore_failed", e, 2))?;
            print_json(&manifest)?;
        }
        Commands::Preview {
            ids,
            rule,
            category,
            tier,
            session,
        } => {
            let path = session.unwrap_or_else(default_session_path);
            let sess = load_session(&path).map_err(|e| {
                CliError::new(
                    "session_missing",
                    format!("no scan session at {}: {e}", path.display()),
                    2,
                )
            })?;
            let ids = select::resolve_ids(&sess, &ids, &rule, &category, &tier)?;
            let plan = preview_delete(&ids, &sess.items, &sess.allowed_roots);
            let token = save_preview_token(&sess, &ids, &plan);
            // Persist token into session file for delete verification.
            let mut updated = sess;
            updated.pending_token = Some(token.clone());
            updated.pending_ids = ids.clone();
            save_session(&path, &updated).map_err(|e| {
                CliError::new("session_write", format!("failed to update session: {e}"), 2)
            })?;

            #[derive(Serialize)]
            #[serde(rename_all = "camelCase")]
            struct PreviewOut {
                plan: safai_engine::DeletePlan,
                confirm_token: String,
                session_path: String,
            }
            print_json(&PreviewOut {
                plan,
                confirm_token: token,
                session_path: safai_engine::normalize_slashes(&path.to_string_lossy()),
            })?;
        }
        Commands::Delete {
            ids,
            token,
            yes,
            permanent,
            session,
        } => {
            if !yes {
                return Err(CliError::new(
                    "confirmation_required",
                    "refusing to delete without --yes (ask the user first, then pass --yes)",
                    3,
                ));
            }
            let path = session.unwrap_or_else(default_session_path);
            let mut sess = load_session(&path).map_err(|e| {
                CliError::new(
                    "session_missing",
                    format!("no scan session at {}: {e}", path.display()),
                    2,
                )
            })?;
            // The token is bound to the previewed set, so "the same again" is
            // the only thing an empty list can mean.
            let ids = if ids.is_empty() {
                sess.pending_ids.clone()
            } else {
                ids
            };
            if !verify_token(&sess, &ids, &token) {
                return Err(CliError::new(
                    "invalid_token",
                    "confirm token is missing, expired, or does not match these ids — run `safai preview` again",
                    3,
                ));
            }

            let resolved: Vec<(String, Option<CleanupItem>)> = ids
                .iter()
                .map(|id| (id.clone(), sess.items.get(id).cloned()))
                .collect();
            let cancel = AtomicBool::new(false);
            let sink = |_ev| {};
            let to_recycle_bin = !permanent;
            let report = delete_blocking(
                resolved,
                &sess.allowed_roots,
                to_recycle_bin,
                &cancel,
                &sink,
            );

            // Invalidate the one-shot token after use.
            sess.pending_token = None;
            sess.pending_ids.clear();
            let _ = save_session(&path, &sess);

            print_json(&report)?;
        }
    }
    Ok(())
}

fn print_json<T: Serialize>(value: &T) -> Result<(), CliError> {
    match serde_json::to_string_pretty(value) {
        Ok(s) => {
            println!("{s}");
            Ok(())
        }
        Err(e) => Err(CliError::new(
            "serialize",
            format!("failed to serialize JSON: {e}"),
            2,
        )),
    }
}

fn format_gb(bytes: u64) -> String {
    format!("{:.1} GB", bytes as f64 / 1024f64.powi(3))
}

fn print_map(root: &std::path::Path, report: &safai_rules::usage::UsageReport, top: usize) {
    println!(
        "{}  {} counted",
        report.root,
        format_gb(report.counted_bytes)
    );
    if root.parent().is_none() {
        if let Some(info) = disk::drive_info_for(root, drive_mount(root)) {
            let used = info.total_bytes.saturating_sub(info.free_bytes);
            println!(
                "    {} used, {} free, {} not counted (protected folders such as restore points, and file-system overhead)",
                format_gb(used),
                format_gb(info.free_bytes),
                format_gb(used.saturating_sub(report.counted_bytes)),
            );
        }
    }
    for group in &report.groups {
        println!("{:>10}  {}", format_gb(group.bytes), group.label);
        // Folders under 0.1 GB are noise at this scale.
        for folder in group
            .folders
            .iter()
            .take(top)
            .filter(|f| f.bytes >= 100 << 20)
        {
            println!("{:>22}  {}", format_gb(folder.bytes), folder.path);
        }
    }
    println!();
}

fn resolve_drive_path(mount: Option<&str>) -> Result<PathBuf, CliError> {
    if let Some(m) = mount {
        return Ok(PathBuf::from(m));
    }
    if let Some(root) = safai_rules::default_roots().into_iter().next() {
        return Ok(root);
    }
    Ok(PathBuf::from(r"C:\"))
}
