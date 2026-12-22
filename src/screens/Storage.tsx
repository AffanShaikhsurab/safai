import {
  createEffect,
  createMemo,
  createSignal,
  For,
  onMount,
  Show,
  type Component,
} from "solid-js";
import { appStore } from "../state/store";
import { needsDarkInk, rankColor } from "../lib/colors";
import { formatBytes, relativeTime } from "../lib/format";
import { openPath } from "../lib/tauri";
import { squarify } from "../lib/treemap";
import type { UsageGroup } from "../lib/types";
import { BigBytes, PageHead, Ring, Segmented } from "../components/ui";
import { ChevronIcon } from "../components/icons";

/** What fills each drive. Read-only: it explains, it never deletes. */
const Storage: Component = () => {
  const s = appStore.state;
  const [root, setRoot] = createSignal<string | null>(null);
  const [kind, setKind] = createSignal<string | null>(null);
  onMount(() => void appStore.hydrateStorage());

  const drive = createMemo(() => {
    const drives = s.storage.map?.drives ?? [];
    return drives.find((d) => d.root === root()) ?? drives[0] ?? null;
  });
  const groups = createMemo(() => drive()?.groups.filter((g) => g.bytes > 0) ?? []);
  const tiles = createMemo(() =>
    squarify(groups().map((g) => ({ id: g.kind, value: g.bytes }))),
  );
  const open = createMemo<UsageGroup | null>(
    () => groups().find((g) => g.kind === kind()) ?? groups()[0] ?? null,
  );
  createEffect(() => {
    drive();
    setKind(null);
  });

  const rank = (id: string) => groups().findIndex((g) => g.kind === id);
  const color = (id: string) => rankColor(s.theme, rank(id));
  const scannedTotal = () =>
    s.drives.reduce((n, d) => n + (d.readable ? d.totalBytes - d.freeBytes : 0), 0);
  const uncounted = () => {
    const live = s.drives.find((d) => drive()?.root.startsWith(d.mount));
    if (!live || !drive()) return 0;
    return live.totalBytes - live.freeBytes - drive()!.countedBytes;
  };

  return (
    <div class="page" classList={{ working: s.storage.running }}>
      <Show
        when={!s.storage.running}
        fallback={
          <>
            <h1>Measuring your drives…</h1>
            <Ring
              percent={
                scannedTotal() > 0 ? (s.storage.bytes / scannedTotal()) * 100 : 0
              }
              busy
            >
              <BigBytes bytes={s.storage.bytes} />
              <div class="hint">{s.storage.files.toLocaleString()} files</div>
            </Ring>
            <div class="now-path" title={s.storage.path}>
              <bdi>{s.storage.path || "\u00a0"}</bdi>
            </div>
            <p class="hint">
              This reads every folder, so it takes a few minutes. Nothing is
              changed.
            </p>
            <div class="acts">
              <button
                type="button"
                class="btn"
                disabled={s.stopping}
                onClick={() => void appStore.stop()}
              >
                {s.stopping ? "Stopping…" : "Stop"}
              </button>
            </div>
          </>
        }
      >
        <PageHead
          title="What's using space"
          lede={
            s.storage.map
              ? `Measured ${relativeTime(s.storage.map.savedAt)}.`
              : "See what fills each drive: apps, projects, photos, caches and more. Nothing is changed."
          }
        >
          <button
            type="button"
            class="btn"
            classList={{ primary: !s.storage.map }}
            disabled={!s.drives.some((d) => d.readable)}
            onClick={() => void appStore.runStorageMap()}
          >
            {s.storage.map ? "Measure again" : "Measure my drives"}
          </button>
        </PageHead>

        <Show when={drive()}>
          {(d) => (
            <>
              <Show when={(s.storage.map?.drives.length ?? 0) > 1}>
                <Segmented
                  label="Drive"
                  options={s.storage.map!.drives.map((x) => ({
                    value: x.root,
                    label: `${x.root.slice(0, 2)} ${formatBytes(x.countedBytes)}`,
                  }))}
                  value={d().root}
                  onChange={setRoot}
                />
              </Show>

              <div class="treemap">
                <For each={tiles()}>
                  {(tile) => {
                    const group = groups()[rank(tile.item.id)];
                    const fill = color(tile.item.id);
                    const text = () => tile.w > 9 && tile.h > 14;
                    return (
                      <button
                        type="button"
                        class="tile"
                        aria-pressed={open()?.kind === group.kind}
                        title={`${group.label}: ${formatBytes(group.bytes)}`}
                        aria-label={`${group.label}, ${formatBytes(group.bytes)}`}
                        style={{
                          left: `${tile.x}%`,
                          top: `${tile.y}%`,
                          width: `${tile.w}%`,
                          height: `${tile.h}%`,
                          background: fill,
                          color: needsDarkInk(fill) ? "#07090f" : "#f2f5fc",
                        }}
                        onClick={() => setKind(group.kind)}
                      >
                        <Show when={text()}>
                          <b>{group.label}</b>
                          <span>{formatBytes(group.bytes)}</span>
                        </Show>
                      </button>
                    );
                  }}
                </For>
              </div>

              <div class="split">
                <div class="card kinds" role="group" aria-label="Categories">
                  <For each={groups()}>
                    {(group) => (
                      <button
                        type="button"
                        aria-pressed={open()?.kind === group.kind}
                        onClick={() => setKind(group.kind)}
                      >
                        <i style={{ background: color(group.kind) }} />
                        <span>{group.label}</span>
                        <span class="size">{formatBytes(group.bytes)}</span>
                        <ChevronIcon class="ico chev-right" />
                      </button>
                    )}
                  </For>
                  <Show when={uncounted() > 1024 ** 3}>
                    <p class="hint pad">
                      About {formatBytes(uncounted())} isn't covered here: protected
                      folders, restore points, or files added since.
                    </p>
                  </Show>
                </div>

                <Show when={open()}>
                  {(group) => (
                    <div class="card folders">
                      <h2>{group().label}</h2>
                      <p class="hint">Largest folders</p>
                      <For each={group().folders}>
                        {(folder) => (
                          <button
                            type="button"
                            class="folder"
                            title={`Show ${folder.path} in File Explorer`}
                            onClick={() =>
                              void openPath(folder.path).catch((e) =>
                                appStore.showProblem("Couldn't open that folder", e),
                              )
                            }
                          >
                            <span class="path">
                              <bdi>{folder.path}</bdi>
                            </span>
                            <span class="size">{formatBytes(folder.bytes)}</span>
                            <i
                              style={{
                                transform: `scaleX(${folder.bytes / (group().folders[0]?.bytes || 1)})`,
                              }}
                            />
                          </button>
                        )}
                      </For>
                    </div>
                  )}
                </Show>
              </div>
            </>
          )}
        </Show>
      </Show>
    </div>
  );
};

export default Storage;
