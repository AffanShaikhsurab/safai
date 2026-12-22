// Typed wrappers over the Tauri command API (implementation-plan.md §4).
// Screens/components never touch raw command names or arg shapes — they go
// through these helpers. All argument keys are camelCase to match the Rust
// commands' serde `rename_all = "camelCase"`.

import { invoke, Channel } from "@tauri-apps/api/core";
import { open } from "@tauri-apps/plugin-dialog";
import type {
  AutomationStatus,
  DeleteEvent,
  DeletePlan,
  DeleteReport,
  DriveEntry,
  RecycleBin,
  RuleInfo,
  SavedScan,
  ScanEvent,
  ScanReport,
  ScanRequest,
  ScheduleConfig,
  StorageMap,
  UsageProgress,
} from "./types";

/**
 * Run a rules-based scan over the selected drives/folders. Streams
 * `ScanEvent`s to `onEvent` while running and resolves with the full
 * `ScanReport` when the backend finishes.
 */
export function scan(
  request: ScanRequest,
  onEvent: (event: ScanEvent) => void,
): Promise<ScanReport> {
  const channel = new Channel<ScanEvent>();
  channel.onmessage = onEvent;
  return invoke<ScanReport>("scan", { request, onEvent: channel });
}

/**
 * Ask the scan, cleanup or storage check in flight to stop. With `discard`, a
 * scan's findings so far are thrown away instead of becoming the last results.
 */
export function cancelWork(discard: boolean): Promise<void> {
  return invoke<void>("cancel_scan", { discard });
}

/** Dry-run: validate + size the selected items before any deletion. */
export function previewDelete(ids: string[]): Promise<DeletePlan> {
  return invoke<DeletePlan>("preview_delete", { ids });
}

/**
 * Delete the selected items (Recycle Bin by default). Streams `DeleteEvent`s to
 * `onEvent` and resolves with a `DeleteReport`.
 */
export function deleteItems(
  ids: string[],
  toRecycleBin: boolean,
  onEvent: (event: DeleteEvent) => void,
): Promise<DeleteReport> {
  const channel = new Channel<DeleteEvent>();
  channel.onmessage = onEvent;
  return invoke<DeleteReport>("delete", { ids, toRecycleBin, onEvent: channel });
}

/** Reveal a path in the system file explorer. */
export function openPath(path: string): Promise<void> {
  return invoke<void>("open_path", { path });
}

/** The newest scan the backend can still act on, or null. */
export function lastScan(): Promise<SavedScan | null> {
  return invoke<SavedScan | null>("last_scan");
}

/** What the Recycle Bin holds, or null when Windows won't say. */
export function recycleBin(): Promise<RecycleBin | null> {
  return invoke<RecycleBin | null>("recycle_bin");
}

/** Permanently empty the Recycle Bin. Always ask the user first. */
export function emptyRecycleBin(): Promise<void> {
  return invoke<void>("empty_recycle_bin");
}

/**
 * Measure what fills each drive. Read-only, takes minutes on a full drive.
 * Resolves to null when stopped with `cancelWork`.
 */
export function mapStorage(
  drives: string[],
  onProgress: (progress: UsageProgress) => void,
): Promise<StorageMap | null> {
  const channel = new Channel<UsageProgress>();
  channel.onmessage = onProgress;
  return invoke<StorageMap | null>("map_storage", {
    drives,
    onProgress: channel,
  });
}

/** The storage map from last time, or null. */
export function lastStorageMap(): Promise<StorageMap | null> {
  return invoke<StorageMap | null>("last_storage_map");
}

/** Suggested scan roots (home, known cache dirs). */
export function defaultRoots(): Promise<string[]> {
  return invoke<string[]>("default_roots");
}

/** Every readable fixed drive, with label and free space. */
export function listDrives(): Promise<DriveEntry[]> {
  return invoke<DriveEntry[]>("list_drives");
}

/**
 * Open a native folder picker that allows more than one folder.
 * Returns an empty array when the user cancels.
 */
export async function pickFolders(): Promise<string[]> {
  const selected = await open({ directory: true, multiple: true });
  if (typeof selected === "string") return [selected];
  return Array.isArray(selected) ? selected : [];
}

// ---------------------------------------------------------------------------
// Automation
// ---------------------------------------------------------------------------

/** The cleanup rule table, for the autopilot allow-list UI. */
export function cleanupRules(): Promise<RuleInfo[]> {
  return invoke<RuleInfo[]>("cleanup_rules");
}

/** Current automation config, schedule and audit trail. */
export function automationStatus(): Promise<AutomationStatus> {
  return invoke<AutomationStatus>("automation_status");
}

/**
 * Persist a new automation config. The backend sanitizes the input (clamping
 * ranges, refusing to auto-clean `caution` items) and returns the resulting
 * status, so always trust the response over the value you sent.
 */
export function setAutomationConfig(
  config: ScheduleConfig,
): Promise<AutomationStatus> {
  return invoke<AutomationStatus>("set_automation_config", { config });
}

/** Queue an immediate automation run, bypassing cadence and constraints. */
export function runAutomationNow(): Promise<void> {
  return invoke<void>("run_automation_now");
}

/** Ask the in-flight automation run to wind down. */
export function stopAutomation(): Promise<void> {
  return invoke<void>("stop_automation");
}

/**
 * Tell the backend whether the user is mid-flow in the Clean screens. While
 * engaged, automation holds off rather than replacing the scan results their
 * selection is built from.
 */
export function setUiEngaged(engaged: boolean): Promise<void> {
  return invoke<void>("set_ui_engaged", { engaged });
}

/** Park the window in the tray. */
export function hideToTray(): Promise<void> {
  return invoke<void>("hide_to_tray");
}
