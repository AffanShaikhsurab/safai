// Global app model. A single Tauri window drives a linear flow
// (welcome -> scanning -> results -> cleaning -> done), so one shared store is
// simpler than context. It's created inside `createRoot` so the `createMemo`
// selectors have a stable owner and don't leak.

import { createEffect, createMemo, createRoot, createSignal, on } from "solid-js";
import { createStore, produce } from "solid-js/store";
import { listen } from "@tauri-apps/api/event";
import type {
  AutomationProgress,
  AutomationStatus,
  CleanupItem,
  DeleteEvent,
  DriveEntry,
  RecycleBin,
  RuleInfo,
  ScanEvent,
  ScanReport,
  ScanRequest,
  ScheduleConfig,
  StorageMap,
} from "../lib/types";
import { DEFAULT_STATS, saveStats, type LifetimeStats } from "../lib/stats";
import { formatBytes } from "../lib/format";
import { notify } from "../lib/notify";
import {
  automationStatus,
  cancelWork,
  cleanupRules,
  defaultRoots,
  deleteItems,
  lastScan,
  lastStorageMap,
  listDrives,
  mapStorage,
  recycleBin,
  runAutomationNow,
  scan,
  setAutomationConfig,
  setUiEngaged,
  stopAutomation,
} from "../lib/tauri";
import {
  mountOfPath,
  reconcileScope,
  type ScopePrefs,
} from "../lib/drives";
import {
  DEFAULT_INACTIVE_DAYS,
  groupProjects,
  selectionForThreshold,
} from "../lib/devprojects";
import { defaultSelection } from "../lib/review";
import { saveDevInactiveDays } from "../lib/prefs";
import { isUiEngaged, shouldParkAtResults } from "../lib/automation";
import {
  applyThemeClass,
  DEFAULT_SCAN_PREFS,
  DEFAULT_SKY,
  DEFAULT_THEME,
  loadScanScope,
  saveScanPrefs,
  saveScanScope,
  saveSkyPrefs,
  saveTheme,
  type ScanPrefs,
  type SkyPrefs,
  type ThemeName,
} from "../lib/prefs";

export type Phase = "welcome" | "scanning" | "results" | "cleaning" | "done";

/** Top-level navigation sections (sidebar). */
export type View = "clean" | "storage" | "automation" | "settings";

/** The Storage screen's data. Lives here so leaving it doesn't stop it. */
export interface StorageState {
  map: StorageMap | null;
  running: boolean;
  bytes: number;
  files: number;
  path: string;
}

/** A problem the user should know about, shown until dismissed. */
export interface Problem {
  title: string;
  detail: string;
}

/** A single item that couldn't be removed, with the reason why. */
export interface SkippedItem {
  id: string;
  path: string;
  reason: string;
}

export interface Progress {
  // Scan progress.
  currentPath: string;
  foundBytes: number;
  rulesChecked: number;
  rulesTotal: number;
  itemCount: number;
  // Delete progress.
  deleteTotal: number;
  deleted: number;
  reclaimedBytes: number;
  skipped: number;
  /** Details of every skipped item (path + reason) for the results view. */
  skippedItems: SkippedItem[];
}

