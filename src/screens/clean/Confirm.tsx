import {
  createMemo,
  createResource,
  createSignal,
  For,
  Show,
  type Component,
} from "solid-js";
import { appStore } from "../../state/store";
import { categoryMeta } from "../../lib/categories";
import { formatBytes } from "../../lib/format";
import { previewDelete } from "../../lib/tauri";
import { Choice, Dialog, radioKeys } from "../../components/ui";

/** The last step before anything is removed: what, how much, and where to. */
const Confirm: Component<{ onClose: () => void }> = (props) => {
  // Frozen when the dialog opens, so what you confirm is what gets removed.
  const ids = appStore.selectedIds();
  const [toBin, setToBin] = createSignal(appStore.state.toRecycleBin);
  const [plan] = createResource(() => previewDelete(ids));

  const allowed = createMemo(() =>
    plan.error ? [] : (plan()?.items.filter((i) => i.allowed) ?? []),
  );
  const blocked = createMemo(() =>
    plan.error ? [] : (plan()?.items.filter((i) => !i.allowed) ?? []),
  );
  const careful = () => allowed().filter((i) => i.tier === "caution").length;

  const summary = createMemo(() => {
    const ok = new Map(allowed().map((i) => [i.id, i.sizeBytes]));
    const totals = new Map<string, { bytes: number; count: number }>();
    for (const group of appStore.state.report?.groups ?? []) {
      for (const item of group.items) {
        const bytes = ok.get(item.id);
        if (bytes === undefined) continue;
        const label = item.dev
          ? "Unused projects' packages and builds"
          : categoryMeta(item.category).label;
        const total = totals.get(label) ?? { bytes: 0, count: 0 };
        total.bytes += bytes;
        total.count += 1;
        totals.set(label, total);
      }
    }
    return [...totals].sort((a, b) => b[1].bytes - a[1].bytes);
  });

  const start = () => {
    appStore.setDestination(toBin());
    props.onClose();
    void appStore.runClean(ids, toBin());
  };

  return (
    <Dialog
      title={
        plan.loading
          ? `Checking ${ids.length} item${ids.length === 1 ? "" : "s"}…`
          : `Remove ${formatBytes(plan.error ? 0 : (plan()?.totalBytes ?? 0))}?`
      }
      onClose={props.onClose}
      actions={
        <>
          <button type="button" class="btn" onClick={props.onClose}>
            Cancel
          </button>
          <button
            type="button"
            class="btn"
            classList={{ primary: toBin(), danger: !toBin() }}
            disabled={plan.loading || !!plan.error || allowed().length === 0}
            onClick={start}
          >
            {toBin() ? "Move to Recycle Bin" : "Delete permanently"}
          </button>
        </>
      }
    >
      <Show when={plan.loading}>
        <p class="hint">
          Making sure nothing changed since the scan. Repo copies are checked for
          unsaved work, which can take a minute.
        </p>
        <div class="busy-bar" />
      </Show>
      <Show when={plan.error}>
        <p class="warn-text">Couldn't check these items: {String(plan.error)}</p>
      </Show>

      <Show when={allowed().length > 0}>
        <ul class="summary">
          <For each={summary()}>
            {([label, total]) => (
              <li>
                <span>
                  {label}
                  <span class="hint"> {total.count}</span>
                </span>
                <span class="size">{formatBytes(total.bytes)}</span>
              </li>
            )}
          </For>
        </ul>
      </Show>

      <Show when={careful() > 0}>
        <p class="callout">
          {careful()} of these {careful() === 1 ? "is" : "are"} marked "Be
          careful". Make sure you don't need {careful() === 1 ? "it" : "them"}.
        </p>
      </Show>

      <Show when={blocked().length > 0}>
        <details class="blocked">
          <summary>
            {blocked().length} item{blocked().length === 1 ? "" : "s"} will be
            left alone
          </summary>
          <For each={blocked()}>
            {(item) => (
              <div>
                <div class="path" title={item.path}>
                  <bdi>{item.path}</bdi>
                </div>
                <div class="hint">{item.reason ?? "Not allowed"}</div>
              </div>
            )}
          </For>
        </details>
      </Show>

      <div class="choices" role="radiogroup" onKeyDown={radioKeys} aria-label="Where removed files go">
        <Choice
          on={toBin()}
          title="Move to Recycle Bin"
          onPick={() => setToBin(true)}
        >
          You can undo it. Space comes back once you empty the bin.
        </Choice>
        <Choice
          on={!toBin()}
          title="Delete permanently"
          onPick={() => setToBin(false)}
        >
          Frees the space right away. You can't undo it.
        </Choice>
      </div>
    </Dialog>
  );
};

export default Confirm;
