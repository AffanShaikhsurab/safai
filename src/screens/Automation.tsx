import {
  createMemo,
  For,
  Show,
  type Component,
} from "solid-js";
import { appStore } from "../state/store";
import { formatBytes } from "../lib/format";
import { INACTIVE_DAY_CHOICES } from "../lib/devprojects";
import {
  eligibleRules,
  formatRelative,
  isRuleAllowed,
  nextRuleAllowList,
} from "../lib/automation";
import type {
  AutomationStatus,
  Cadence,
  Category,
  RunRecord,
  TriggerKind,
} from "../lib/types";
import {
  Choice,
  Disclosure,
  PageHead,
  radioKeys,
  Row,
  Segmented,
  Toggle,
} from "../components/ui";

const CADENCES: { value: Cadence; label: string }[] = [
  { value: "daily", label: "Daily" },
  { value: "everyThreeDays", label: "Every 3 days" },
  { value: "weekly", label: "Weekly" },
  { value: "manual", label: "Off" },
];

const CATEGORIES: { id: Category; label: string; hint: string }[] = [
  {
    id: "packageCache",
    label: "Package downloads",
    hint: "From npm, pip, cargo and others. Downloaded again when needed.",
  },
  {
    id: "temp",
    label: "Temporary files",
    hint: "Scratch files from Windows and apps.",
  },
  {
    id: "browser",
    label: "Test browsers",
    hint: "Downloaded again when a test needs them.",
  },
  {
    id: "editorStorage",
    label: "App and editor data",
    hint: "You may lose some recent editor history.",
  },
];

const TRIGGERS: Record<TriggerKind, string> = {
  cadence: "Scheduled",
  threshold: "Drive was filling up",
  manual: "Started by you",
};

const GIB = 1024 ** 3;

function runSummary(run: RunRecord): string {
  const parts =
    run.cleanedItems > 0
      ? [`Removed ${formatBytes(run.reclaimedBytes)}`]
      : [`Found ${formatBytes(run.reclaimableBytes)}`];
  if (run.skippedItems > 0) parts.push(`${run.skippedItems} skipped`);
  if (run.error) parts.push(run.error);
  return parts.join(", ");
}

const Automation: Component = () => (
  <div class="page">
    <Show
      when={appStore.state.automation}
      fallback={<PageHead title="Automation" lede="Loading…" />}
    >
      {(status) => <Controls status={status()} />}
    </Show>
  </div>
);