export interface AppState {
  view: View;
  phase: Phase;
  roots: string[];
  /** Every fixed drive the backend can see. */
  drives: DriveEntry[];
  /** Mounts the user chose to scan, e.g. ["C:", "D:"]. */
  selectedDrives: string[];
  /** True when the user's selection is "every drive" (new drives auto-join). */
  allDrives: boolean;
  /** Extra folders added with the picker. */
  folders: string[];
  /** Results filter: null = all drives. */
  driveFilter: string | null;
  /** Live found bytes per mount during a scan. */
  foundByDrive: Record<string, number>;
  /** Reclaimed bytes per mount during a cleanup. */
  reclaimedByDrive: Record<string, number>;
  recycleBin: RecycleBin | null;
  problem: Problem | null;
  report: ScanReport | null;
  selected: Record<string, boolean>;
  progress: Progress;
  /** Drive snapshot from just before the most recent cleanup. */
  drivesBefore: DriveEntry[];
  /** Whether the most recent cleanup used the Recycle Bin. */
  cleanedToBin: boolean;
  /** ... and the user has emptied it since. */
  binEmptied: boolean;
  /** The user asked the running scan or cleanup to stop. */
  stopping: boolean;
  storage: StorageState;
  stats: LifetimeStats;
  theme: ThemeName;
  /** Night-sky tuning. Only meaningful for the `nebula` and `void` themes. */
  sky: SkyPrefs;
  /** UI scan preferences (persisted; never alters backend contracts). */
  deepScan: boolean;
  /** Default deletion destination: true = Recycle Bin, false = Permanent. */
  toRecycleBin: boolean;
  /**
   * Epoch ms when the current scan began (0 when idle). Lives in the store so
   * the Scanning screen's elapsed timer survives navigation — switching to
   * Dashboard and back must not reset it to 0.
   */
  scanStartedAt: number;
  /** Unix seconds when `report` was made, or null without one. */
  scannedAt: number | null;
  /**
   * Backend automation status. `null` until the first hydrate; the Automation
   * screen renders a loading state rather than guessing at defaults, since the
   * real config lives in Rust.
   */
  automation: AutomationStatus | null;
  /** The cleanup rule table, for the autopilot allow-list. Lazy-loaded. */
  rules: RuleInfo[];
  /**
   * Review-screen threshold: dev projects idle at least this many days have
   * their node_modules/target/… pre-selected (persisted).
   */
  devInactiveDays: number;
}

function emptyProgress(): Progress {
  return {
    currentPath: "",
    foundBytes: 0,
    rulesChecked: 0,
    rulesTotal: 0,
    itemCount: 0,
    deleteTotal: 0,
    deleted: 0,
    reclaimedBytes: 0,
    skipped: 0,
    skippedItems: [],
  };
}

