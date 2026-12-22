// Sample data for `npm run dev` in a plain browser, so the interface can be
// worked on without building the app. Never part of a release build.
//
// Add ?empty, ?fail or ?slow to the address to see those states.

import { emit } from "@tauri-apps/api/event";
import { mockIPC } from "@tauri-apps/api/mocks";
import type {
  AutomationStatus,
  Category,
  CleanupItem,
  SafetyTier,
  ScanEvent,
  ScanReport,
} from "../lib/types";

const GB = 1024 ** 3;
const DAY = 86_400;
const now = () => Math.floor(Date.now() / 1000);
const wait = (ms: number) => new Promise((r) => setTimeout(r, ms));
const flag = (name: string) => new URLSearchParams(location.search).has(name);

let nextId = 0;
const item = (
  label: string,
  category: Category,
  tier: SafetyTier,
  path: string,
  gb: number,
  over: Partial<CleanupItem> = {},
): CleanupItem => ({
  id: `item-${nextId++}`,
  ruleId: "sample",
  label,
  category,
  tier,
  path,
  sizeBytes: Math.round(gb * GB),
  regenerates: tier === "safe",
  lastModifiedSecs: now() - 20 * DAY,
  note: "Downloaded again the next time it's needed.",
  selectedByDefault: tier === "safe",
  ...over,
});

const project = (name: string, kind: string, folder: string, gb: number, idle: number | null) =>
  item(folder, "buildArtifact", "safe", `D:/Code/${name}/${folder}`, gb, {
    note: "One install or build brings it back.",
    dev: {
      projectRoot: `D:/Code/${name}`,
      projectName: name,
      projectKind: kind,
      ecosystem: kind,
      lastActiveSecs: idle === null ? null : now() - idle * DAY,
    },
  });

const items: CleanupItem[] = flag("empty")
  ? []
  : [
      item("npm cache", "packageCache", "safe", "C:/Users/me/AppData/Local/npm-cache", 3.7),
      item("Gradle caches", "packageCache", "safe", "C:/Users/me/.gradle/caches", 2.1),
      item("pip cache", "packageCache", "safe", "C:/Users/me/AppData/Local/pip/cache", 0.8),
      item("Windows temp files", "temp", "safe", "C:/Users/me/AppData/Local/Temp", 9.5),
      item("Playwright browsers", "browser", "safe", "C:/Users/me/AppData/Local/ms-playwright", 1.4),
      project("old-shop", "React", "node_modules", 1.2, 140),
      project("old-shop", "React", ".next", 0.6, 140),
      project("chess-engine", "Rust", "target", 6.2, 75),
      project("notes-app", "Flutter", "build", 0.9, 12),
      project("mystery", "Node.js", "node_modules", 0.3, null),
      item("Phone update files", "temp", "review", "C:/ProgramData/Apple/iPhone-Temporary-Files", 21.7),
      ...Array.from({ length: 60 }, (_, i) =>
        item(`feature-${i + 1}`, "worktree", "review", `D:/worktrees/feature-${i + 1}`, 0.6 - i * 0.008, {
          note: "Nothing uncommitted. Its commits are pushed.",
        }),
      ),
      item("pnpm store", "packageCache", "caution", "C:/dev-cache/pnpm-store", 19.4, {
        note: "Shared with your installed projects, so removing it may free less.",
      }),
      item("Llama 3 8B", "model", "caution", "C:/Users/me/.ollama/models", 4.7),
      item("Editor workspaces", "editorStorage", "caution", "C:/Users/me/AppData/Roaming/Code/User/workspaceStorage", 3.3),
    ];

function buildReport(): ScanReport {
  const groups = new Map<Category, CleanupItem[]>();
  for (const it of items) groups.set(it.category, [...(groups.get(it.category) ?? []), it]);
  return {
    totalReclaimableBytes: items.reduce((n, i) => n + i.sizeBytes, 0),
    groups: [...groups].map(([category, list]) => ({
      category,
      label: category,
      totalBytes: list.reduce((n, i) => n + i.sizeBytes, 0),
      items: list,
    })),
    scannedRoots: ["C:/", "D:/"],
    warnings: flag("empty") ? [] : ["Could not read C:/Users/me/locked"],
    keptCheckouts: flag("empty")
      ? []
      : [
          { path: "D:/worktrees/login-redesign", branch: "login", reasons: ["3 uncommitted changes"] },
          { path: "D:/worktrees/api-v2", branch: "api-v2", reasons: ["6 commits not pushed", "a unique .env file"] },
        ],
  };
}

