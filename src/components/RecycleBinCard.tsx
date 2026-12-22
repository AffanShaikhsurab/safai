import { createSignal, onMount, Show, type Component } from "solid-js";
import { appStore } from "../state/store";
import { emptyRecycleBin } from "../lib/tauri";
import { formatBytes } from "../lib/format";
import { BinIcon } from "./icons";
import { Dialog } from "./ui";

/** Deleted files keep using space until the bin is emptied. Offer to do it. */
const RecycleBinCard: Component = () => {
  const [asking, setAsking] = createSignal(false);
  const [busy, setBusy] = createSignal(false);
  onMount(() => void appStore.refreshRecycleBin());

  const empty = async () => {
    setAsking(false);
    setBusy(true);
    try {
      await emptyRecycleBin();
      await appStore.hydrateDrives();
    } catch (e) {
      appStore.showProblem("Couldn't empty the Recycle Bin", e);
    } finally {
      await appStore.refreshRecycleBin();
      setBusy(false);
    }
  };

  return (
    <Show when={(appStore.state.recycleBin?.bytes ?? 0) > 0 && appStore.state.recycleBin}>
      {(bin) => (
        <section class="card bin">
          <BinIcon />
          <div class="row-text">
            <div class="row-label">
              The Recycle Bin is holding {formatBytes(bin().bytes)}
            </div>
            <div class="hint">Emptying it gives you that space back.</div>
          </div>
          <button
            type="button"
            class="btn small"
            disabled={busy()}
            onClick={() => setAsking(true)}
          >
            {busy() ? "Emptying…" : "Empty it"}
          </button>
          <Show when={asking()}>
            <Dialog
              title="Empty the Recycle Bin?"
              onClose={() => setAsking(false)}
              actions={
                <>
                  <button type="button" class="btn" onClick={() => setAsking(false)}>
                    Cancel
                  </button>
                  <button type="button" class="btn danger" onClick={() => void empty()}>
                    Empty it
                  </button>
                </>
              }
            >
              <p>
                This permanently deletes all {bin().items.toLocaleString()} item
                {bin().items === 1 ? "" : "s"} in it, including anything you put
                there yourself. You can't undo this.
              </p>
            </Dialog>
          </Show>
        </section>
      )}
    </Show>
  );
};

export default RecycleBinCard;
