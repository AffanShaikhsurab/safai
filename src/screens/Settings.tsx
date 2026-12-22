import { createSignal, For, Show, type Component } from "solid-js";
import { appStore } from "../state/store";
import { DEFAULT_STATS, saveStats } from "../lib/stats";
import { formatBytes } from "../lib/format";
import type { ThemeName } from "../lib/prefs";
import { COMET_STEPS, PIXEL_STEPS, STAR_STEPS } from "../lib/sky";
import { APP_VERSION_LABEL } from "../lib/version";
import {
  Dialog,
  Disclosure,
  PageHead,
  radioKeys,
  Row,
  Segmented,
  Toggle,
} from "../components/ui";

const THEMES: { id: ThemeName; label: string; hint: string }[] = [
  { id: "nebula", label: "Nebula", hint: "Blue night sky" },
  { id: "void", label: "Void", hint: "Grey night sky" },
  { id: "pulsar", label: "Pulsar", hint: "Plain, no background" },
];

const Settings: Component = () => {
  const s = appStore.state;
  const [asking, setAsking] = createSignal(false);

  const resetStats = () => {
    const fresh = { ...DEFAULT_STATS };
    appStore.setStats(fresh);
    void saveStats(fresh);
    setAsking(false);
  };

  return (
    <div class="page">
      <PageHead title="Settings" />

      <section>
        <h2>Look</h2>
        <div class="themes" role="radiogroup" onKeyDown={radioKeys} aria-label="Theme">
          <For each={THEMES}>
            {(theme) => (
              <button
                type="button"
                class="theme"
                role="radio"
                aria-checked={s.theme === theme.id}
                tabIndex={s.theme === theme.id ? 0 : -1}
                onClick={() => appStore.setTheme(theme.id)}
              >
                <span class={`swatch ${theme.id}`} aria-hidden="true">
                  <i />
                </span>
                <b>{theme.label}</b>
                <span class="hint">{theme.hint}</span>
              </button>
            )}
          </For>
        </div>
      </section>

      <Show when={s.theme !== "pulsar"}>
        <Disclosure title="Night sky" hint="Movement, stars and comets">
          <Row
            label="Movement"
            hint="Turned off when Windows is set to reduce animations."
          >
            <Toggle
              label="Movement"
              on={s.sky.motion}
              onChange={(motion) => appStore.patchSky({ motion })}
            />
          </Row>
          <Row label="Comets">
            <Segmented
              label="Comets"
              options={COMET_STEPS}
              value={s.sky.comets}
              onChange={(comets) => appStore.patchSky({ comets })}
            />
          </Row>
          <Row label="Stars">
            <Segmented
              label="Stars"
              options={STAR_STEPS}
              value={s.sky.density}
              onChange={(density) => appStore.patchSky({ density })}
            />
          </Row>
          <Row label="Pixel size">
            <Segmented
              label="Pixel size"
              options={PIXEL_STEPS}
              value={s.sky.pixel}
              onChange={(pixel) => appStore.patchSky({ pixel })}
            />
          </Row>
          <Row label="Horizon">
            <Toggle
              label="Horizon"
              on={s.sky.horizon}
              onChange={(horizon) => appStore.patchSky({ horizon })}
            />
          </Row>
        </Disclosure>
      </Show>

      <section>
        <h2>Cleaning</h2>
        <div class="card">
          <Row
            label="Removed files go to"
            hint="You can change this each time before anything is removed."
          >
            <Segmented
              label="Removed files go to"
              options={[
                { value: true, label: "Recycle Bin" },
                { value: false, label: "Delete permanently" },
              ]}
              value={s.toRecycleBin}
              onChange={appStore.setDestination}
            />
          </Row>
        </div>
      </section>

      <section>
        <h2>About</h2>
        <div class="card">
          <Row
            label={`Safai ${APP_VERSION_LABEL}`}
            hint="Works entirely on this PC. Your file list is never uploaded."
          />
          <Row
            label={`${formatBytes(s.stats.lifetimeReclaimedBytes)} cleaned up so far`}
            hint={`In ${s.stats.cleanupCount} cleanup${s.stats.cleanupCount === 1 ? "" : "s"}`}
          >
            <Show when={s.stats.cleanupCount > 0}>
              <button type="button" class="link" onClick={() => setAsking(true)}>
                Reset
              </button>
            </Show>
          </Row>
        </div>
      </section>

      <Show when={asking()}>
        <Dialog
          title="Reset the counter?"
          onClose={() => setAsking(false)}
          actions={
            <>
              <button type="button" class="btn" onClick={() => setAsking(false)}>
                Cancel
              </button>
              <button type="button" class="btn primary" onClick={resetStats}>
                Reset
              </button>
            </>
          }
        >
          <p>This only sets the total back to zero. No files are touched.</p>
        </Dialog>
      </Show>
    </div>
  );
};

export default Settings;
