import { createSignal, For, Show, type Component } from "solid-js";
import { appStore } from "../../state/store";
import { pickFolders } from "../../lib/tauri";
import { formatBytes, relativeTime } from "../../lib/format";
import { Disclosure, Meter, PageHead, Row, Toggle } from "../../components/ui";
import RecycleBinCard from "../../components/RecycleBinCard";

/** Pick drives, press one button. Everything else is optional. */
const Start: Component = () => {
  const s = appStore.state;
  const [adding, setAdding] = createSignal(false);
  const drives = () => s.selectedDrives.length;
  const canScan = () => drives() > 0 || s.folders.length > 0;

  const scanLabel = () => {
    if (!canScan()) return "Choose a drive to scan";
    if (drives() === 0) return "Scan your folders";
    return drives() === 1 ? `Scan ${s.selectedDrives[0]}` : `Scan ${drives()} drives`;
  };

  const addFolders = async () => {
    setAdding(true);
    try {
      for (const folder of await pickFolders()) appStore.addFolder(folder);
    } catch (e) {
      appStore.showProblem("Couldn't open the folder picker", e);
    } finally {
      setAdding(false);
    }
  };

  return (
    <div class="page">
      <PageHead
        title="Free up space"
        lede="Safai finds files your developer tools can make again, and shows you what's safe to remove. Nothing is deleted until you say so."
      />

      <Show
        when={s.drives.length > 0}
        fallback={
          <p class="card pad hint">
            No drives found. Add a folder under Scan options instead.
          </p>
        }
      >
        <div class="drives">
          <For each={s.drives}>
            {(drive) => {
              const used = () => drive.usedPercent ?? 0;
              return (
                <label class="drive" data-disabled={!drive.readable}>
                  <input
                    type="checkbox"
                    checked={s.selectedDrives.includes(drive.mount)}
                    disabled={!drive.readable}
                    onChange={(e) =>
                      appStore.setDriveSelected(
                        drive.mount,
                        e.currentTarget.checked,
                      )
                    }
                  />
                  <span class="drive-name">
                    <b>{drive.mount}</b> {drive.label}
                  </span>
                  <Show
                    when={drive.readable}
                    fallback={<span class="hint">Not available right now</span>}
                  >
                    <span class="drive-free">
                      {formatBytes(drive.freeBytes)} <small>free</small>
                    </span>
                    <Meter percent={used()} />
                    <span class="hint">
                      {Math.round(used())}% of {formatBytes(drive.totalBytes)} used
                      <Show when={used() >= 85}>
                        <span class="warn-text"> · almost full</span>
                      </Show>
                    </span>
                  </Show>
                </label>
              );
            }}
          </For>
        </div>
      </Show>

      <div class="acts main-acts">
        <button
          type="button"
          class="btn primary large"
          disabled={!canScan()}
          onClick={() => void appStore.runScan()}
        >
          {scanLabel()}
        </button>
        <Show when={s.report && s.report.groups.length > 0}>
          <button
            type="button"
            class="btn"
            onClick={() => appStore.setPhase("results")}
          >
            Back to last results
            <Show when={s.scannedAt}>
              {(at) => <span class="hint"> {relativeTime(at())}</span>}
            </Show>
          </button>
        </Show>
      </div>

      <RecycleBinCard />

      <Disclosure
        title="Scan options"
        hint={`${s.deepScan ? "Thorough" : "Quick"} scan${
          s.folders.length > 0
            ? `, ${s.folders.length} extra folder${s.folders.length === 1 ? "" : "s"}`
            : ""
        }`}
      >
        <Row
          label="Thorough scan"
          hint="Also measures large folders Safai doesn't recognise. Can take several minutes longer."
        >
          <Toggle
            label="Thorough scan"
            on={s.deepScan}
            onChange={appStore.setDeepScan}
          />
        </Row>
        <For each={s.folders}>
          {(folder) => (
            <Row label={<span class="path">{folder}</span>}>
              <button
                type="button"
                class="link"
                aria-label={`Stop scanning ${folder}`}
                onClick={() => appStore.removeFolder(folder)}
              >
                Remove
              </button>
            </Row>
          )}
        </For>
        <Row label="Extra folders" hint="Include folders outside the drives above.">
          <button
            type="button"
            class="btn small"
            disabled={adding()}
            onClick={() => void addFolders()}
          >
            Add folder
          </button>
        </Row>
      </Disclosure>
    </div>
  );
};

export default Start;
