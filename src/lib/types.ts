// TypeScript mirror of the Rust data contracts (implementation-plan.md §3.5).
// Field names and casing are normative: everything crossing the IPC boundary
// is camelCase. Do not rename fields.

export type Category =
  | "packageCache"
  | "editorStorage"
  | "buildArtifact"
  | "temp"
  | "model"
  | "browser"
  | "worktree"
  | "other";

export type SafetyTier = "safe" | "review" | "caution";

export interface CleanupItem {
  id: string;
  ruleId: string;
  label: string;
  category: Category;
  tier: SafetyTier;
  path: string;
  sizeBytes: number;
  regenerates: boolean;
  lastModifiedSecs: number | null;
  note: string;
  selectedByDefault: boolean;
  /** Project context, only for dev-project artifacts (node_modules, target…). */
  dev?: DevInfo | null;
  /** Set only for removable git worktrees and duplicate clones. */
  git?: GitInfo | null;
}

/** Mirrors Rust `GitInfo`: a checkout that holds nothing unique. */
export interface GitInfo {
  kind: "worktree" | "clone";
  /** Main checkout (worktrees) or remote (clones). */
  repo: string;
  /** null = detached HEAD. */
  branch: string | null;
  merged: boolean;
  pushed: boolean;
  lastActiveSecs: number | null;
}

/** A leftover checkout Safai won't remove, and why. */
export interface KeptCheckout {
  path: string;
  branch: string | null;
  reasons: string[];
}

/** Mirrors Rust `DevInfo`: which project a dev artifact belongs to. */
export interface DevInfo {
  projectRoot: string;
  projectName: string;
  /** "React Native", "Flutter", "Rust"… */
  projectKind: string;
  /** Ecosystem of this artifact ("Node.js", "Gradle / Android"…). */
  ecosystem: string;
  /** Newest sign of work in the project (unix secs); null = unknown. */
  lastActiveSecs: number | null;
}

export interface CategoryGroup {
  category: Category;
  label: string;
  totalBytes: number;
  items: CleanupItem[];
}

export interface ScanReport {
  totalReclaimableBytes: number;
  groups: CategoryGroup[];
  scannedRoots: string[];
  warnings: string[];
  keptCheckouts?: KeptCheckout[];
}

export type ScanEvent =
  | { event: "started"; data: { roots: string[] } }
  | {
      event: "progress";
      data: {
        currentPath: string;
        foundBytes: number;
        rulesChecked: number;
        rulesTotal: number;
      };
    }
  | { event: "found"; data: { item: CleanupItem } }
  | {
      event: "finished";
      data: { totalReclaimableBytes: number; itemCount: number };
    };

export interface DeletePlanItem {
  id: string;
  path: string;
  sizeBytes: number;
  tier: SafetyTier;
  allowed: boolean;
  reason: string | null;
}

export interface DeletePlan {
  items: DeletePlanItem[];
  totalBytes: number;
  blockedCount: number;
}

export type DeleteEvent =
  | { event: "started"; data: { total: number } }
  | { event: "deleted"; data: { id: string; path: string; sizeBytes: number } }
  | { event: "skipped"; data: { id: string; path: string; reason: string } }
  | {
      event: "finished";
      data: { deleted: number; reclaimedBytes: number; skipped: number };
    };

export interface DeleteReport {
  deleted: number;
  reclaimedBytes: number;
  skipped: string[];
}

export interface DriveInfo {
  mount: string;
  freeBytes: number;
  totalBytes: number;
}

/** A fixed local volume, as reported by the backend. */
export type DriveKind = "fixed" | "removable" | "network" | "unknown";

export interface DriveEntry {
  /** Display mount, e.g. `"C:"`. */
  mount: string;
  /** Root path safe to pass to scan commands, e.g. `"C:/"`. */
  root: string;
  label: string;
  fileSystem: string;
  freeBytes: number;
  totalBytes: number;
  usedPercent: number | null;
  system: boolean;
  readable: boolean;
  kind: DriveKind;
}

/** Per-drive usage in the automation status payload. */
export interface DriveUsage {
  mount: string;
  freeBytes: number;
  totalBytes: number;
  usedPercent: number | null;
}

/** The scope the UI asks the backend to scan. */
export interface ScanRequest {
  /** Drive mounts, e.g. `["C:", "D:"]`. */
  drives: string[];
  /** Extra absolute folders. */
  folders: string[];
  /** Generic large-folder discovery. Quick = false, Deep = true. */
  deep: boolean;
}

