import { createMemo, For, Show, type Component } from "solid-js";
import { appStore } from "../../state/store";
import { formatBytes } from "../../lib/format";
import { BigBytes, Disclosure, PagedList, Ring } from "../../components/ui";
import RecycleBinCard from "../../components/RecycleBinCard";

const Done: Component = () => {
  const s = appStore.state;
  const inBin = () => s.cleanedToBin && !s.binEmptied;
  const removedAny = () => s.progress.deleted > 0;

  const title = () => {
    if (!removedAny()) return "Nothing was removed";
    if (s.stopping) return "Stopped early";
    return inBin() ? "Moved to the Recycle Bin" : "All done";
  };

  const drives = createMemo(() =>
    s.drives
      .filter((d) => (s.reclaimedByDrive[d.mount] ?? 0) > 0)
      .map((d) => ({
        mount: d.mount,
        before: s.drivesBefore.find((b) => b.mount === d.mount)?.freeBytes ?? null,
        after: d.freeBytes,
      })),
  );

  return (
    <div class="page working done">
      <h1>{title()}</h1>
      <Show when={removedAny()}>
        <Ring percent={100}>
          <BigBytes bytes={s.progress.reclaimedBytes} />
          <div class="hint">{inBin() ? "ready to free" : "freed"}</div>
        </Ring>
      </Show>

      <Show
        when={removedAny() && !inBin()}
        fallback={
          <Show when={removedAny()}>
            <p class="lede">
              You can still restore these files. Empty the Recycle Bin when
              you're sure, and the space is yours again.
            </p>
          </Show>
        }
      >
        <For each={drives()}>
          {(d) => (
            <p class="lede">
              {d.mount} now has <b>{formatBytes(d.after)}</b> free
              <Show when={d.before !== null && d.after - d.before > 50 * 1024 ** 2}>
                , up from {formatBytes(d.before!)}
              </Show>
            </p>
          )}
        </For>
      </Show>

      <div class="acts">
        <Show when={(s.report?.groups.length ?? 0) > 0}>
          <button
            type="button"
            class="btn"
            onClick={() => appStore.setPhase("results")}
          >
            Back to results
          </button>
        </Show>
        <button type="button" class="btn primary" onClick={appStore.reset}>
          Done
        </button>
      </div>

      <div class="left">
        <RecycleBinCard />
        <Show when={s.progress.skippedItems.length > 0}>
          <Disclosure
            title={`${s.progress.skippedItems.length} item${
              s.progress.skippedItems.length === 1 ? " was" : "s were"
            } skipped`}
            hint="They're still there. Here's why."
          >
            <PagedList items={s.progress.skippedItems}>
              {(item) => (
                <div class="item">
                  <div class="item-text">
                    <div class="path" title={item.path}>
                      <bdi>{item.path || "Unknown item"}</bdi>
                    </div>
                    <div class="hint">{item.reason}</div>
                  </div>
                </div>
              )}
            </PagedList>
          </Disclosure>
        </Show>
      </div>
    </div>
  );
};

export default Done;
