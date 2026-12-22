import { describe, expect, it } from "vitest";
import { buildReview, checkState, defaultSelection } from "./review";
import type { CleanupItem, ScanReport } from "./types";

const NOW = 1_800_000_000;
const DAY = 86_400;

const item = (id: string, over: Partial<CleanupItem> = {}): CleanupItem => ({
  id,
  ruleId: "r",
  label: id,
  category: "packageCache",
  tier: "safe",
  path: `C:/x/${id}`,
  sizeBytes: 10,
  regenerates: true,
  lastModifiedSecs: null,
  note: "",
  selectedByDefault: true,
  ...over,
});

const dev = (id: string, root: string, idle: number | null): CleanupItem =>
  item(id, {
    category: "buildArtifact",
    path: `${root}/${id}`,
    dev: {
      projectRoot: root,
      projectName: root,
      projectKind: "Rust",
      ecosystem: "Rust",
      lastActiveSecs: idle === null ? null : NOW - idle * DAY,
    },
  });

const report = (items: CleanupItem[]): ScanReport => ({
  totalReclaimableBytes: items.reduce((n, i) => n + i.sizeBytes, 0),
  groups: [
    { category: "other", label: "", totalBytes: 0, items },
  ],
  scannedRoots: [],
  warnings: [],
});

describe("buildReview", () => {
  it("orders sections by safety and drops empty ones", () => {
    const r = report([
      item("c", { tier: "caution" }),
      item("s"),
      dev("target", "D:/app", 40),
    ]);
    expect(buildReview(r, null, NOW).map((s) => s.id)).toEqual([
      "safe",
      "projects",
      "caution",
    ]);
  });

  it("never hides a caution item inside a safer group of the same category", () => {
    const r = report([item("a"), item("b", { tier: "caution" })]);
    const sections = buildReview(r, null, NOW);
    expect(sections[0].groups[0].items.map((i) => i.id)).toEqual(["a"]);
    expect(sections[1].groups[0].items.map((i) => i.id)).toEqual(["b"]);
  });

  it("puts the biggest group and item first", () => {
    const r = report([
      item("small", { sizeBytes: 1 }),
      item("big", { sizeBytes: 5 }),
      item("temp", { category: "temp", sizeBytes: 50 }),
    ]);
    const [safe] = buildReview(r, null, NOW);
    expect(safe.groups.map((g) => g.category)).toEqual(["temp", "packageCache"]);
    expect(safe.groups[1].items.map((i) => i.id)).toEqual(["big", "small"]);
    expect(safe.bytes).toBe(56);
  });

  it("filters by drive", () => {
    const r = report([item("a"), item("b", { path: "D:/b" })]);
    const [safe] = buildReview(r, "D:", NOW);
    expect(safe.groups[0].items.map((i) => i.id)).toEqual(["b"]);
  });
});

describe("defaultSelection", () => {
  it("follows the scan, but projects follow how long they were unused", () => {
    const r = report([
      item("on"),
      item("off", { selectedByDefault: false }),
      dev("old", "D:/old", 40),
      dev("new", "D:/new", 3),
      dev("unknown", "D:/unknown", null),
    ]);
    expect(defaultSelection(r, 30, NOW)).toEqual({
      on: true,
      off: false,
      old: true,
      new: false,
      unknown: false,
    });
  });
});

describe("checkState", () => {
  it("reports on, off and mixed", () => {
    const items = [item("a"), item("b")];
    expect(checkState(items, {})).toBe("off");
    expect(checkState(items, { a: true })).toBe("mixed");
    expect(checkState(items, { a: true, b: true })).toBe("on");
  });
});
