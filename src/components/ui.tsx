// The app's shared controls. Screens compose these; none of them reads the
// store, so each can be understood on its own.

import {
  createEffect,
  createSignal,
  For,
  on,
  onCleanup,
  Show,
  type Component,
  type JSX,
} from "solid-js";
import type { CheckState } from "../lib/review";
import { splitBytes } from "../lib/format";
import { CheckIcon, ChevronIcon, DashIcon } from "./icons";

const reducedMotion = () =>
  window.matchMedia("(prefers-reduced-motion: reduce)").matches;

/** Glide a number towards its latest value instead of jumping. */
export function useCountUp(value: () => number, ms = 450): () => number {
  const [shown, setShown] = createSignal(value());
  let raf = 0;
  createEffect(
    on(value, (to) => {
      cancelAnimationFrame(raf);
      const from = shown();
      if (from === to || reducedMotion()) return void setShown(to);
      const start = performance.now();
      const step = (now: number) => {
        const t = Math.min(1, (now - start) / ms);
        setShown(from + (to - from) * (1 - (1 - t) ** 3));
        if (t < 1) raf = requestAnimationFrame(step);
      };
      raf = requestAnimationFrame(step);
    }),
  );
  onCleanup(() => cancelAnimationFrame(raf));
  return shown;
}

/** A large byte count: big number, small unit. */
export const BigBytes: Component<{ bytes: number }> = (props) => {
  const shown = useCountUp(() => props.bytes);
  const parts = () => splitBytes(shown());
  return (
    <span class="big">
      {parts().value}
      <small>{parts().unit}</small>
    </span>
  );
};

export const PageHead: Component<{
  title: JSX.Element;
  lede?: JSX.Element;
  children?: JSX.Element;
}> = (props) => (
  <header class="page-head">
    <div>
      <h1>{props.title}</h1>
      <Show when={props.lede}>
        <p class="lede">{props.lede}</p>
      </Show>
    </div>
    <Show when={props.children}>
      <div class="acts">{props.children}</div>
    </Show>
  </header>
);

/** Checkbox that can also be half-ticked, for a group of items. */
export const Check: Component<{
  state: CheckState;
  label: string;
  onChange: (on: boolean) => void;
}> = (props) => (
  <button
    type="button"
    class="check"
    role="checkbox"
    data-state={props.state}
    aria-checked={props.state === "mixed" ? "mixed" : props.state === "on"}
    aria-label={props.label}
    onClick={() => props.onChange(props.state !== "on")}
  >
    <Show when={props.state === "on"}>
      <CheckIcon />
    </Show>
    <Show when={props.state === "mixed"}>
      <DashIcon />
    </Show>
  </button>
);

export const Toggle: Component<{
  on: boolean;
  label: string;
  disabled?: boolean;
  onChange: (on: boolean) => void;
}> = (props) => (
  <input
    type="checkbox"
    class="toggle"
    role="switch"
    aria-label={props.label}
    checked={props.on}
    disabled={props.disabled}
    onChange={(e) => {
      const el = e.currentTarget;
      props.onChange(el.checked);
      // Show what is stored, not what was clicked: a save can fail.
      el.checked = props.on;
    }}
  />
);

/** Pick one of a few options. */
export function Segmented<T>(props: {
  label: string;
  options: readonly { value: T; label: string }[];
  value: T;
  onChange: (value: T) => void;
}): JSX.Element {
  return (
    <div class="seg" role="group" aria-label={props.label}>
      <For each={props.options}>
        {(option) => (
          <button
            type="button"
            aria-pressed={props.value === option.value}
            onClick={() => props.onChange(option.value)}
          >
            {option.label}
          </button>
        )}
      </For>
    </div>
  );
}

/** A setting: what it is on the left, its control on the right. */
export const Row: Component<{
  label: JSX.Element;
  hint?: JSX.Element;
  children?: JSX.Element;
}> = (props) => (
  <div class="row">
    <div class="row-text">
      <div class="row-label">{props.label}</div>
      <Show when={props.hint}>
        <div class="hint">{props.hint}</div>
      </Show>
    </div>
    <Show when={props.children}>
      <div class="row-ctl">{props.children}</div>
    </Show>
  </div>
);

/**
 * Arrow keys for a `role="radiogroup"`: move to the next option and pick it.
 * Give each option `tabIndex` 0 when picked and -1 otherwise.
 */
export function radioKeys(e: KeyboardEvent & { currentTarget: HTMLElement }) {
  const step = { ArrowRight: 1, ArrowDown: 1, ArrowLeft: -1, ArrowUp: -1 }[e.key];
  if (!step) return;
  e.preventDefault();
  const options = [
    ...e.currentTarget.querySelectorAll<HTMLElement>("[role=radio]"),
  ];
  const at = options.indexOf(document.activeElement as HTMLElement);
  const next = options[(at + step + options.length) % options.length];
  next.focus();
  next.click();
}

