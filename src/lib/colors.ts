// Colours for size charts, largest first.

import type { ThemeName } from "./prefs";

const RAMPS: Record<ThemeName, readonly string[]> = {
  nebula: ["#7fb2ff", "#5b9df0", "#4e7bc4", "#3c62a2", "#2f4d80", "#26405f", "#1d3049"],
  void: ["#e2e2e4", "#bcbcbf", "#98989c", "#78787c", "#59595d", "#404044", "#2e2e31"],
  pulsar: ["#7ddba4", "#5fbf8b", "#4aa277", "#398463", "#2c6750", "#214d3d", "#19392e"],
};

/** Colour for the `index`-th largest entry. Small entries share the last one. */
export function rankColor(theme: ThemeName, index: number): string {
  const ramp = RAMPS[theme];
  return ramp[Math.min(index, ramp.length - 1)];
}

/** Is `color` light enough that text on top of it must be dark? */
export function needsDarkInk(color: string): boolean {
  const channel = (at: number) => {
    const c = parseInt(color.slice(at, at + 2), 16) / 255;
    return c <= 0.03928 ? c / 12.92 : Math.pow((c + 0.055) / 1.055, 2.4);
  };
  // Where black and white text contrast equally well.
  return 0.2126 * channel(1) + 0.7152 * channel(3) + 0.0722 * channel(5) > 0.18;
}
