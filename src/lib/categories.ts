import type { Category } from "./types";

/** What each kind of finding is, and what removing it costs you. */
export interface CategoryMeta {
  label: string;
  blurb: string;
}

const META: Record<Category, CategoryMeta> = {
  packageCache: {
    label: "Package downloads",
    blurb: "Kept by npm, pip, cargo and others. Downloaded again when needed.",
  },
  editorStorage: {
    label: "App and editor data",
    blurb: "History and indexes. Some recent history may reset.",
  },
  buildArtifact: {
    label: "Build output",
    blurb: "Made from your source code. The next build brings it back.",
  },
  temp: {
    label: "Temporary files",
    blurb: "Scratch files apps left behind. Close running tools first.",
  },
  model: {
    label: "AI models",
    blurb: "Large downloads. Remove only the ones you no longer use.",
  },
  browser: {
    label: "Test browsers",
    blurb: "Browsers installed by testing tools. Downloaded again when needed.",
  },
  worktree: {
    label: "Leftover copies of your repos",
    blurb: "Extra checkouts from agents and tools, with no unsaved work.",
  },
  other: {
    label: "Other large folders",
    blurb: "Safai doesn't recognise these. Look inside before removing.",
  },
};

export function categoryMeta(category: Category): CategoryMeta {
  return META[category] ?? META.other;
}
