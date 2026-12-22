import type { Component, JSX } from "solid-js";

export type Icon = Component<{ class?: string }>;

export const icon =
  (children: () => JSX.Element): Icon =>
  (p) => (
    <svg
      class={p.class ?? "ico"}
      viewBox="0 0 24 24"
      fill="none"
      stroke="currentColor"
      stroke-width="1.7"
      stroke-linecap="round"
      stroke-linejoin="round"
      aria-hidden="true"
    >
      {children()}
    </svg>
  );

export const CleanIcon = icon(() => (
  <>
    <path d="M12 3l1.9 5.1L19 10l-5.1 1.9L12 17l-1.9-5.1L5 10l5.1-1.9z" />
    <path d="M19 16v4M17 18h4" />
  </>
));
export const StorageIcon = icon(() => (
  <>
    <rect x="3" y="3" width="11" height="18" rx="2" />
    <rect x="17" y="3" width="4" height="8" rx="1.5" />
    <rect x="17" y="14" width="4" height="7" rx="1.5" />
  </>
));
export const AutomationIcon = icon(() => (
  <>
    <circle cx="12" cy="12" r="8.5" />
    <path d="M12 7.5V12l3 2" />
  </>
));
export const SettingsIcon = icon(() => (
  <path d="M4 7h9M17 7h3M4 17h3M11 17h9M15 4.5v5M9 14.5v5" />
));
export const ChevronIcon = icon(() => <path d="M9 6l6 6-6 6" />);
export const CheckIcon = icon(() => <path d="M5 12.5l4.5 4.5L19 7.5" />);
export const DashIcon = icon(() => <path d="M6 12h12" />);
export const CloseIcon = icon(() => <path d="M6 6l12 12M18 6L6 18" />);
export const BinIcon = icon(() => (
  <path d="M4 7h16M9 7V4h6v3M6.5 7l1 13h9l1-13M10 11v5M14 11v5" />
));
export const FolderIcon = icon(() => (
  <path d="M3 7a2 2 0 012-2h4l2 2.5h8a2 2 0 012 2V17a2 2 0 01-2 2H5a2 2 0 01-2-2z" />
));
