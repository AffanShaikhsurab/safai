// How scan results are arranged for review.
//
// The question on that screen is "can I delete this?", so findings are split by
// how safe they are first and by what they are second. Pure data in, data out:
// which boxes are ticked is deliberately not part of this, so ticking one
// doesn't rebuild the list.

import {
  groupProjects,
  isDevItem,
  isInactive,
  type DevProject,
} from "./devprojects";
import { filterByDrive } from "./drives";
import type { Category, CleanupItem, SafetyTier, ScanReport } from "./types";

export type SectionId = "safe" | "projects" | "review" | "caution";

export interface ReviewGroup {
  /** Unique and stable, so an opened group stays open. */
  key: string;
  category: Category;
  bytes: number;
  items: CleanupItem[];
}

export interface ReviewSection {
  id: SectionId;
  bytes: number;
  groups: ReviewGroup[];
  /** Only filled for the `projects` section, longest unused first. */
  projects: DevProject[];
}

const TIERS: SafetyTier[] = ["safe", "review", "caution"];

const sum = (items: CleanupItem[]) =>
  items.reduce((n, item) => n + item.sizeBytes, 0);

function tierSection(tier: SafetyTier, items: CleanupItem[]): ReviewSection {
  const byCategory = new Map<Category, CleanupItem[]>();
  for (const item of items) {
    if (item.tier !== tier || isDevItem(item)) continue;
    const list = byCategory.get(item.category);
    if (list) list.push(item);
    else byCategory.set(item.category, [item]);
  }
  const groups = [...byCategory].map(([category, list]) => ({
    key: `${tier}:${category}`,
    category,
    bytes: sum(list),
    items: list.sort((a, b) => b.sizeBytes - a.sizeBytes),
  }));
  groups.sort((a, b) => b.bytes - a.bytes);
  return {
    id: tier,
    bytes: groups.reduce((n, g) => n + g.bytes, 0),
    groups,
    projects: [],
  };
}

/** Non-empty sections, safest first. `drive` null means every drive. */
export function buildReview(
  report: ScanReport,
  drive: string | null,
  nowSecs: number,
): ReviewSection[] {
  const items = filterByDrive(
    report.groups.flatMap((g) => g.items),
    drive,
  );
  const projects = groupProjects(items.filter(isDevItem), nowSecs);
  const [safe, review, caution] = TIERS.map((tier) => tierSection(tier, items));
  const dev: ReviewSection = {
    id: "projects",
    bytes: projects.reduce((n, p) => n + p.totalBytes, 0),
    groups: [],
    projects,
  };
  return [safe, dev, review, caution].filter(
    (s) => s.groups.length > 0 || s.projects.length > 0,
  );
}

/**
 * Ids ticked when results arrive: whatever the scan pre-selected, except dev
 * projects, which follow the "not used for N days" choice.
 */
export function defaultSelection(
  report: ScanReport,
  inactiveDays: number,
  nowSecs: number,
): Record<string, boolean> {
  const items = report.groups.flatMap((g) => g.items);
  const out: Record<string, boolean> = {};
  for (const item of items) out[item.id] = item.selectedByDefault;
  for (const project of groupProjects(items.filter(isDevItem), nowSecs)) {
    const on = isInactive(project, inactiveDays);
    for (const item of project.items) out[item.id] = on;
  }
  return out;
}

export type CheckState = "on" | "off" | "mixed";

export function checkState(
  items: CleanupItem[],
  selected: Record<string, boolean>,
): CheckState {
  let on = 0;
  for (const item of items) if (selected[item.id]) on += 1;
  if (on === 0) return "off";
  return on === items.length ? "on" : "mixed";
}