const kinds: [string, string, number][] = [
  ["agentsAndEditors", "Coding agents and editors", 74.9],
  ["apps", "Installed apps", 54.1],
  ["media", "Photos and videos", 45.5],
  ["worktrees", "Git worktrees", 34.3],
  ["appData", "Other app data", 34],
  ["packageCaches", "Package caches", 32.7],
  ["windows", "Windows", 25.2],
  ["containers", "Containers", 23.2],
  ["phoneFiles", "Phone backups and updates", 21.7],
  ["other", "Everything else", 20.5],
  ["dependencies", "Project dependencies", 10.2],
  ["browsers", "Browsers", 9.7],
  ["temp", "Temporary files", 9.5],
  ["recycleBin", "Recycle Bin", 0.5],
];

const usage = (root: string, scale: number) => ({
  root,
  countedBytes: kinds.reduce((n, k) => n + k[2] * scale * GB, 0),
  unreadableFolders: 4,
  groups: kinds.map(([kind, label, gb]) => ({
    kind,
    label,
    bytes: gb * scale * GB,
    folders: [0.4, 0.22, 0.12, 0.08, 0.05].map((share, i) => ({
      path: `${root}Users/me/some/long/path/to/${kind}/folder-${i + 1}`,
      bytes: gb * scale * GB * share,
    })),
  })),
});

const automation: AutomationStatus = {
  config: {
    enabled: false,
    cadence: "weekly",
    preferredHour: 2,
    thresholdEnabled: true,
    thresholdPercent: 90,
    thresholdPath: "",
    runOnlyWhenIdle: true,
    idleMinutes: 10,
    skipOnBattery: true,
    autoClean: false,
    autoCleanTiers: ["safe"],
    autoCleanCategories: ["packageCache", "temp"],
    autoCleanRuleIds: [],
    maxAutoCleanBytes: 20 * GB,
    toRecycleBin: true,
    devCleanEnabled: true,
    devInactiveDays: 30,
    worktreeCleanEnabled: false,
    autostart: false,
    minimizeToTray: true,
    notify: true,
  },
  lastRunAt: null,
  nextDueAt: now() + DAY,
  running: false,
  phase: "idle",
  currentTrigger: null,
  deferredReason: null,
  history: [
    { at: now() - DAY, trigger: "cadence", scannedItems: 40, reclaimableBytes: 30 * GB, cleanedItems: 6, reclaimedBytes: 8 * GB, autoCleaned: true, skippedItems: 1, durationMs: 90_000, error: null },
  ],
  disk: null,
  diskUsedPercent: 97.6,
  disks: [],
  autostartRegistered: false,
  idleSecs: 0,
  onBattery: false,
  cadenceLabel: "Weekly",
  progress: { phase: "idle", currentPath: "", foundBytes: 0, itemCount: 0, deleted: 0, reclaimedBytes: 0, skipped: 0 },
};

