import {
  createMemo,
  createSignal,
  onCleanup,
  Show,
  type Component,
} from "solid-js";
import { appStore } from "../../state/store";
import { formatBytes } from "../../lib/format";
import { BigBytes, Ring } from "../../components/ui";

/** Keeps the end of a path, which is the part that tells you what it is. */
const Path: Component<{ text: string }> = (props) => (
  <div class="now-path" title={props.text}>
    <bdi>{props.text || "\u00a0"}</bdi>
  </div>
);

export const Scanning: Component = () => {
  const s = appStore.state;
  const [now, setNow] = createSignal(Date.now());
  const timer = setInterval(() => setNow(Date.now()), 1000);
  onCleanup(() => clearInterval(timer));

  const elapsed = () => {
    const secs = Math.max(0, Math.floor((now() - s.scanStartedAt) / 1000));
    return `${Math.floor(secs / 60)}:${String(secs % 60).padStart(2, "0")}`;
  };
  const percent = createMemo(() =>
    s.progress.rulesTotal > 0
      ? Math.round((s.progress.rulesChecked / s.progress.rulesTotal) * 100)
      : 0,
  );

  return (
    <div class="page working">
      <h1>{s.stopping ? "Stopping…" : "Looking for space…"}</h1>
      <Ring percent={percent()} busy>
        <BigBytes bytes={s.progress.foundBytes} />
        <div class="hint">
          found in {s.progress.itemCount} place
          {s.progress.itemCount === 1 ? "" : "s"}
        </div>
      </Ring>
      <Path text={s.progress.currentPath} />
      <p class="hint">
        {elapsed()} so far. You can keep using your PC while this runs.
      </p>
      <div class="acts">
        <button
          type="button"
          class="btn"
          disabled={s.stopping}
          onClick={() => void appStore.stop(true)}
        >
          Cancel
        </button>
        <button
          type="button"
          class="btn primary"
          disabled={s.stopping || s.progress.itemCount === 0}
          onClick={() => void appStore.stop()}
        >
          Stop and show results
        </button>
      </div>
    </div>
  );
};

export const Cleaning: Component = () => {
  const s = appStore.state;
  const done = () => s.progress.deleted + s.progress.skipped;
  const percent = () =>
    s.progress.deleteTotal > 0 ? (done() / s.progress.deleteTotal) * 100 : 0;

  return (
    <div class="page working">
      <h1>{s.stopping ? "Stopping after this one…" : "Cleaning up…"}</h1>
      <Ring percent={percent()} busy>
        <BigBytes bytes={s.progress.reclaimedBytes} />
        <div class="hint">
          {done()} of {s.progress.deleteTotal} done
        </div>
      </Ring>
      <Path text={s.progress.currentPath} />
      <Show when={s.progress.skipped > 0}>
        <p class="hint">
          {s.progress.skipped} skipped. You'll see why at the end.
        </p>
      </Show>
      <div class="acts">
        <button
          type="button"
          class="btn"
          disabled={s.stopping}
          onClick={() => void appStore.stop()}
        >
          Stop
        </button>
      </div>
      <p class="hint">
        Stopping keeps everything not yet removed
        <Show when={s.cleanedToBin}>
          {" "}
          and leaves {formatBytes(s.progress.reclaimedBytes)} in the Recycle Bin
        </Show>
        .
      </p>
    </div>
  );
};