const Controls: Component<{ status: AutomationStatus }> = (props) => {
  const st = () => props.status;
  const cfg = () => props.status.config;
  const patch = appStore.patchAutomation;

  const eligible = createMemo(() => eligibleRules(appStore.state.rules, cfg()));

  const headline = () => {
    if (st().running) {
      return st().phase === "cleaning"
        ? `Cleaning up. ${formatBytes(st().progress.reclaimedBytes)} removed so far.`
        : `Scanning. ${formatBytes(st().progress.foundBytes)} found so far.`;
    }
    if (!cfg().enabled) return "Off. Safai only works when you open it.";
    if (st().deferredReason) return `Waiting: ${st().deferredReason}`;
    if (st().nextDueAt) return `On. Next check ${formatRelative(st().nextDueAt)}.`;
    return cfg().thresholdEnabled
      ? "On. Watching for a drive filling up."
      : "On, but nothing is set to start it.";
  };

  const setCategory = (id: Category, on: boolean) =>
    void patch({
      autoCleanCategories: on
        ? [...new Set([...cfg().autoCleanCategories, id])]
        : cfg().autoCleanCategories.filter((x) => x !== id),
    });

  return (
    <>
      <PageHead
        title="Automation"
        lede="Let Safai keep your drives tidy in the background."
      />

      <section class="card">
        <Row label="Keep my drives tidy" hint={headline()}>
          <Show
            when={st().running}
            fallback={
              <button
                type="button"
                class="btn small"
                onClick={() => void appStore.triggerAutomationRun()}
              >
                Run now
              </button>
            }
          >
            <button
              type="button"
              class="btn small"
              onClick={() => void appStore.haltAutomationRun()}
            >
              Stop
            </button>
          </Show>
          <Toggle
            label="Keep my drives tidy"
            on={cfg().enabled}
            onChange={(enabled) => void patch({ enabled })}
          />
        </Row>
      </section>

      <section>
        <h2>When it finds something</h2>
        <div class="choices" role="radiogroup" onKeyDown={radioKeys} aria-label="When it finds something">
          <Choice
            on={!cfg().autoClean}
            title="Tell me"
            onPick={() => void patch({ autoClean: false })}
          >
            You get a notification and decide. Nothing is deleted.
          </Choice>
          <Choice
            on={cfg().autoClean}
            title="Clean up for me"
            onPick={() => void patch({ autoClean: true })}
          >
            Removes only the kinds of files you allow below.
          </Choice>
        </div>
      </section>

      <Show when={cfg().autoClean}>
        <section>
          <h2>What it may remove</h2>
          <p class="hint">
            Items marked "Be careful" are never removed automatically.
          </p>
          <div class="card">
            <For each={CATEGORIES}>
              {(cat) => (
                <Row label={cat.label} hint={cat.hint}>
                  <Toggle
                    label={cat.label}
                    on={cfg().autoCleanCategories.includes(cat.id)}
                    onChange={(on) => setCategory(cat.id, on)}
                  />
                </Row>
              )}
            </For>
            <Row
              label="Unused projects' packages and builds"
              hint="Like node_modules and target. Your code stays."
            >
              <Show when={cfg().devCleanEnabled}>
                <select
                  aria-label="Unused for"
                  value={String(cfg().devInactiveDays)}
                  onChange={(e) =>
                    void patch({ devInactiveDays: Number(e.currentTarget.value) })
                  }
                >
                  <For
                    each={[
                      ...new Set([...INACTIVE_DAY_CHOICES, cfg().devInactiveDays]),
                    ].sort((a, b) => a - b)}
                  >
                    {(d) => (
                      <option value={String(d)} selected={d === cfg().devInactiveDays}>
                        after {d} days
                      </option>
                    )}
                  </For>
                </select>
              </Show>
              <Toggle
                label="Unused projects' packages and builds"
                on={cfg().devCleanEnabled}
                onChange={(devCleanEnabled) => void patch({ devCleanEnabled })}
              />
            </Row>
            <Row
              label="Finished repo copies"
              hint="Git worktrees and clones agents left behind: merged or pushed, and unused for 3 days."
            >
              <Toggle
                label="Finished repo copies"
                on={cfg().worktreeCleanEnabled}
                onChange={(worktreeCleanEnabled) =>
                  void patch({ worktreeCleanEnabled })
                }
              />
            </Row>
            <Row label="Where files go">
              <Segmented
                label="Where files go"
                options={[
                  { value: true, label: "Recycle Bin" },
                  { value: false, label: "Delete permanently" },
                ]}
                value={cfg().toRecycleBin}
                onChange={(toRecycleBin) => void patch({ toRecycleBin })}
              />
            </Row>
          </div>
        </section>
      </Show>

      <section>
        <h2>When it checks</h2>
        <div class="card">
          <Row label="On a schedule">
            <Show when={cfg().cadence !== "manual"}>
              <select
                aria-label="Time of day"
                onChange={(e) =>
                  void patch({ preferredHour: Number(e.currentTarget.value) })
                }
              >
                <For each={Array.from({ length: 24 }, (_, h) => h)}>
                  {(h) => (
                    <option value={String(h)} selected={h === cfg().preferredHour}>
                      {String(h).padStart(2, "0")}:00
                    </option>
                  )}
                </For>
              </select>
            </Show>
            <Segmented
              label="Schedule"
              options={CADENCES}
              value={cfg().cadence}
              onChange={(cadence) => void patch({ cadence })}
            />
          </Row>
          <Row
            label="When a drive is filling up"
            hint={
              cfg().thresholdEnabled
                ? `Starts at ${cfg().thresholdPercent}% full.${
                    st().diskUsedPercent !== null
                      ? ` Your fullest drive is at ${Math.round(st().diskUsedPercent!)}%.`
                      : ""
                  }`
                : undefined
            }
          >
            <Show when={cfg().thresholdEnabled}>
              <input
                type="range"
                min="50"
                max="99"
                aria-label="Start when this full, in percent"
                value={cfg().thresholdPercent}
                onChange={(e) =>
                  void patch({ thresholdPercent: Number(e.currentTarget.value) })
                }
              />
            </Show>
            <Toggle
              label="When a drive is filling up"
              on={cfg().thresholdEnabled}
              onChange={(thresholdEnabled) => void patch({ thresholdEnabled })}
            />
          </Row>
        </div>
      </section>

      <Disclosure
        title="More options"
        hint="Idle and battery rules, startup, limits, individual rules"
      >
        <Show when={cfg().thresholdEnabled}>
          <Row label="Drive to watch">
            <select
              aria-label="Drive to watch"
              onChange={(e) => void patch({ thresholdPath: e.currentTarget.value })}
            >
              <option value="" selected={cfg().thresholdPath === ""}>
                All drives
              </option>
              <For each={appStore.state.drives}>
                {(drive) => (
                  <option
                    value={drive.root}
                    selected={cfg().thresholdPath === drive.root}
                  >
                    {drive.mount} {drive.label}
                  </option>
                )}
              </For>
            </select>
          </Row>
        </Show>
        <Row
          label="Wait until I'm away"
          hint="Held for up to 12 hours, then it runs anyway. A drive filling up doesn't wait."
        >
          <Show when={cfg().runOnlyWhenIdle}>
            <select
              aria-label="Minutes away"
              onChange={(e) =>
                void patch({ idleMinutes: Number(e.currentTarget.value) })
              }
            >
              <For
                each={[...new Set([2, 5, 10, 15, 30, 60, cfg().idleMinutes])].sort(
                  (a, b) => a - b,
                )}
              >
                {(m) => (
                  <option value={String(m)} selected={m === cfg().idleMinutes}>
                    {m} min
                  </option>
                )}
              </For>
            </select>
          </Show>
          <Toggle
            label="Wait until I'm away"
            on={cfg().runOnlyWhenIdle}
            onChange={(runOnlyWhenIdle) => void patch({ runOnlyWhenIdle })}
          />
        </Row>
        <Row label="Not on battery" hint="Ignored when a drive is nearly full.">
          <Toggle
            label="Not on battery"
            on={cfg().skipOnBattery}
            onChange={(skipOnBattery) => void patch({ skipOnBattery })}
          />
        </Row>
        <Row
          label="Start with Windows"
          hint={
            cfg().autostart !== st().autostartRegistered ? (
              <span class="warn-text">Windows didn't accept the change.</span>
            ) : (
              "Opens quietly in the notification area."
            )
          }
        >
          <Toggle
            label="Start with Windows"
            on={cfg().autostart}
            onChange={(autostart) => void patch({ autostart })}
          />
        </Row>
        <Row
          label="Keep running when I close the window"
          hint="Needed for background checks. Quit from the notification area icon."
        >
          <Toggle
            label="Keep running when I close the window"
            on={cfg().minimizeToTray}
            onChange={(minimizeToTray) => void patch({ minimizeToTray })}
          />
        </Row>
        <Row label="Notify me after each run">
          <Toggle
            label="Notify me after each run"
            on={cfg().notify}
            onChange={(notify) => void patch({ notify })}
          />
        </Row>
        <Show when={cfg().autoClean}>
          <Row label="Most to remove in one run" hint="Largest items go first.">
            <Segmented
              label="Most to remove in one run"
              options={[5, 20, 50, 100].map((gb) => ({
                value: gb * GIB,
                label: `${gb} GB`,
              }))}
              value={cfg().maxAutoCleanBytes}
              onChange={(maxAutoCleanBytes) => void patch({ maxAutoCleanBytes })}
            />
          </Row>
          <Row
            label={'Include "Check first" items'}
            hint="They come back, but can cost you a rebuild or a download."
          >
            <Toggle
              label="Include Check first items"
              on={cfg().autoCleanTiers.includes("review")}
              onChange={(on) =>
                void patch({ autoCleanTiers: on ? ["safe", "review"] : ["safe"] })
              }
            />
          </Row>
          <For each={eligible()}>
            {(rule) => (
              <Row label={rule.label} hint={rule.note}>
                <Toggle
                  label={rule.label}
                  on={isRuleAllowed(cfg().autoCleanRuleIds, rule.id)}
                  onChange={(on) =>
                    void patch({
                      autoCleanRuleIds: nextRuleAllowList(
                        cfg().autoCleanRuleIds,
                        eligible().map((r) => r.id),
                        rule.id,
                        on,
                      ),
                    })
                  }
                />
              </Row>
            )}
          </For>
        </Show>
      </Disclosure>

      <Show when={st().history.length > 0}>
        <section>
          <h2>Recent runs</h2>
          <div class="card">
            <For each={st().history.slice(0, 8)}>
              {(run) => (
                <Row
                  label={runSummary(run)}
                  hint={`${TRIGGERS[run.trigger]}, ${formatRelative(run.at)}`}
                />
              )}
            </For>
          </div>
        </section>
      </Show>
    </>
  );
};

export default Automation;