export function installMock(): void {
  const store = new Map<string, unknown>();
  let cancelled = false;
  let saved: { savedAt: number; report: ScanReport } | null = null;
  let map: unknown = null;
  let free = 11.4;
  let bin = 12.3;
  const pace = flag("slow") ? 900 : 60;

  type Send<T> = { onmessage: (message: T) => void };
  const handlers: Record<string, (args: any) => unknown> = {
    list_drives: () => [
      { mount: "C:", root: "C:/", label: "Windows", fileSystem: "NTFS", freeBytes: free * GB, totalBytes: 475.5 * GB, usedPercent: 100 - (free / 475.5) * 100, system: true, readable: true, kind: "fixed" },
      { mount: "D:", root: "D:/", label: "DEV", fileSystem: "NTFS", freeBytes: 76 * GB, totalBytes: 224 * GB, usedPercent: 66, system: false, readable: true, kind: "fixed" },
    ],
    default_roots: () => ["C:/Users/me"],
    last_scan: () => saved,
    last_storage_map: () => map,
    recycle_bin: () => ({ bytes: bin * GB, items: 412 }),
    empty_recycle_bin: async () => {
      await wait(800);
      free += bin;
      bin = 0;
    },
    cancel_scan: () => void (cancelled = true),
    scan: async ({ onEvent }: { onEvent: Send<ScanEvent> }) => {
      cancelled = false;
      const report = buildReport();
      if (flag("fail")) throw "The drive was disconnected.";
      let found = 0;
      for (const [i, it] of items.entries()) {
        if (cancelled) break;
        await wait(pace);
        found += it.sizeBytes;
        onEvent.onmessage({ event: "found", data: { item: it } });
        onEvent.onmessage({ event: "progress", data: { currentPath: it.path, foundBytes: found, rulesChecked: i + 1, rulesTotal: items.length } });
      }
      saved = { savedAt: now(), report };
      return report;
    },
    preview_delete: async ({ ids }: { ids: string[] }) => {
      await wait(flag("slow") ? 4000 : 700);
      const plan = items
        .filter((i) => ids.includes(i.id))
        .map((i, n) => ({ id: i.id, path: i.path, sizeBytes: i.sizeBytes, tier: i.tier, allowed: n !== 1, reason: n === 1 ? "In use by another program" : null }));
      return {
        items: plan,
        totalBytes: plan.reduce((n, i) => n + (i.allowed ? i.sizeBytes : 0), 0),
        blockedCount: plan.filter((i) => !i.allowed).length,
      };
    },
    delete: async ({ ids, toRecycleBin, onEvent }: { ids: string[]; toRecycleBin: boolean; onEvent: Send<unknown> }) => {
      cancelled = false;
      let deleted = 0;
      let reclaimedBytes = 0;
      const skipped: string[] = [];
      onEvent.onmessage({ event: "started", data: { total: ids.length } });
      for (const [n, id] of ids.entries()) {
        if (cancelled) break;
        await wait(pace * 4);
        const it = items.find((i) => i.id === id)!;
        if (n === 1) {
          skipped.push(it.path);
          onEvent.onmessage({ event: "skipped", data: { id, path: it.path, reason: "In use by another program" } });
        } else {
          deleted += 1;
          reclaimedBytes += it.sizeBytes;
          onEvent.onmessage({ event: "deleted", data: { id, path: it.path, sizeBytes: it.sizeBytes } });
        }
      }
      if (toRecycleBin) bin += reclaimedBytes / GB;
      else free += reclaimedBytes / GB;
      onEvent.onmessage({ event: "finished", data: { deleted, reclaimedBytes, skipped: skipped.length } });
      return { deleted, reclaimedBytes, skipped };
    },
    map_storage: async ({ onProgress }: { onProgress: Send<unknown> }) => {
      cancelled = false;
      for (let i = 1; i <= 30; i++) {
        if (cancelled) return null;
        await wait(pace);
        onProgress.onmessage({ bytes: i * 20 * GB, files: i * 91_000, currentPath: `C:/Users/me/folder-${i}` });
      }
      map = { savedAt: now(), drives: [usage("C:/", 1), usage("D:/", 0.35)] };
      return map;
    },
    automation_status: () => ({ ...automation }),
    set_automation_config: ({ config }: { config: AutomationStatus["config"] }) => {
      if (flag("fail")) throw "The settings file is read-only.";
      automation.config = JSON.parse(JSON.stringify(config));
      return { ...automation };
    },
    run_automation_now: () => void emit("automation://status", automation),
    cleanup_rules: () => [
      { id: "npm", label: "npm cache", category: "packageCache", tier: "safe", regenerates: true, note: "Downloaded again when needed.", patternBased: false },
    ],
    "plugin:store|load": () => 1,
    "plugin:store|get": ({ key }: { key: string }) => [store.get(key) ?? null, store.has(key)],
    "plugin:store|set": ({ key, value }: { key: string; value: unknown }) => void store.set(key, value),
    "plugin:event|listen": () => 1,
    "plugin:notification|is_permission_granted": () => true,
  };

  mockIPC((cmd, args) => handlers[cmd]?.(args as any) ?? null);
}
