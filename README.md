<div align="center">

<img src="assets/safai-banner.png" alt="Safai — Reclaim your disk. Safely." width="100%" />

<br />

<img src="assets/safai-logo.svg" alt="Safai logo" width="88" />

### Reclaim gigabytes of disk space on your dev machine — safely.

Safai finds the caches, build artifacts, and junk your tools quietly pile up,
tells you what's safe to remove, and cleans it up to the Recycle Bin in a couple
of clicks. No guesswork. No `rm -rf` regrets.

Built in **Rust** — it reads 5.3 million files in **19 seconds**,
[**≈35× faster**](#-performance) than PowerShell's `Get-ChildItem`.

[![Download for Windows](https://img.shields.io/badge/Download-Windows%20.exe-2f5fad?style=for-the-badge&logo=windows&logoColor=white)](https://github.com/AffanShaikhsurab/safai/releases/latest)

</div>

---

## The problem

If you write code, your drive is slowly drowning.

`node_modules` you forgot about. A `target/` folder that's bigger than your whole
project. `uv`, `npm`, `pnpm`, `gradle`, `bun`, `pip`, and `cargo` caches that grow
forever and never clean themselves. Editor databases and workspace history that
balloon to tens of gigabytes. Downloaded model weights you used once.

You *know* space is disappearing — but figuring out **what** is safe to delete
means digging through `AppData`, guessing at folder names, and hoping you don't
break a project. Most people just... don't. Until the disk is full.

## What Safai does

Safai scans the places developer junk actually hides and shows you a clear,
sorted picture of what you can get back:

- **📊 See where your space went** — the **Storage** page maps every drive by what
  the files are: apps, projects, caches, photos, phone backups and more. Click a
  block to see its largest folders. It only reads, never deletes.
- **🔍 One-click scan** — finds package-manager caches, `node_modules` and build
  outputs, editor/app data, temp files, downloaded models, and any other large
  folders — for *any* toolchain, not just a hard-coded few. Results are sorted by
  the question you actually have: **safe to remove**, **projects you haven't used
  lately**, **check first**, and **be careful**.
- **🌿 Finished worktrees and spare clones** — coding agents leave a checkout
  behind for every task. Safai finds them on every drive and offers only those it
  can show lose nothing: no uncommitted or untracked files, no unpushed work, and
  no ignored file (like `.env`) that exists only there. Everything else is listed
  with the reason it was kept.
- **🟢 Safety, built in** — every finding is tagged **Safe** (regenerates on its
  own), **Review**, or **Caution** (your data — never selected for you). Safe
  items are pre-selected; the risky stuff always needs your explicit yes.
- **🗑️ Recycle Bin by default** — nothing is gone forever unless you deliberately
  choose permanent deletion. Guardrails stop anything outside your own folders
  from ever being touched.
- **⏹️ Stop whenever** — happy with what you've found mid-scan? Hit **Stop** and
  review what's there so far. Cleanups can be stopped too.
- **🔔 Get notified** — kick off a scan or cleanup and walk away; Safai pings you
  when it's done.
- **🤖 Or never think about it again** — turn on **Automation** and Safai keeps
  watch from the tray: run daily/weekly, or whenever your drive crosses a fullness
  threshold you pick. Choose *scan and tell me*, or pre-approve specific safe
  caches and let it reclaim them on its own. It waits until you're idle and on
  power, and runs at background I/O priority so you never feel it.
- **🌌 Made to look at** — three themes: **Nebula** (a pixel-art night sky),
  **Void** (the same sky without the blue) and **Pulsar** (plain, no background).

## How it helps

- **Free up 10s of GBs in minutes** without a terminal or a wiki of folder paths.
- **Never delete something you'll regret** — clear safety tiers + Recycle Bin.
- **Works for your stack** — Node, Python, Rust, Go, Java/Gradle, Flutter/Dart,
  and more; plus generic large-folder discovery for everything else.
- **Stays out of your way** — scan, get notified, review the biggest wins first
  (results are sorted largest → smallest), clean, done.

---

## ⚡ Performance

The scanner is written in **Rust**, and the whole point of that choice is this
part: measuring a disk means touching millions of files, and anything slower than
"a few seconds" turns into an app nobody opens twice.

Scanning `C:\Users\<you>` — **5,333,449 files, 285.9 GiB**:

| Tool | Time | Files/sec |
| --- | --- | --- |
| `Get-ChildItem -Recurse` (PowerShell) | 676.4 s | ~7,900 |
| **Safai** | **19.1 s** | **~279,000** |

### ≈35× faster than the tool Windows gives you

Both walked the same tree and agreed on the total to within **0.0025%** (~7.6 MB
out of 286 GB), so that gap is traversal speed, not one tool doing less work.

<details>
<summary><b>Methodology, and how to reproduce it</b></summary>

```powershell
./benchmarks/run-benchmark.ps1 -SkipDir
```

Reference machine: Windows 11 (build 26200), Intel Core i5-13420H (8C/12T),
31.7 GB RAM, NVMe SSD, NTFS, rustc 1.97.1 release build.

- Both contenders answer one identical question: *what is the total byte size of
  this tree?* Safai's side calls `safai_core::measure::dir_size` — the real
  function the app uses during a scan, not a benchmark-only rewrite.
- Every contender gets an untimed **warm-up pass** first, so nobody pays for
  populating the NTFS metadata cache while the others don't.
- Safai's figure is the **best of 3** timed runs (median 20.9 s, mean 20.6 s).
  The PowerShell figure is a single warm pass — at ~11 minutes each, repeating it
  wasn't worth the wall clock.
- `cmd /c dir /s` isn't listed: it didn't finish two passes over this tree in
  25 minutes. It's clearly slower than PowerShell here, but "we stopped waiting"
  isn't a measurement, so it isn't presented as one.
- **Numbers are machine-specific.** Run the script on yours.

Full write-up, including why the totals differ slightly, in
**[benchmarks/README.md](./benchmarks/README.md)**.

</details>

### Where the speed comes from

- **Parallel work-stealing traversal** across every core. Directory trees are
  wildly unbalanced, so splitting "one thread per folder" leaves most threads
  idle behind the one huge folder. Work stealing means every thread piles onto
  whatever is left.
- **One syscall per entry** — sizes come from the directory listing itself, not a
  follow-up `metadata()` call per file. Across 5.3M files that halves the syscall
  count.
- **Pruning** — the walker never descends into a directory it's already treating
  as a single unit, so sizing `node_modules` doesn't mean visiting its contents
  twice.
- **No object churn** — `Get-ChildItem` allocates a full `FileInfo` per file. At
  this scale, that allocation and GC pressure *is* the runtime.
- **Background I/O priority** for scheduled scans, so automatic maintenance never
  competes with what you're actually doing.

---

## Getting started

### Download (Windows)

Grab the latest installer from
[**Releases**](https://github.com/AffanShaikhsurab/safai/releases/latest) —
download the `.exe` and run it.

### Build from source

Safai is a small native desktop app (built with [Tauri](https://tauri.app),
Rust, and SolidJS). It currently targets **Windows**.

### Prerequisites

- [**Rust**](https://www.rust-lang.org/tools/install) (stable toolchain)
- [**Node.js**](https://nodejs.org) 18+ and npm
- The [Tauri prerequisites](https://tauri.app/start/prerequisites/) for your OS
  (on Windows: the WebView2 runtime, usually already installed)

### Run it

```bash
# 1. Clone
git clone <your-repo-url> safai
cd safai

# 2. Install frontend dependencies
npm install

# 3. Launch the app in development
npm run tauri dev
```

### Build an installer

```bash
npm run tauri build
```

The installer is produced under `src-tauri/target/release/bundle/`.

---

## Using Safai

1. **Scan** — on **Clean up**, tick your drives and press **Scan**. *Scan options*
   adds extra folders, or a thorough scan that also measures large folders Safai
   doesn't recognise.
2. **Review** — what's safe is already ticked. Open any line to see the exact
   folders, what they are, and when they last changed.
3. **Remove** — choose **Recycle Bin** (you can undo it; the space comes back when
   you empty the bin) or **Delete permanently** (frees the space right away).
   Safai re-checks every item first and tells you what it left alone, and why.

Your last results are still there, and still usable, after a restart.

### Look

**Settings → Look.** With the two sky themes you can also tune the comets, stars,
pixel size, horizon and movement. Movement always follows your system's
reduce-motion setting.

### Work on the interface

`npm run dev` opens the interface in a normal browser with sample data, so you can
change a screen without building the app. Add `?empty`, `?fail` or `?slow` to the
address to see those states.

---

## Brand assets

| File | What it is |
| --- | --- |
| `assets/safai-logo.svg` | The logo. Hand-drawn on a 4-unit pixel grid, so it holds up at favicon size. |
| `assets/safai-banner.png` | The README banner, rendered at 2x. |
| `assets/banner.html` · `assets/logo.html` | The **sources**. Both PNGs are generated, not hand-edited. |

```bash
npm run assets          # re-render both
```

Rendering goes through `scripts/render-asset.mjs`, which drives whichever
Chromium-based browser is already installed via `--headless --screenshot` — no
180MB Puppeteer download for a job Edge already does.

Two deliberate choices in the banner source: the wordmark is built from a
hand-authored 5×7 pixel bitmap rather than set in a webfont (a headless render
can't guarantee a font request resolves, and a silent fallback to Courier would
ship a broken banner), and the starfield uses a seeded PRNG so re-rendering
produces a byte-identical sky instead of a meaningless binary diff.

## Is it safe?

Yes — safety is the whole point:

- **Recycle Bin by default** — deletions are recoverable unless you opt into
  permanent removal.
- **Guardrails** — Safai only ever deletes inside your own known locations,
  never system paths.
- **You're always in control** — nothing is removed without a confirmation, and
  a dry-run preview shows exactly what will go.

---

### Keep a developer machine small (CLI)

- `safai map` shows what fills each drive, by category. Files that package
  managers hard-link into many projects are counted once.
- `safai offload <project>` removes an unused project whose work is all on its
  remote, and leaves a small folder with your ignored files (such as `.env`) and a
  `RESTORE.cmd` that clones it back. It never commits or pushes for you: if
  something isn't online yet, it says what and stops.
- **Automation → Finished git worktrees** (off by default) removes worktrees that
  are merged or pushed and unused for three days.

Sizes are what a folder occupies on disk. If a file is hard-linked into another
folder too (pnpm and uv do this), its space comes back only when both are gone.

## Use Safai with your coding agent

You don't have to open the desktop app. Agents (Cursor, Claude Code, and similar)
can scan and reclaim space through the headless CLI — same engine and guardrails
as the UI. Deletes still need **your** explicit yes in chat.

### 1. Install the CLI

```bash
npm install -g safai
```

Or from this repo:

```bash
cargo build -p safai-cli --release
# Binary: target/release/safai.exe
```

### 2. Give the agent the skill

This repo ships skills the agent can load:

- Cursor: `.cursor/skills/safai/`
- Claude Code: `.claude/skills/safai/`

Open this project in the agent, or point it at those folders. The skill teaches
scan → summarize → ask you → preview → delete with `--yes` only after you approve.

### 3. Copy-paste this prompt

```
Use the Safai CLI (`npm i -g safai` if needed) to check my disk for reclaimable
developer junk (caches, node_modules, build artifacts).

1. Run: safai scan --progress
2. Summarize the largest Safe wins with sizes and item ids.
3. Do NOT delete anything yet — propose what to clean and wait for my yes.
4. Only after I approve: safai preview --ids … then safai delete --ids … --token … --yes
   (Recycle Bin by default; never --permanent unless I ask).

Stay inside Safai's guardrails. Prefer Safe tier. Never invent paths — use ids
from the scan only.
```

Useful commands:

```bash
safai roots
safai detect-tools
safai drive-info
safai map [PATH]... [--top N] [--json]      # whole drive by category, read-only
safai scan [--root PATH]... [--quick] [--progress]
safai preview --ids id1,id2                 # or --category worktree / --rule … / --tier …
safai delete --ids id1,id2 --token <confirm_token> --yes
safai offload PATH... [--yes]               # without --yes: check only
safai restore PATH
```

---

## Contributing

Contributions are welcome! See **[CONTRIBUTING.md](./CONTRIBUTING.md)** to get set
up and learn how to propose changes.

## License

[MIT](./LICENSE) © Safai