/** Big either/or choice with an explanation each. */
export const Choice: Component<{
  on: boolean;
  title: string;
  children: JSX.Element;
  onPick: () => void;
}> = (props) => (
  <button
    type="button"
    class="choice"
    role="radio"
    aria-checked={props.on}
    tabIndex={props.on ? 0 : -1}
    onClick={props.onPick}
  >
    <span class="choice-dot" aria-hidden="true" />
    <span>
      <b>{props.title}</b>
      <span class="hint">{props.children}</span>
    </span>
  </button>
);

/** Panel that opens and closes smoothly. Children mount on first open. */
export const Expander: Component<{ open: boolean; children: JSX.Element }> = (
  props,
) => {
  const [seen, setSeen] = createSignal(false);
  createEffect(() => {
    if (props.open) setSeen(true);
  });
  return (
    <div class="expander" data-open={props.open} inert={!props.open}>
      <div>
        <Show when={seen()}>{props.children}</Show>
      </div>
    </div>
  );
};

/** A titled block whose details stay folded away until asked for. */
export const Disclosure: Component<{
  title: JSX.Element;
  hint?: JSX.Element;
  children: JSX.Element;
}> = (props) => {
  const [open, setOpen] = createSignal(false);
  return (
    <section class="card">
      <button
        type="button"
        class="disclosure"
        aria-expanded={open()}
        onClick={() => setOpen(!open())}
      >
        <ChevronIcon class="ico chev" />
        <span>
          <b>{props.title}</b>
          <Show when={props.hint}>
            <span class="hint">{props.hint}</span>
          </Show>
        </span>
      </button>
      <Expander open={open()}>
        <div class="disclosure-body">{props.children}</div>
      </Expander>
    </section>
  );
};

/** Renders a long list a page at a time, so opening one stays instant. */
export function PagedList<T>(props: {
  items: T[];
  page?: number;
  children: (item: T) => JSX.Element;
}): JSX.Element {
  const page = () => props.page ?? 25;
  const [shown, setShown] = createSignal(page());
  const rest = () => props.items.length - shown();
  return (
    <>
      <For each={props.items.slice(0, shown())}>{props.children}</For>
      <Show when={rest() > 0}>
        <button
          type="button"
          class="link more"
          onClick={() => setShown(shown() + page() * 4)}
        >
          Show {Math.min(rest(), page() * 4)} more of {rest()}
        </button>
      </Show>
    </>
  );
}

/** Used/free bar for a drive. */
export const Meter: Component<{ percent: number; label?: string }> = (props) => (
  <span
    class="meter"
    data-full={props.percent >= 85}
    role={props.label ? "img" : undefined}
    aria-label={props.label}
    aria-hidden={props.label ? undefined : "true"}
  >
    <i style={{ transform: `scaleX(${Math.min(props.percent, 100) / 100})` }} />
  </span>
);

const RADIUS = 130;
const TURN = 2 * Math.PI * RADIUS;

/** Progress ring with content in the middle. */
export const Ring: Component<{
  percent: number;
  busy?: boolean;
  children: JSX.Element;
}> = (props) => (
  <div class="ring" data-busy={!!props.busy}>
    <svg viewBox="0 0 280 280" aria-hidden="true">
      <circle class="ring-track" cx="140" cy="140" r={RADIUS} />
      <circle
        class="ring-value"
        cx="140"
        cy="140"
        r={RADIUS}
        stroke-dasharray={String(TURN)}
        stroke-dashoffset={TURN * (1 - Math.min(props.percent, 100) / 100)}
      />
      <Show when={props.busy}>
        <circle
          class="ring-sweep"
          cx="140"
          cy="140"
          r={RADIUS}
          stroke-dasharray={`${TURN * 0.08} ${TURN * 0.92}`}
        />
      </Show>
    </svg>
    <div class="ring-body">{props.children}</div>
  </div>
);

/** Modal dialog. The platform handles focus, Esc and the backdrop. */
export const Dialog: Component<{
  title: string;
  onClose: () => void;
  children: JSX.Element;
  actions: JSX.Element;
}> = (props) => {
  let el!: HTMLDialogElement;
  createEffect(() => {
    if (!el.open) el.showModal();
  });
  // Closing, rather than just disappearing, hands focus back to the opener.
  onCleanup(() => el.close());
  return (
    <dialog
      ref={el}
      aria-label={props.title}
      onCancel={(e) => {
        e.preventDefault();
        props.onClose();
      }}
      onClick={(e) => e.target === el && props.onClose()}
    >
      <div class="dialog">
        <h2>{props.title}</h2>
        <div class="dialog-body">{props.children}</div>
        <div class="dialog-acts">{props.actions}</div>
      </div>
    </dialog>
  );
};