function createAppStore() {
  const [state, setState] = createStore<AppState>({
    view: "clean",
    phase: "welcome",
    roots: [],
    drives: [],
    selectedDrives: [],
    allDrives: true,
    folders: [],
    driveFilter: null,
    foundByDrive: {},
    reclaimedByDrive: {},
    recycleBin: null,
    problem: null,
    report: null,
    selected: {},
    progress: emptyProgress(),
    drivesBefore: [],
    cleanedToBin: true,
    binEmptied: false,
    stopping: false,
    storage: { map: null, running: false, bytes: 0, files: 0, path: "" },
    stats: { ...DEFAULT_STATS },
    theme: DEFAULT_THEME,
    sky: { ...DEFAULT_SKY },
    deepScan: DEFAULT_SCAN_PREFS.deepScan,
    toRecycleBin: DEFAULT_SCAN_PREFS.toRecycleBin,
    scanStartedAt: 0,
    scannedAt: null,
    automation: null,
    rules: [],
    devInactiveDays: DEFAULT_INACTIVE_DAYS,
  });

  // Has anyone touched the window lately? See `isUiEngaged`.
  const [active, setActive] = createSignal(false);
  let lapse: ReturnType<typeof setTimeout> | undefined;
  for (const type of ["pointerdown", "keydown", "wheel"]) {
    window.addEventListener(
      type,
      () => {
        setActive(true);
        clearTimeout(lapse);
        lapse = setTimeout(() => setActive(false), 10 * 60_000);
      },
      { passive: true },
    );
  }

  // Keep the backend's view of "the user is busy" in sync with the flow, so the
  // scheduler defers instead of invalidating a live selection.
  // Best-effort: a failed IPC call here must not break navigation.
  createEffect(
    on(
      () => isUiEngaged(state.phase, state.view, active()),
      (engaged) => void setUiEngaged(engaged).catch(() => {}),
    ),
  );

  // ---- Derived index of every item across all groups (for byte math). ----
  const allItems = createMemo<CleanupItem[]>(() => {
    const report = state.report;
    if (!report) return [];
    return report.groups.flatMap((g) => g.items);
  });

  // ---- Derived selectors ----
  const selectedIds = createMemo<string[]>(() =>
    allItems()
      .filter((item) => state.selected[item.id])
      .map((item) => item.id),
  );

  const selectedCount = createMemo<number>(() => selectedIds().length);

  const reclaimableSelectedBytes = createMemo<number>(() =>
    allItems().reduce(
      (sum, item) => sum + (state.selected[item.id] ? item.sizeBytes : 0),
      0,
    ),
  );

  // ---- Dev projects ----

  /** Select dev artifacts of projects idle ≥ the threshold, deselect the rest. */
  function applyDevThreshold() {
    const projects = groupProjects(allItems(), Math.floor(Date.now() / 1000));
    const next = selectionForThreshold(projects, state.devInactiveDays);
    setState(
      produce((s) => {
        for (const [id, on] of Object.entries(next)) s.selected[id] = on;
      }),
    );
  }

  /** Change the inactivity threshold and re-apply it to the current report. */
  function setDevInactiveDays(days: number, persist = true) {
    setState("devInactiveDays", days);
    if (persist) void saveDevInactiveDays(days);
    applyDevThreshold();
  }

  // ---- Actions ----
  function setPhase(phase: Phase) {
    setState("phase", phase);
  }

  // ---- Drive scope -------------------------------------------------------

  function persistScope(scope: ScopePrefs) {
    void saveScanScope(scope);
  }

  function currentScope(): ScopePrefs {
    return {
      drives: state.selectedDrives,
      allDrives: state.allDrives,
      folders: state.folders,
    };
  }

  /**
   * Load the volumes present right now and reconcile them with the remembered
   * selection. First run selects every readable fixed drive; later runs keep
   * the exact selection, dropping drives that are no longer connected.
   */
  async function hydrateDrives() {
    try {
      const drives = await listDrives();
      // A second hydrate (Welcome + Dashboard + App can all ask) must not
      // overwrite a selection the user just made with an older store value.
      const saved =
        state.drives.length > 0
          ? {
              drives: state.selectedDrives,
              allDrives: state.allDrives,
              folders: state.folders,
            }
          : await loadScanScope();
      const reconciled = reconcileScope(drives, saved);

      setState(
        produce((s) => {
          s.drives = drives;
          s.selectedDrives = reconciled.selectedDrives;
          s.allDrives = reconciled.allDrives;
          s.folders = reconciled.folders;
        }),
      );

      if (
        !saved ||
        saved.allDrives !== reconciled.allDrives ||
        saved.drives.join("|") !== reconciled.selectedDrives.join("|") ||
        saved.folders.join("|") !== reconciled.folders.join("|")
      ) {
        persistScope({
          drives: reconciled.selectedDrives,
          allDrives: reconciled.allDrives,
          folders: reconciled.folders,
        });
      }

      // Tell the bootstrap whether this is a first run on a multi-drive
      // machine. It uses that to default to Quick: Deep discovery on a data
      // drive is the only genuinely new multi-minute cost.
      const firstMultiDriveRun =
        !saved && reconciled.selectedDrives.length > 1;

      // Non-Windows / no volume enumeration: fall back to the profile folders
      // so Safai remains usable as a folder scanner.
      if (drives.length === 0) {
        try {
          const roots = await defaultRoots();
          setState(
            produce((s) => {
              s.folders = roots;
              s.allDrives = false;
            }),
          );
        } catch {
          // Non-fatal.
        }
      }
      return firstMultiDriveRun;
    } catch (e) {
      console.error("loading drives failed", e);
      return false;
    }
  }

  function setDriveSelected(mount: string, selected: boolean) {
    setState(
      produce((s) => {
        s.selectedDrives = selected
          ? [...new Set([...s.selectedDrives, mount])]
          : s.selectedDrives.filter((m) => m !== mount);
        s.allDrives = false;
      }),
    );
    persistScope(currentScope());
  }

  function setAllDrives(selected: boolean) {
    const mounts = state.drives
      .filter((drive) => drive.readable && drive.kind === "fixed")
      .map((drive) => drive.mount);
    setState(
      produce((s) => {
        s.allDrives = selected;
        s.selectedDrives = selected ? mounts : [];
      }),
    );
    persistScope(currentScope());
  }

  function addFolder(folder: string) {
    const normalized = folder.replace(/[\\/]+$/, "");
    if (!normalized) return;
    setState(
      produce((s) => {
        if (
          !s.folders.some(
            (existing) => existing.toLowerCase() === normalized.toLowerCase(),
          )
        ) {
          s.folders.push(normalized);
        }
      }),
    );
    persistScope(currentScope());
  }

  function removeFolder(folder: string) {
    setState(
      "folders",
      state.folders.filter((f) => f !== folder),
    );
    persistScope(currentScope());
  }

  function setDriveFilter(mount: string | null) {
    setState("driveFilter", mount);
  }

  // ---- Navigation + persistent lifetime stats ----
  function setView(view: View) {
    setState("view", view);
  }

  function setStats(stats: LifetimeStats) {
    setState("stats", stats);
  }

  /** Switch the visual theme: apply the <html> class + persist the choice. */
  function setTheme(theme: ThemeName) {
    applyThemeClass(theme);
    setState("theme", theme);
    void saveTheme(theme);
  }

  /** Hydrate sky settings from persisted storage (no persist write-back). */
  function setSkyPrefs(sky: SkyPrefs) {
    setState("sky", sky);
  }

  /**
   * Patch one or more sky settings (persisted). `PixelSky` tracks `state.sky`,
   * so the canvas rebuilds as soon as this lands — no explicit repaint call.
   */
  function patchSky(patch: Partial<SkyPrefs>) {
    const next: SkyPrefs = { ...state.sky, ...patch };
    setState("sky", next);
    void saveSkyPrefs(next);
  }

  /** Hydrate scan preferences from persisted storage (no persist write-back). */
  function setScanPrefs(prefs: ScanPrefs) {
    setState(
      produce((s) => {
        s.deepScan = prefs.deepScan;
        s.toRecycleBin = prefs.toRecycleBin;
      }),
    );
  }

  /** Toggle the deep-scan preference (persisted). */
  function setDeepScan(on: boolean) {
    setState("deepScan", on);
    void saveScanPrefs({ deepScan: on, toRecycleBin: state.toRecycleBin });
  }

  /** Set the default deletion destination (persisted). */
  function setDestination(toRecycleBin: boolean) {
    setState("toRecycleBin", toRecycleBin);
    void saveScanPrefs({ deepScan: state.deepScan, toRecycleBin });
  }

  /** Record the most recent scan's headline numbers (persisted). */
  function recordScan(reclaimable: number, itemCount: number) {
    const next: LifetimeStats = {
      ...state.stats,
      lastScanReclaimable: reclaimable,
      lastScanItems: itemCount,
      lastScanAt: Math.floor(Date.now() / 1000),
    };
    setState("stats", next);
    setState("scannedAt", next.lastScanAt);
    void saveStats(next);
  }

  /** Add a completed cleanup to the lifetime totals (persisted). */
  function recordCleanup(reclaimedBytes: number) {
    const prev = state.stats;
    const next: LifetimeStats = {
      ...prev,
      lifetimeReclaimedBytes: prev.lifetimeReclaimedBytes + reclaimedBytes,
      cleanupCount: prev.cleanupCount + 1,
      lastCleanupAt: Math.floor(Date.now() / 1000),
    };
    setState("stats", next);
    void saveStats(next);
  }

  /** Reset progress + report state before starting a new scan. */
  function beginScan(request: ScanRequest) {
    setState(
      produce((s) => {
        s.roots = [...request.drives, ...request.folders];
        s.report = null;
        s.selected = {};
        s.progress = emptyProgress();
        s.scanStartedAt = Date.now();
        s.phase = "scanning";
        s.stopping = false;
        s.problem = null;
        s.driveFilter = null;
        s.foundByDrive = {};
        s.reclaimedByDrive = {};
      }),
    );
  }

  // A scan streams thousands of findings. Applying each one would re-render the
  // screen per item, so they are collected and applied ten times a second.
  let pending: CleanupItem[] = [];
  let flushTimer: ReturnType<typeof setTimeout> | null = null;

  function flushFound() {
    if (flushTimer !== null) clearTimeout(flushTimer);
    flushTimer = null;
    const items = pending;
    pending = [];
    if (items.length === 0) return;
    setState(
      produce((s) => {
        s.progress.itemCount += items.length;
        for (const item of items) {
          const mount = mountOfPath(item.path) ?? "other";
          s.foundByDrive[mount] = (s.foundByDrive[mount] ?? 0) + item.sizeBytes;
        }
      }),
    );
  }

  /** Consume a streamed scan event; keeps the scanning screen live. */
  function applyScanEvent(event: ScanEvent) {
    switch (event.event) {
      case "started":
        setState("roots", event.data.roots);
        break;
      case "progress":
        setState(
          produce((s) => {
            s.progress.currentPath = event.data.currentPath;
            s.progress.foundBytes = event.data.foundBytes;
            s.progress.rulesChecked = event.data.rulesChecked;
            s.progress.rulesTotal = event.data.rulesTotal;
          }),
        );
        break;
      case "found":
        pending.push(event.data.item);
        flushTimer ??= setTimeout(flushFound, 100);
        break;
      case "finished":
        flushFound();
        setState(
          produce((s) => {
            s.progress.foundBytes = event.data.totalReclaimableBytes;
            s.progress.itemCount = event.data.itemCount;
          }),
        );
        break;
    }
  }

  /** Show `report` with the usual boxes ticked. */
  function adoptReport(report: ScanReport) {
    const now = Math.floor(Date.now() / 1000);
    setState(
      produce((s) => {
        s.report = report;
        s.selected = defaultSelection(report, s.devInactiveDays, now);
      }),
    );
  }

  /** Store a finished scan and move on to the results. */
  function setReport(report: ScanReport) {
    adoptReport(report);
    setPhase("results");
    const itemCount = report.groups.reduce((n, g) => n + g.items.length, 0);
    recordScan(report.totalReclaimableBytes, itemCount);
    void notify(
      "Scan finished",
      itemCount > 0
        ? `${formatBytes(reclaimableSelectedBytes())} is ready to free up. Nothing is deleted until you say so.`
        : "Nothing to clean up. Your drives are tidy.",
    );
  }

  /** Bring back the last scan on launch, unless a new one already started. */
  async function hydrateLastReport() {
    try {
      const saved = await lastScan();
      if (!saved || state.report || state.phase !== "welcome") return;
      if (
        saved.report.groups.length === 0 &&
        !saved.report.keptCheckouts?.length
      ) {
        return;
      }
      adoptReport(saved.report);
      setState("scannedAt", saved.savedAt);
      setPhase("results");
    } catch (e) {
      console.error("loading the last scan failed", e);
    }
  }

  async function binWasEmptied() {
    setState("binEmptied", true);
    await hydrateDrives();
  }

  async function refreshRecycleBin() {
    try {
      setState("recycleBin", await recycleBin());
    } catch {
      setState("recycleBin", null);
    }
  }

  /** Load the map from last time, once. */
  async function hydrateStorage() {
    if (state.storage.map || state.storage.running) return;
    try {
      const map = await lastStorageMap();
      if (map && !state.storage.running) setState("storage", "map", map);
    } catch (e) {
      console.error("loading the storage map failed", e);
    }
  }

  async function runStorageMap() {
    if (state.storage.running) return;
    setState("stopping", false);
    setState("storage", { running: true, bytes: 0, files: 0, path: "" });
    const mounts = state.drives.filter((d) => d.readable).map((d) => d.mount);
    try {
      const map = await mapStorage(mounts, (p) =>
        setState("storage", {
          bytes: p.bytes,
          files: p.files,
          path: p.currentPath,
        }),
      );
      if (map) setState("storage", "map", map);
    } catch (e) {
      showProblem("Couldn't measure your drives", e);
    } finally {
      setState("storage", "running", false);
      setState("stopping", false);
    }
  }

  function showProblem(title: string, error: unknown) {
    setState("problem", {
      title,
      detail: error instanceof Error ? error.message : String(error),
    });
  }

  function dismissProblem() {
    setState("problem", null);
  }

  /**
   * Orchestrate a full scan. Owned by the store (not a screen component) so the
   * in-flight scan survives navigation between views — switching to Dashboard
   * and back never cancels or loses the run. Cancellation is explicit only
   * (via the Scanning screen's Stop/Cancel buttons calling `cancel_scan`).
   */
  async function runScan() {
    // Guard against starting a second scan while one is already running.
    if (state.phase === "scanning") return;
    if (state.selectedDrives.length === 0 && state.folders.length === 0) {
      return;
    }

    const request: ScanRequest = {
      drives: [...state.selectedDrives],
      folders: [...state.folders],
      deep: state.deepScan,
    };
    discardScan = false;
    beginScan(request);
    try {
      const report = await scan(request, applyScanEvent);
      if (discardScan) setPhase("welcome");
      else setReport(report);
    } catch (e) {
      console.error("scan failed", e);
      showProblem("The scan stopped because of an error", e);
      setPhase("welcome");
    }
  }

  let discardScan = false;

  /**
   * Stop the running scan or cleanup. The screen changes once the backend has
   * really stopped, so a new scan can't collide with the old one.
   */
  async function stop(discard = false) {
    if (state.stopping) return;
    discardScan = discard;
    setState("stopping", true);
    try {
      await cancelWork(discard);
    } catch (e) {
      setState("stopping", false);
      showProblem("Couldn't stop", e);
    }
  }

  /** Ids the backend confirmed gone in the current cleanup. */
  const removed = new Set<string>();

  /**
   * Drop what a cleanup really removed from the results. Skipped items, and
   * ones never reached because it was stopped, are still on disk and stay.
   */
  function pruneReportAfterClean() {
    if (removed.size === 0) return;
    setState(
      produce((s) => {
        const report = s.report;
        if (!report) return;
        for (const group of report.groups) {
          group.items = group.items.filter((item) => !removed.has(item.id));
          group.totalBytes = group.items.reduce(
            (sum, item) => sum + item.sizeBytes,
            0,
          );
        }
        report.groups = report.groups.filter((group) => group.items.length > 0);
        report.totalReclaimableBytes = report.groups.reduce(
          (sum, group) => sum + group.totalBytes,
          0,
        );
        for (const id of removed) delete s.selected[id];
      }),
    );
  }

  /**
   * Orchestrate a full cleanup. Also store-owned so it survives navigation:
   * the deletion keeps streaming into the store even if the user switches
   * views mid-clean, and lands on Done when finished.
   */
  async function runClean(ids: string[], toRecycleBin: boolean) {
    if (ids.length === 0) return;
    if (state.phase === "cleaning") return;

    beginClean(ids.length, toRecycleBin);
    try {
      setState("drivesBefore", await listDrives().catch(() => state.drives));
      // Starting the delete clears the stop flag, so an early Stop is kept here.
      if (!state.stopping) {
        await deleteItems(ids, toRecycleBin, applyDeleteEvent);
      }
      const after = await listDrives().catch(() => null);
      if (after) setState("drives", after);
      setPhase("done");
    } catch (e) {
      console.error("delete failed", e);
      showProblem("The cleanup stopped because of an error", e);
      setPhase("results");
    } finally {
      pruneReportAfterClean();
      void refreshRecycleBin();
    }
  }

  function toggleItem(id: string, on: boolean) {
    setState("selected", id, on);
  }

  /** Tick or untick several items at once. */
  function toggleItems(items: CleanupItem[], on: boolean) {
    setState(
      produce((s) => {
        for (const item of items) s.selected[item.id] = on;
      }),
    );
  }

  /** Reset delete counters and enter the cleaning phase. */
  function beginClean(total: number, toBin: boolean) {
    removed.clear();
    setState(
      produce((s) => {
        s.progress.deleteTotal = total;
        s.progress.deleted = 0;
        s.progress.reclaimedBytes = 0;
        s.progress.skipped = 0;
        s.progress.skippedItems = [];
        s.reclaimedByDrive = {};
        s.progress.currentPath = "";
        s.cleanedToBin = toBin;
        s.binEmptied = false;
        s.stopping = false;
        s.phase = "cleaning";
      }),
    );
  }

  /** Consume a streamed delete event; keeps the cleaning screen live. */
  function applyDeleteEvent(event: DeleteEvent) {
    switch (event.event) {
      case "started":
        setState("progress", "deleteTotal", event.data.total);
        break;
      case "deleted":
        removed.add(event.data.id);
        // Events may still trickle in after the command itself returned.
        if (state.phase !== "cleaning") pruneReportAfterClean();
        setState(
          produce((s) => {
            s.progress.deleted += 1;
            s.progress.reclaimedBytes += event.data.sizeBytes;
            s.progress.currentPath = event.data.path;
            const mount = mountOfPath(event.data.path) ?? "other";
            s.reclaimedByDrive[mount] =
              (s.reclaimedByDrive[mount] ?? 0) + event.data.sizeBytes;
          }),
        );
        break;
      case "skipped":
        setState(
          produce((s) => {
            s.progress.skipped += 1;
            s.progress.currentPath = event.data.path;
            s.progress.skippedItems.push({
              id: event.data.id,
              path: event.data.path,
              reason: event.data.reason,
            });
          }),
        );
        break;
      case "finished":
        setState(
          produce((s) => {
            s.progress.deleted = event.data.deleted;
            s.progress.reclaimedBytes = event.data.reclaimedBytes;
            s.progress.skipped = event.data.skipped;
          }),
        );
        // Fold this cleanup into the persisted lifetime totals.
        recordCleanup(event.data.reclaimedBytes);
        void notify(
          "Cleanup finished",
          `Removed ${formatBytes(event.data.reclaimedBytes)}${
            event.data.skipped > 0 ? `, ${event.data.skipped} skipped` : ""
          }.`,
        );
        break;
    }
  }

  /** Back to the start screen. The last results stay available. */
  function reset() {
    setPhase("welcome");
    setState("driveFilter", null);
  }

  // -----------------------------------------------------------------------
  // Automation
  // -----------------------------------------------------------------------

  /**
   * Adopt a report produced by a background automation run.
   *
   * Never changes `view`: automation runs while the user is doing something
   * else, and yanking them onto another screen would be hostile. It does park
   * the flow at `results` when they aren't mid-task, so opening Clean lands
   * straight on the review list with everything ready to free — one click from
   * a notification to reclaimed space.
   */
  function applyAutomationReport(report: ScanReport) {
    adoptReport(report);
    if (shouldParkAtResults(state.phase, report)) setPhase("results");

    const itemCount = report.groups.reduce((n, g) => n + g.items.length, 0);
    recordScan(report.totalReclaimableBytes, itemCount);
  }

  function setAutomation(status: AutomationStatus) {
    setState("automation", status);
  }

  /** Merge the high-frequency progress payload into the cached status. */
  function applyAutomationProgress(progress: AutomationProgress) {
    setState(
      produce((s) => {
        if (!s.automation) return;
        s.automation.progress = progress;
        s.automation.phase = progress.phase;
        s.automation.running = progress.phase !== "idle";
      }),
    );
  }

  /** Fetch the current automation status (and the rule table, once). */
  async function hydrateAutomation() {
    try {
      setAutomation(await automationStatus());
    } catch (e) {
      console.error("automation status failed", e);
    }
    if (state.rules.length === 0) {
      try {
        setState("rules", await cleanupRules());
      } catch {
        // Non-fatal: the allow-list UI degrades to category-level control.
      }
    }
  }

  /**
   * Subscribe to backend automation events. Returns an unsubscribe function;
   * call it if the app ever tears the store down.
   */
  async function initAutomationListeners(): Promise<() => void> {
    const unlisteners = await Promise.all([
      listen<AutomationStatus>("automation://status", (e) =>
        setAutomation(e.payload),
      ),
      listen<AutomationProgress>("automation://progress", (e) =>
        applyAutomationProgress(e.payload),
      ),
      listen<ScanReport>("automation://report", (e) =>
        applyAutomationReport(e.payload),
      ),
    ]);
    return () => unlisteners.forEach((un) => un());
  }

  /**
   * Patch the automation config. The backend sanitizes and returns the result,
   * so the store adopts the response rather than the optimistic patch — that
   * way a clamped value or a refused tier shows up in the UI immediately.
   */
  function patchAutomation(patch: Partial<ScheduleConfig>): Promise<void> {
    // One at a time: each save sends the whole config, so a second click must
    // build on the first one's result instead of undoing it.
    saving = saving.then(async () => {
      const current = state.automation?.config;
      if (!current) return;
      try {
        setAutomation(await setAutomationConfig({ ...current, ...patch }));
      } catch (e) {
        showProblem("That setting wasn't saved", e);
        await hydrateAutomation();
      }
    });
    return saving;
  }
  let saving: Promise<void> = Promise.resolve();

  /** Kick off an automation run immediately. */
  async function triggerAutomationRun() {
    try {
      await runAutomationNow();
    } catch (e) {
      showProblem("Couldn't start the cleanup", e);
    }
  }

  /** Ask the running automation run to stop. */
  async function haltAutomationRun() {
    try {
      await stopAutomation();
    } catch (e) {
      showProblem("Couldn't stop the cleanup", e);
    }
  }

  return {
    state,
    // scan lifecycle
    beginScan,
    applyScanEvent,
    setReport,
    runScan,
    stop,
    hydrateLastReport,
    refreshRecycleBin,
    binWasEmptied,
    hydrateStorage,
    runStorageMap,
    showProblem,
    dismissProblem,
    // clean lifecycle
    beginClean,
    applyDeleteEvent,
    runClean,
    // selection
    toggleItem,
    toggleItems,
    setDevInactiveDays,
    // drives
    hydrateDrives,
    setDriveSelected,
    setAllDrives,
    addFolder,
    removeFolder,
    setDriveFilter,
    // navigation + stats
    setView,
    setStats,
    setTheme,
    setSkyPrefs,
    patchSky,
    setScanPrefs,
    setDeepScan,
    setDestination,
    recordScan,
    recordCleanup,
    // automation
    hydrateAutomation,
    initAutomationListeners,
    patchAutomation,
    triggerAutomationRun,
    haltAutomationRun,
    // misc
    setPhase,
    reset,
    // derived selectors
    selectedIds,
    selectedCount,
    reclaimableSelectedBytes,
  };
}

// Single shared instance for the whole app.
export const appStore = createRoot(createAppStore);

export type AppStore = ReturnType<typeof createAppStore>;