/** The newest scan, kept by the backend across restarts. */
export interface SavedScan {
  /** Unix seconds. */
  savedAt: number;
  report: ScanReport;
}

export interface RecycleBin {
  bytes: number;
  items: number;
}

export interface ToolInfo {
  id: string;
  label: string;
  detected: boolean;
}

// ---------------------------------------------------------------------------
// Automation (scheduled / proactive maintenance)
// ---------------------------------------------------------------------------

/** How often an automatic maintenance run happens. */
export type Cadence = "manual" | "daily" | "everyThreeDays" | "weekly";

/** What caused an automation run to start. */
export type TriggerKind = "cadence" | "threshold" | "manual";

/** Where an automation run currently is. */
export type RunPhase = "idle" | "scanning" | "cleaning";

/** One entry of the cleanup rule table (for the autopilot allow-list UI). */
export interface RuleInfo {
  id: string;
  label: string;
  category: Category;
  tier: SafetyTier;
  regenerates: boolean;
  note: string;
  patternBased: boolean;
}

/** Persisted automation settings. Mirrors the Rust `ScheduleConfig`. */
export interface ScheduleConfig {
  enabled: boolean;

  // Time trigger.
  cadence: Cadence;
  /** Local hour (0–23) the cadence run prefers. */
  preferredHour: number;

  // Capacity trigger.
  thresholdEnabled: boolean;
  /** Fire when *used* space reaches this percentage. */
  thresholdPercent: number;
  /** Drive to watch, as a path. Empty = the drive holding the profile. */
  thresholdPath: string;

  // Constraints.
  runOnlyWhenIdle: boolean;
  idleMinutes: number;
  skipOnBattery: boolean;

  // What an automatic run may do.
  autoClean: boolean;
  autoCleanTiers: SafetyTier[];
  autoCleanCategories: Category[];
  /** Empty = every rule allowed by the tier + category filters. */
  autoCleanRuleIds: string[];
  maxAutoCleanBytes: number;
  toRecycleBin: boolean;

  // Inactive dev projects.
  /** Autopilot may remove node_modules/target/… from inactive projects. */
  devCleanEnabled: boolean;
  /** Days without activity before a project counts as inactive (7–365). */
  devInactiveDays: number;
  /** Autopilot may remove merged/pushed worktrees and duplicate clones. */
  worktreeCleanEnabled: boolean;

  // Presence.
  autostart: boolean;
  minimizeToTray: boolean;
  notify: boolean;
}

/** One entry in the automation audit trail. */
export interface RunRecord {
  at: number;
  trigger: TriggerKind;
  scannedItems: number;
  reclaimableBytes: number;
  cleanedItems: number;
  reclaimedBytes: number;
  autoCleaned: boolean;
  skippedItems: number;
  durationMs: number;
  error: string | null;
}

/** High-frequency progress for a run in flight. */
export interface AutomationProgress {
  phase: RunPhase;
  currentPath: string;
  foundBytes: number;
  itemCount: number;
  deleted: number;
  reclaimedBytes: number;
  skipped: number;
}

/** Everything the Automation screen needs, in one payload. */
export interface AutomationStatus {
  config: ScheduleConfig;
  lastRunAt: number | null;
  nextDueAt: number | null;
  running: boolean;
  phase: RunPhase;
  currentTrigger: TriggerKind | null;
  /** Why the scheduler is holding back, if it is. */
  deferredReason: string | null;
  history: RunRecord[];
  disk: DriveInfo | null;
  diskUsedPercent: number | null;
  /** Every watched drive, worst first. Older backends may omit it. */
  disks?: DriveUsage[];
  autostartRegistered: boolean;
  idleSecs: number;
  onBattery: boolean;
  cadenceLabel: string;
  progress: AutomationProgress;
}

// ---------------------------------------------------------------------------
// Storage map
// ---------------------------------------------------------------------------

export interface UsageGroup {
  kind: string;
  label: string;
  bytes: number;
  /** Largest first, capped by the backend. */
  folders: { path: string; bytes: number }[];
}

export interface DriveUsageMap {
  /** e.g. `"C:/"`. */
  root: string;
  countedBytes: number;
  unreadableFolders: number;
  groups: UsageGroup[];
}

export interface StorageMap {
  /** Unix seconds. */
  savedAt: number;
  drives: DriveUsageMap[];
}

export interface UsageProgress {
  bytes: number;
  files: number;
  currentPath: string;
}
