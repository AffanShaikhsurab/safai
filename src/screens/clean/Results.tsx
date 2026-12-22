import {
  createMemo,
  createSignal,
  For,
  Show,
  type Component,
  type JSX,
} from "solid-js";
import { appStore } from "../../state/store";
import { categoryMeta } from "../../lib/categories";
import {
  formatIdle,
  INACTIVE_DAY_CHOICES,
  type DevProject,
} from "../../lib/devprojects";
import { perDriveTotals } from "../../lib/drives";
import { formatBytes, relativeTime } from "../../lib/format";
import { openPath } from "../../lib/tauri";
import {
  buildReview,
  checkState,
  type ReviewGroup,
  type ReviewSection,
  type SectionId,
} from "../../lib/review";
import type { CleanupItem } from "../../lib/types";
import {
  BigBytes,
  Check,
  Disclosure,
  Expander,
  PagedList,
  PageHead,
  Segmented,
} from "../../components/ui";
import { ChevronIcon, FolderIcon } from "../../components/icons";
import Confirm from "./Confirm";

const SECTIONS: Record<SectionId, { title: string; hint: string }> = {
  safe: {
    title: "Safe to remove",
    hint: "Your tools make these again on their own.",
  },
  projects: {
    title: "Projects you haven't used lately",
    hint: "Only downloaded packages and build output. Your code stays. One install or build brings them back.",
  },
  review: {
    title: "Check first",
    hint: "Probably fine to remove, but have a look.",
  },
  caution: {
    title: "Be careful",
    hint: "May be your only copy, or slow to get back. Safai never selects these for you.",
  },
};

const Reveal: Component<{ path: string }> = (props) => (
  <button
    type="button"
    class="reveal"
    title="Show in File Explorer"
    aria-label={`Show ${props.path} in File Explorer`}
    onClick={() =>
      void openPath(props.path).catch((e) =>
        appStore.showProblem("Couldn't open that folder", e),
      )
    }
  >
    <FolderIcon />
  </button>
);

/** One expandable line covering several items. */
const GroupRow: Component<{
  name: string;
  hint: string;
  bytes: number;
  items: CleanupItem[];
  children: JSX.Element;
}> = (props) => {
  const [open, setOpen] = createSignal(false);
  const state = createMemo(() =>
    checkState(props.items, appStore.state.selected),
  );
  return (
    <div class="group">
      <div class="group-row">
        <Check
          state={state()}
          label={`Select ${props.name}`}
          onChange={(on) => appStore.toggleItems(props.items, on)}
        />
        <button
          type="button"
          class="group-open"
          aria-expanded={open()}
          onClick={() => setOpen(!open())}
        >
          <span class="group-text">
            <b>{props.name}</b>
            <span class="hint">{props.hint}</span>
          </span>
          <span class="size">{formatBytes(props.bytes)}</span>
          <ChevronIcon class="ico chev" />
        </button>
      </div>
      <Expander open={open()}>
        <div class="items">{props.children}</div>
      </Expander>
    </div>
  );
};

const ItemRow: Component<{ item: CleanupItem; name?: string }> = (props) => {
  const on = () => !!appStore.state.selected[props.item.id];
  return (
    <div class="item">
      <Check
        state={on() ? "on" : "off"}
        label={`Select ${props.item.path}`}
        onChange={(next) => appStore.toggleItem(props.item.id, next)}
      />
      <div class="item-text">
        <div>{props.name ?? props.item.label}</div>
        <div class="path" title={props.item.path}>
          <bdi>{props.item.path}</bdi>
        </div>
        <Show when={props.item.note}>
          <div class="hint">{props.item.note}</div>
        </Show>
      </div>
      <Show when={props.item.lastModifiedSecs}>
        {(at) => <span class="hint when">{relativeTime(at())}</span>}
      </Show>
      <span class="size">{formatBytes(props.item.sizeBytes)}</span>
      <Reveal path={props.item.path} />
    </div>
  );
};

const CategoryRow: Component<{ group: ReviewGroup }> = (props) => {
  const meta = () => categoryMeta(props.group.category);
  return (
    <GroupRow
      name={meta().label}
      hint={`${props.group.items.length} item${
        props.group.items.length === 1 ? "" : "s"
      }. ${meta().blurb}`}
      bytes={props.group.bytes}
      items={props.group.items}
    >
      <PagedList items={props.group.items}>
        {(item) => <ItemRow item={item} />}
      </PagedList>
    </GroupRow>
  );
};

const ProjectRow: Component<{ project: DevProject }> = (props) => {
  const idle = () =>
    props.project.idleDays === null
      ? "last use unknown"
      : props.project.idleDays === 0
        ? "used today"
        : `not used for ${formatIdle(props.project.idleDays)}`;
  return (
    <GroupRow
      name={props.project.name}
      hint={`${props.project.kind}, ${idle()}`}
      bytes={props.project.totalBytes}
      items={props.project.items}
    >
      <For each={props.project.items}>
        {(item) => (
          <ItemRow
            item={item}
            name={item.path.slice(props.project.root.length + 1) || item.path}
          />
        )}
      </For>
    </GroupRow>
  );
};

