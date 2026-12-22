import {
  For,
  Match,
  onMount,
  Show,
  Switch,
  type Component,
} from "solid-js";
import { appStore, type View } from "./state/store";
import {
  loadDevInactiveDays,
  loadScanPrefs,
  loadSkyPrefs,
  loadTheme,
} from "./lib/prefs";
import { loadStats } from "./lib/stats";
import { formatBytes } from "./lib/format";
import { ensureNotifyPermission } from "./lib/notify";
import PixelSky from "./components/PixelSky";
import { Meter } from "./components/ui";
import {
  AutomationIcon,
  CleanIcon,
  CloseIcon,
  SettingsIcon,
  StorageIcon,
  type Icon,
} from "./components/icons";
import Start from "./screens/clean/Start";
import { Cleaning, Scanning } from "./screens/clean/Working";
import Results from "./screens/clean/Results";
import Done from "./screens/clean/Done";
import Storage from "./screens/Storage";
import Automation from "./screens/Automation";
import Settings from "./screens/Settings";

const NAV: { id: View; label: string; Icon: Icon }[] = [
  { id: "clean", label: "Clean up", Icon: CleanIcon },
  { id: "storage", label: "Storage", Icon: StorageIcon },
  { id: "automation", label: "Automation", Icon: AutomationIcon },
  { id: "settings", label: "Settings", Icon: SettingsIcon },
];

const Screen: Component = () => (
  <Switch>
    <Match when={appStore.state.view === "storage"}>
      <Storage />
    </Match>
    <Match when={appStore.state.view === "automation"}>
      <Automation />
    </Match>
    <Match when={appStore.state.view === "settings"}>
      <Settings />
    </Match>
    <Match when={appStore.state.phase === "welcome"}>
      <Start />
    </Match>
    <Match when={appStore.state.phase === "scanning"}>
      <Scanning />
    </Match>
    <Match when={appStore.state.phase === "results"}>
      <Results />
    </Match>
    <Match when={appStore.state.phase === "cleaning"}>
      <Cleaning />
    </Match>
    <Match when={appStore.state.phase === "done"}>
      <Done />
    </Match>
  </Switch>
);

const Sidebar: Component = () => {
  const s = appStore.state;
  const busy = (id: View) =>
    (id === "clean" && (s.phase === "scanning" || s.phase === "cleaning")) ||
    (id === "storage" && s.storage.running) ||
    (id === "automation" && !!s.automation?.running);

  return (
    <nav aria-label="Main">
      <div class="brand">Safai</div>
      <For each={NAV}>
        {(item) => (
          <button
            type="button"
            class="nav"
            aria-current={s.view === item.id ? "page" : undefined}
            onClick={() => appStore.setView(item.id)}
          >
            <item.Icon />
            <span>{item.label}</span>
            <Show when={busy(item.id)}>
              <span class="pulse" role="img" aria-label="working" />
            </Show>
          </button>
        )}
      </For>
      <div class="nav-drives">
        <For each={s.drives.filter((d) => d.readable)}>
          {(d) => (
            <div>
              <span>
                <b>{d.mount}</b> {formatBytes(d.freeBytes)} free
              </span>
              <Meter percent={d.usedPercent ?? 0} />
            </div>
          )}
        </For>
      </div>
    </nav>
  );
};

const App: Component = () => {
  onMount(async () => {
    // Listen first, so an automation run starting now isn't missed.
    void appStore.initAutomationListeners();
    const [sky, theme, scan, days, stats] = await Promise.all([
      loadSkyPrefs(),
      loadTheme(),
      loadScanPrefs(),
      loadDevInactiveDays(),
      loadStats(),
    ]);
    appStore.setSkyPrefs(sky);
    appStore.setTheme(theme);
    appStore.setScanPrefs(scan);
    appStore.setDevInactiveDays(days, false);
    appStore.setStats(stats);
    void appStore.hydrateLastReport();
    void appStore.hydrateAutomation();
    // A thorough scan of several drives takes minutes, so a first run on such
    // a PC starts out quick.
    if (await appStore.hydrateDrives()) appStore.setDeepScan(false);
    void ensureNotifyPermission();
  });

  return (
    <>
      <PixelSky />
      <div class="app">
        <Sidebar />
        <main>
          <Show when={appStore.state.problem}>
            {(problem) => (
              <div class="problem" role="alert">
                <div>
                  <b>{problem().title}</b>
                  <div class="hint">{problem().detail}</div>
                </div>
                <button
                  type="button"
                  class="reveal"
                  aria-label="Dismiss"
                  onClick={appStore.dismissProblem}
                >
                  <CloseIcon />
                </button>
              </div>
            )}
          </Show>
          <Screen />
        </main>
      </div>
    </>
  );
};

export default App;