const Section: Component<{ section: ReviewSection }> = (props) => {
  const text = () => SECTIONS[props.section.id];
  return (
    <section class="review" data-tier={props.section.id}>
      <div class="review-head">
        <div>
          <h2>{text().title}</h2>
          <p class="hint">{text().hint}</p>
        </div>
        <span class="size">{formatBytes(props.section.bytes)}</span>
      </div>
      <Show when={props.section.id === "projects"}>
        <div class="pick-days">
          <span class="hint">Select projects not used for</span>
          <Segmented
            label="Select projects not used for"
            options={INACTIVE_DAY_CHOICES.map((d) => ({
              value: d as number,
              label: `${d} days`,
            }))}
            value={appStore.state.devInactiveDays}
            onChange={(d) => appStore.setDevInactiveDays(d)}
          />
        </div>
      </Show>
      <div class="card">
        <For each={props.section.groups}>
          {(group) => <CategoryRow group={group} />}
        </For>
        <PagedList items={props.section.projects} page={8}>
          {(project) => <ProjectRow project={project} />}
        </PagedList>
      </div>
    </section>
  );
};

const Results: Component = () => {
  const s = appStore.state;
  const [confirming, setConfirming] = createSignal(false);

  const drives = createMemo(() =>
    s.report ? perDriveTotals(s.report.groups.flatMap((g) => g.items)) : [],
  );
  // A cleanup can take the last finding off the chosen drive.
  const drive = () =>
    drives().some((d) => d.mount === s.driveFilter) ? s.driveFilter : null;
  const sections = createMemo(() =>
    s.report
      ? buildReview(s.report, drive(), Math.floor(Date.now() / 1000))
      : [],
  );
  const kept = () => s.report?.keptCheckouts ?? [];
  const stale = () =>
    s.scannedAt !== null && Date.now() / 1000 - s.scannedAt > 2 * 86_400;

  return (
    <div class="page">
      <Show
        when={sections().length > 0}
        fallback={
          <PageHead
            title="Nothing to clean up"
            lede="No leftovers that are safe to remove. The Storage page shows what else is using space."
          >
            <button type="button" class="btn" onClick={appStore.reset}>
              Scan again
            </button>
            <button
              type="button"
              class="btn primary"
              onClick={() => appStore.setView("storage")}
            >
              See what's using space
            </button>
          </PageHead>
        }
      >
        <PageHead
          title={
            <>
              <BigBytes bytes={appStore.reclaimableSelectedBytes()} /> selected
            </>
          }
          lede={
            <>
              Safai ticked what's safe. Open any line to see exactly what's in it.
              <Show when={s.scannedAt}>
                {(at) => <> Scanned {relativeTime(at())}.</>}
              </Show>
              <Show when={stale()}>
                {" "}
                <span class="warn-text">Scan again for up-to-date results.</span>
              </Show>
            </>
          }
        >
          <button type="button" class="btn" onClick={appStore.reset}>
            New scan
          </button>
        </PageHead>

        <Show when={drives().length > 1}>
          <Segmented
            label="Show drive"
            options={[
              { value: null as string | null, label: "All drives" },
              ...drives()
                .filter((d) => d.mount)
                .map((d) => ({ value: d.mount, label: d.mount as string })),
            ]}
            value={drive()}
            onChange={appStore.setDriveFilter}
          />
        </Show>

        <For each={sections()}>{(section) => <Section section={section} />}</For>
      </Show>

      <Show when={kept().length > 0}>
        <Disclosure
          title={`${kept().length} repo cop${
            kept().length === 1 ? "y" : "ies"
          } kept because of unsaved work`}
          hint="Worth a look: some of this work may exist only on this PC."
        >
          <PagedList items={kept()}>
            {(checkout) => (
              <div class="item">
                <div class="item-text">
                  <div class="path" title={checkout.path}>
                    <bdi>{checkout.path}</bdi>
                  </div>
                  <div class="hint">{checkout.reasons.join(", ")}</div>
                </div>
                <Reveal path={checkout.path} />
              </div>
            )}
          </PagedList>
        </Disclosure>
      </Show>

      <Show when={(s.report?.warnings.length ?? 0) > 0}>
        <Disclosure
          title="Some places couldn't be checked"
          hint={`${s.report!.warnings.length} note${
            s.report!.warnings.length === 1 ? "" : "s"
          } from the scan`}
        >
          <For each={s.report!.warnings}>
            {(warning) => <p class="hint">{warning}</p>}
          </For>
        </Disclosure>
      </Show>

      <Show when={sections().length > 0}>
        <div class="commit" data-on={appStore.selectedCount() > 0}>
          <span>
            <b>{formatBytes(appStore.reclaimableSelectedBytes())}</b>
            <span class="hint">
              {" "}
              in {appStore.selectedCount()} item
              {appStore.selectedCount() === 1 ? "" : "s"}
              <Show when={drive()}> across all drives</Show>
            </span>
          </span>
          <button
            type="button"
            class="btn primary"
            disabled={appStore.selectedCount() === 0}
            onClick={() => setConfirming(true)}
          >
            Remove selected…
          </button>
        </div>
      </Show>

      <Show when={confirming()}>
        <Confirm onClose={() => setConfirming(false)} />
      </Show>
    </div>
  );
};

export default Results;
