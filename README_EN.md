# 仓衡 RepoBalance

[简体中文](README.md) | English

[![AtomGit G-Star](https://atomgit.com/dickeryang/repo-balance/star/new_badge.svg)](https://atomgit.com/dickeryang/repo-balance)
[![AtomGit Star](https://atomgit.com/dickeryang/repo-balance/star/badge.svg)](https://atomgit.com/dickeryang/repo-balance)
[![AtomGit Fork](https://atomgit.com/dickeryang/repo-balance/fork/badge.svg)](https://atomgit.com/dickeryang/repo-balance)
[![AtomGit Download](https://atomgit.com/dickeryang/repo-balance/download/badge.svg)](https://atomgit.com/dickeryang/repo-balance/releases)
[![CI](https://github.com/dickeryang/repo-balance/actions/workflows/ci.yml/badge.svg)](https://github.com/dickeryang/repo-balance/actions/workflows/ci.yml)

RepoBalance ("仓衡", *cāng héng* — a granary scale) is a cross-platform desktop app that runs a structured health checkup on your local Git repositories: large files, zombie branches, commit habits, dependency health and leaked secrets, producing an exportable checkup report. It was built independently with the Huawei Cloud CodeArts coding agent.

**Everything stays on your machine** — scanning never touches the network, there is no telemetry, and secret evidence is masked before it ever leaves the Rust core. The single exception is the update check you trigger yourself (off by default).

## Hosting & Sync

The canonical hosting for China is **AtomGit**, and the project joins the [AtomGit G-Star Program](https://atomgit.com/GitCode/G-Star_guiding).

<a href="https://atomgit.com/dickeryang/repo-balance"><img src="docs/AtomGit-logo.svg" alt="AtomGit" width="28"></a> [Hosted on AtomGit: https://atomgit.com/dickeryang/repo-balance](https://atomgit.com/dickeryang/repo-balance)

| Platform | URL | Notes |
|---|---|---|
| AtomGit (canonical in China) | https://atomgit.com/dickeryang/repo-balance | Official host; where the G-Star certification lives |
| GitHub (international mirror) | https://github.com/dickeryang/repo-balance | Kept in sync with AtomGit |

> **Sync policy:** every release pushes the same commit to both remotes. G-Star requires that a mirrored platform never falls more than one month behind, otherwise AtomGit may revoke the certification — so "push to both remotes" is a mandatory release step here.

## Demo

**Pick a repository and start the checkup:**

![Select repository demo](docs/repobalance-git-demo-repo-select.gif)

**Scan history comparison (new / resolved findings):**

![History comparison demo](docs/repobalance-git-demo-history-compare.gif)

### Generate the demo repository (see every checker in action)

`demo-repo/` is a synthetic sample generated locally (it is git-ignored, so a fresh clone does not contain it). One command creates it:

```bash
bash scripts/build-demo-fixture.sh
```

The script is **idempotent** and never rewrites or amends existing commits. It produces four kinds of synthetic data:

| Fixture | Checker it exercises |
|---|---|
| `big.bin` (5 MiB, committed and still in the worktree) | Big files · Warning |
| `.env` (with assignments) | Leaked secrets · Warning |
| `old-branch` (holds an unmerged `wip` commit) | Zombie branches · Info |
| `leaked.txt` (`DEMO KEY` placeholder block) | The secrets stop-word allowlist (produces no finding) |

Then either click "试试演示仓库 demo-repo" in the app, or scan it from the CLI:

```bash
cargo run -p rb-core --bin rb scan ./demo-repo
```

## Tech Stack

| Layer | Technology |
|---|---|
| Desktop shell | Tauri 2 (native Rust WebView, zero Electron) |
| Frontend | Vue 3 + TypeScript + Pinia + Vite 4 |
| Checker core | Rust (git2 + rayon + serde + thiserror + wasmi plugin sandbox) |
| IPC | Tauri IPC (invoke commands + emit events) |

## Prerequisites

| Tool | Minimum | Notes |
|---|---|---|
| Rust | 1.88+ | Dependency-graph MSRV floor (`darling` / `plist` / `time` declare 1.88); `rustup update stable` |
| Node.js | 14.18+ | Required by Vite 4 |
| npm | 6+ | or pnpm / yarn |
| Windows SDK | 10+ | Windows builds only (`dbghelp.lib` + `advapi32.lib`) |

### Install the Tauri CLI

```bash
cargo install tauri-cli --version "^2"
```

## Development

### 1. Install frontend dependencies

```bash
cd ui
npm install --registry https://registry.npmjs.org/
cd ..
```

> If your npm default registry is an internal mirror, pass `--registry https://registry.npmjs.org/` — packages such as `@tauri-apps/api` must come from the official registry.

### 2. Start the dev server

**Option A (recommended): one-shot Tauri dev**

```bash
cargo tauri dev
```

This starts the Vite dev server (port 5173) plus Rust hot reload and opens a 1200×800 desktop window.

**Option B: separate terminals**

```bash
# Terminal 1: frontend dev server
cd ui && npm run dev

# Terminal 2: Rust side
cargo run -p rb-app
```

### 3. Quality gates

These are exactly the checks CI runs ([`.github/workflows/ci.yml`](.github/workflows/ci.yml)) — please run them locally before pushing:

```bash
# Rust formatting (rustfmt)
cargo fmt --all -- --check

# Rust lint (warnings are errors)
cargo clippy --all-targets --workspace -- -D warnings

# Rust tests
cargo test --workspace

# Example plugin build + ABI validation, Action / advisory index script regression
bash scripts/build-example-plugin.sh
python3 scripts/test_action_comment.py
python3 scripts/test_build_vuln_index.py

# Frontend lint + unit tests + build
cd ui && npm run lint && npm run test && npm run build
```

> CI also runs two separate jobs: **dependency licence & vulnerability audit** (cargo-deny, configured in [`deny.toml`](deny.toml)) and a **rb-core coverage summary** (cargo-llvm-cov).

## Build & Release

### Production build

```bash
cargo tauri build
```

This runs, in order:

1. `npm run build` (frontend output → `ui/dist/`)
2. `cargo build --release -p rb-app --features custom-protocol` (optimized Rust build, frontend assets embedded)
3. Platform installer packaging

Artifacts land in `target/release/bundle/`:

| Platform | Artifact | Path |
|---|---|---|
| Windows | `.msi` installer + `.exe` | `target/release/bundle/msi/` |
| Windows | NSIS `.exe` installer | `target/release/bundle/nsis/` |
| macOS | `.dmg` + `.app` | `target/release/bundle/dmg/` |
| Linux | `.deb` + `.AppImage` | `target/release/bundle/deb/` |

### Installing and first launch (unsigned builds)

Release artifacts are **not code-signed** (the usual state for open-source projects), so the OS will block the first launch:

| Platform | Prompt | Workaround |
|---|---|---|
| macOS | "Apple could not verify … is free of malware" | Right-click the app → Open; or `xattr -dr com.apple.quarantine "/Applications/仓衡.app"` |
| Windows | SmartScreen warning | "More info" → "Run anyway" |

If that is not acceptable to you, build from source — every build step above is reproducible locally.

### Frontend only (no desktop bundle)

```bash
cd ui && npm run build
```

Produces `ui/dist/` (`index.html` + `assets/`), usable as a web preview or embedded in another container.

### Rust binary only (no installer)

```bash
cargo build --release -p rb-app --features custom-protocol
```

Produces `target/release/rb-app` (`rb-app.exe` on Windows) with the frontend assets already embedded — runnable directly.

> ⚠️ `--features custom-protocol` is **required**. Without it Tauri compiles in dev mode (`tauri-build` sets `cfg(dev)`), which does not embed the frontend and instead loads it from `devUrl` (`http://localhost:5173`); with no dev server running the window renders blank.

## CLI Mode (no GUI)

`rb-core` also compiles as a standalone command-line tool with no Tauri dependency:

```bash
cargo run -p rb-core --bin rb scan ./demo-repo
```

It prints the repository summary plus the checkup findings (severity, masked evidence, remediation advice).

Remote repositories go through the same pipeline (shallow-cloned into a temp directory, cleaned up on exit, nothing persisted locally):

```bash
cargo run -p rb-core --bin rb scan-url https://host/repo.git
```

Ignore rules can also be **validated read-only** (same semantics as the GUI editor's dry run; nothing is written):

```bash
cargo run -p rb-core --bin rb ignore ./demo-repo
```

It prints how many user rules and built-in defaults apply, and lists rules that would silently do nothing (empty pattern / backslash / duplicate). Exit code 1 when any suspicious rule is found, so it fits CI or a pre-commit hook.

Checkers can also be extended with WASM plugins (sandboxed, zero host imports):

```bash
# Validate the plugin ABI / metadata read-only
cargo run -p rb-core --bin rb plugin ./todo-scan.wasm

# Load one or more plugins for a scan
cargo run -p rb-core --bin rb scan ./demo-repo --plugin ./todo-scan.wasm
```

The plugin ABI (`rb_alloc` / `rb_meta` / `rb_check`), input/output JSON and resource limits are documented in [`docs/plugins.md`](docs/plugins.md) (Chinese). In `--json` output, `pluginCount` is the number of plugins actually loaded for the scan. A minimal example plugin ships in `examples/plugins/todo-scan/`; run `bash scripts/build-example-plugin.sh` to build and validate it.

Offline advisory DB and report baselines (see [`docs/ci-integration.md`](docs/ci-integration.md) for CI details):

```bash
# Explicitly create / refresh an in-repo baseline (atomic write; convention .repobalance/baseline.json)
cargo run -p rb-core --bin rb scan ./demo-repo --save-baseline .repobalance/baseline.json

# Scan against the baseline: only new Critical findings exit with code 2; --json gains a baseline diff
cargo run -p rb-core --bin rb scan ./demo-repo --ci --baseline .repobalance/baseline.json

# PR review: compare the target-branch baseline with the PR baseline (read-only; --json / --markdown feed CI comments)
git show main:.repobalance/baseline.json > /tmp/base-baseline.json
cargo run -p rb-core --bin rb baseline diff --base /tmp/base-baseline.json --head .repobalance/baseline.json --markdown

# Offline advisory index: auto-discovered next to the executable (vuln-index.jsonl(.gz)), or pass one explicitly
cargo run -p rb-core --bin rb scan ./demo-repo --vuln-db ./vuln-index.jsonl.gz
```

## Project Structure

```
repo-balance/
├── crates/
│   ├── rb-core/              # Checker core (zero Tauri dependency)
│   │   ├── src/
│   │   │   ├── checker/      # Checker trait + registry + slice plan + context + 6 built-in checkers
│   │   │   ├── engine/       # Scan orchestration (plan → merge → collect → check)
│   │   │   ├── git/          # Read-only git2 facade (no type leakage)
│   │   │   ├── model/        # Data models (RepoSnapshot / Finding / ScanReport)
│   │   │   ├── plugin.rs     # WASM checker-plugin sandbox (wasmi / ABI v1 / resource limits)
│   │   │   ├── rules.rs      # Custom rule model (validation + compile to linear-time regex)
│   │   │   └── bin/rb.rs     # CLI entry point
│   │   └── build.rs          # Windows advapi32 link fixup
│   └── rb-app/              # Tauri 2 desktop shell
│       ├── src/
│       │   ├── main.rs       # Tauri Builder entry
│       │   ├── commands.rs   # IPC commands (scan / history / rules / ignore rules / export)
│       │   ├── dto.rs        # camelCase DTO mirror layer
│       │   ├── error.rs      # Error mapping
│       │   └── state.rs      # Scan state management
│       ├── capabilities/     # Minimal permission set
│       ├── icons/            # App icons
│       ├── tauri.conf.json   # Tauri config (CSP / window / bundling / update endpoint & public key)
│       ├── tauri.updater.conf.json # Release-only overlay (createUpdaterArtifacts, merged in CI)
│       └── build.rs          # tauri-build
├── ui/                       # Vue 3 frontend project
│   ├── src/
│   │   ├── views/            # Views (connect / scan / report / history / batch dashboard / settings)
│   │   ├── components/       # Shared components (TopBar / RadarChart / TrendChart)
│   │   ├── stores/           # Pinia state stores
│   │   ├── ipc/              # IPC wrapper (commands + events)
│   │   ├── utils/            # Pure helpers (kept out of rendering so they are unit-testable)
│   │   ├── styles/           # Theme styles (14 CSS variables)
│   │   ├── test/             # Test environment (in-memory localStorage)
│   │   └── types/            # TS type mirrors
│   ├── package.json
│   ├── vite.config.ts
│   └── vitest.config.ts      # Vitest config (node env, store + pure helper unit tests)
├── docs/                     # Documentation (roadmap / custom rules / WASM plugins / ignore rules / CI integration / demo GIFs)
│   ├── roadmap.md            # Authoritative roadmap (current state / goals / acceptance)
│   ├── custom-rules.md       # Custom rule JSON format and behavior (Chinese)
│   ├── ignore-rules.md       # Ignore-rule syntax, built-in defaults, editor & CLI semantics
│   ├── plugins.md            # WASM checker-plugin ABI, input/output formats and resource limits (Chinese)
│   ├── distribution.md       # Release & distribution handbook (update signing / package manifests / release notes)
│   └── ci-integration.md     # CI integration guide
├── design/                   # Brand assets
│   ├── icon.svg              # App icon source
│   ├── preview.png           # 1024×1024 icon preview (usable directly as a repo avatar)
│   └── preview-64.png        # 64×64 icon
├── scripts/                  # Demo fixture / advisory index / release notes / package manifests
└── Cargo.toml                # Workspace root
```

## Security Design

- **CSP**: `default-src 'self'` (no external resource loading)
- **Minimal permissions**: `core:default` + `dialog:allow-open` + `core:event:default` + `updater:default` + `process:default` (no fs/shell)
- **Path sources**: system directory picker only — no free-text path input
- **Local writes**: besides reports the user exports explicitly, files written in the app data directory are `scan-history.json`, `plugin-preferences.json` (plugin enable/disable preferences), `vuln-index.jsonl` (user-imported advisory index) and `plugins/` (explicitly imported WASM checkers). Inside the repository being checked there are exactly two **explicit opt-in writes** — `.repobalance-ignore` when the user saves ignore rules (they must travel with the repository) and a baseline file written atomically when the CLI is explicitly passed `--save-baseline FILE` (conventionally `.repobalance/baseline.json` for Report as Code diffs; unique temp file + rename, failures leave the old file intact; the GUI never writes a baseline); the git object database and commit history are never touched
- **Offline by default**: local scanning, scoring, history, export, advisory-DB import and reading the bundled advisory baseline make no network request; the bundled advisory index is fetched only at release-pipeline build time and the app offers no online index updates; outbound traffic is limited to two user-initiated actions — remote repository checkup (HTTPS shallow clone of the URL the user entered, no credentials read or stored) and the manual update check (off by default, optional check-on-startup) — neither carries repository content or device identifiers
- **Plugin sandbox**: WASM checkers run in the wasmi interpreter with **all host imports forbidden** (no filesystem / network / environment entry points) and are bounded by fuel, memory and output limits; a plugin that fails to load blocks the scan with an explicit error instead of being skipped silently
- **Signed updates**: installers are signed with a minisign private key in the release pipeline and the public key is embedded; a missing or mismatched signature is rejected
- **Masked evidence** (built-in checkers): evidence is masked when constructed in `rb-core`; export/IPC never restores it. WASM plugin findings must mask their own evidence per [`docs/plugins.md`](docs/plugins.md) (the host does not re-mask plugin output)
- **Zero Tauri dependency in `rb-core`**: the core compiles as a standalone CLI, decoupled from any UI framework

## Built-in Checkers

| Checker | Dimension | Rules |
|---|---|---|
| `big-files` | Structure | Large files in the worktree and in history (threshold configurable, 1 MiB default) |
| `secrets` | Security | Private-key headers, AWS access keys, GitHub/GitLab tokens, `.env` assignments, high-entropy secrets (regex + Shannon entropy, with a stop-word allowlist) |
| `zombie-branches` | Branches | Merged but undeleted, inactive beyond N days (90 by default), local branches without upstream |
| `commit-habits` | History | Oversized commits (>50 files Warning / >200 Critical), low-quality message ratio, late-night commit ratio (per commit timezone) |
| `deps-health` | Dependencies | Missing / uncommitted / deleted lockfiles, multiple package managers in one ecosystem |
| `conflict-markers` | Structure | Leftover `<<<<<<<` / `=======` / `>>>>>>>` markers in the worktree and in history (three false-positive guards) |
| `custom-rules` | per rule | User-defined JSON rules (regex + path glob + severity + category); only registered when rules exist |

Dimensions with no registered checker score `None` (shown as **N/A**) instead of a fake 100, and the total score averages only the covered dimensions.

## Roadmap

> The full roadmap (current state, phase goals, acceptance criteria) lives in [`docs/roadmap.md`](docs/roadmap.md) (Chinese).
> The list below is a summary only; unimplemented features are never marked as done — documentation never runs ahead of the code.
> Capabilities shipped in past versions are archived under "Version History" below; per-change records live in [`CHANGELOG.md`](CHANGELOG.md).

### Latest version: v0.5.1 (released 2026-12-20)

> Full scope, acceptance criteria and risks live in the "v0.5.1 版本范围" section of [`docs/roadmap.md`](docs/roadmap.md) (Chinese).

**Completed and shipped in v0.5.1:**

- [x] **WASM checker plugins (sandbox ABI v1)** — third-party checkers run in a wasmi sandbox with **zero host imports** (no filesystem / network / environment access) and are bounded by 50M fuel, 64 MiB memory, 8 MiB output and 1,000 findings per call; ABI v1 exchanges JSON via `rb_alloc` / `rb_meta` / `rb_check`, and plugin findings are namespaced as `plugin.<id>.`; the CLI offers `--plugin FILE` plus `rb plugin FILE` validation, while the settings page can import / list / remove plugins (stored in the local app data directory, never written into the checked repository); see [`docs/plugins.md`](docs/plugins.md)
- [x] **Post-v0.5.0 fixes (shipped in v0.5.1)** — generation CAS for `cancel_scan`, disclosure of skipped content (`contentSkipped`), PDF radar label overflow fix, release-workflow build of three-platform CLI binaries, `shlex` parsing for `action.yml` args, and related documentation consistency fixes (details in the CHANGELOG 0.5.1 section)
- [x] **Plugin ecosystem wrap-up** — a minimal example plugin (`examples/plugins/todo-scan/`) plus `scripts/build-example-plugin.sh` build / ABI validation wired into CI regression; per-plugin enable / disable toggle in settings (preferences stored locally in `plugin-preferences.json`; disabled plugins are not loaded, not validated and do not count toward dimension coverage); ABI v1 is frozen, no ABI v2 or online plugin marketplace
- [x] **Bundled advisory DB** — the release pipeline's `vuln-index` job runs `scripts/build-vuln-index.sh` to produce a deterministic gzip index trimmed to supported ecosystems (metadata header comment; failure only warns and never blocks the release); the desktop app ships a read-only built-in baseline (settings show "Built-in baseline: version / advisories / updated" and users can still atomically override it with a newer JSONL / `.jsonl.gz`); three-platform CLI archives bundle `vuln-index.jsonl.gz`, auto-discovered next to the executable (`--vuln-db` takes precedence; missing / corrupt indexes warn and fall back to structural checks); still zero network at runtime; see [`docs/distribution.md`](docs/distribution.md)
- [x] **Report as Code baseline (MVP)** — report JSON gains `schemaVersion`; `--save-baseline FILE` explicitly writes a baseline atomically (convention `.repobalance/baseline.json`, old file preserved on failure), and `--baseline FILE` diffs by finding id into new / resolved / existing; with a baseline `--ci` / `--json` exit with code 2 only for new Critical findings, while the no-baseline behaviour is unchanged; `--json` adds a `baseline` diff object; the GitHub Action gains a `baseline` input and `new-critical-count` etc. outputs, and the PR comment groups new / resolved while keeping the stable marker in-place update, escaping and truncation rules; see [`docs/ci-integration.md`](docs/ci-integration.md)
- [x] **Report as Code PR review loop** — baselines record the `commit` / `branch` they were generated from; a read-only `rb baseline diff --base FILE --head FILE [--json|--markdown]` compares the target-branch and PR baselines by finding id into accepted / removed groups with severity counts (accepted Critical findings highlighted); the GitHub Action adds a `baseline-base` input and `baseline-changed` etc. outputs, automatically reads the target-branch baseline on PRs and adds a "baseline change" section to the comment (old CLIs or a first-time baseline only warn and skip, never affecting the scan gate); see [`docs/ci-integration.md`](docs/ci-integration.md)
- [x] **CI integration follow-ups** — `docs/ci-integration.md` adds GitLab CI templates (prebuilt CLI and source-build variants) and a pre-commit hook template (`rb ignore` + `rb scan --ci`, optionally with a baseline); cloud sharing / encrypted links, rb-core C ABI / wasm and repository benchmark scores remain explicitly out of scope

### Mid / long term (v0.5.1 → v1.0)

- [ ] **Team report collaboration follow-ups** — the in-repo baseline loop and PR review loop of Report as Code are done in v0.5.1; only optional encrypted sharing links remain for later, local-first by default
- [ ] **rb-core cross-language embedding** — expose a C ABI / wasm package so IDEs and DevOps platforms can embed the check engine
- [ ] **Repository benchmark scores** — opt-in anonymized benchmark dataset, explicitly separated from the local-first positioning

## Version History

> Full per-change records and review rounds live in [`CHANGELOG.md`](CHANGELOG.md); roadmap acceptance records live in [`docs/roadmap.md`](docs/roadmap.md).

### v0.5.1 (2026-12-20)

- **Plugin ecosystem** — WASM checker plugin sandbox (wasmi with zero host imports, ABI v1 frozen), CLI `--plugin` / `rb plugin`, and settings-page import / list / enable-disable / remove; minimal example plugin with CI build validation
- **Bundled advisory DB** — the release pipeline builds a trimmed deterministic gzip index; desktop installers ship a built-in baseline (version / advisory count / updated shown in settings) and three-platform CLI archives bundle and auto-discover it; still zero network at runtime
- **Report as Code** — report `schemaVersion`, `--save-baseline` / `--baseline`, read-only `rb baseline diff` (JSON / Markdown), PR baseline provenance fields, and Action `baseline` / `baseline-base` inputs with grouped comments
- **CI & supply chain** — GitLab CI / pre-commit templates; fixed shallow-clone false-positive oversized commits in the self check; cleared dependency advisories (`cargo deny` passes); fixed the missing Dependabot label and resolved pending dependency PRs

### v0.5.0 (2026-11-21)

- **Checkers & scoring** — all six built-in checkers live (large files / secrets / zombie branches / commit habits / dependency health / merge-conflict leftovers) with real findings in every dimension; scoring fixed so uncovered dimensions show N/A and the total averages covered dimensions only; custom-rules checker (JSON rules + GUI form + CLI `--rules`)
- **Reports & exports** — consistent JSON / Markdown / HTML / PDF exports with masked evidence; PDF typeset with typst and system CJK fonts (with per-OS install hints when missing); files not text-scanned are disclosed in the report page and all exports
- **History & trends** — scan history persisted to `scan-history.json` (legacy localStorage migrated automatically), JSON import / export backup, two-scan diff, and health trend chart (N/A dimensions break the line)
- **Batch & remote** — multi-repository batch checkup with comparison dashboard; remote repository checkup by shallow-cloning a URL (HTTPS works out of the box)
- **Dependencies & ignore rules** — offline OSV advisory matching (8 manifest/lockfile kinds, cross-ecosystem versions), settings-page advisory DB management; ignore-rules editor (dry run / lint / atomic save) and CLI `rb ignore`
- **Desktop experience** — dedicated settings page, in-app updates (minisign verification, offline by default), zh/en UI, large-repo history scope throttle, scan scale estimate
- **CI & engineering** — official GitHub Action (prebuilt CLI local scan + in-place PR comment), packaging manifests and release-notes automation, one-shot version bump script, frontend Vitest suite, quality gates and supply-chain audit

### v0.1.0 (2026-10-06)

First usable release: Tauri 2 + Vue 3 desktop shell, checker framework contract, large-files checker, scan progress and cancellation, JSON / Markdown / HTML export, localStorage scan history and diff, ignore rules, light / dark themes and zh/en UI, CLI `rb scan`, and initial CI / cross-platform packaging pipelines.

## Contributing

Issues and PRs are welcome. The full workflow, code discipline and the three-step recipe for adding a checker are in [`CONTRIBUTING_EN.md`](CONTRIBUTING_EN.md) ([简体中文](CONTRIBUTING.md)).

- Before filing anything, check [`SUPPORT.md`](SUPPORT.md) (Chinese — unsigned builds, false positives, how the score is computed)
- Bugs and feature requests: use the [issue templates](.github/ISSUE_TEMPLATE)
- Pull requests: check off the validation list in the [PR template](.github/PULL_REQUEST_TEMPLATE.md)
- Community standards: [`CODE_OF_CONDUCT_EN.md`](CODE_OF_CONDUCT_EN.md) ([简体中文](CODE_OF_CONDUCT.md))
- Security issues: **do not** open a public issue — use the private channels in [`SECURITY_EN.md`](SECURITY_EN.md) ([简体中文](SECURITY.md))
- Governance and roles: [`GOVERNANCE.md`](GOVERNANCE.md) (Chinese) | Contributors: [`AUTHORS.md`](AUTHORS.md) (Chinese)
- Release notes: [`CHANGELOG.md`](CHANGELOG.md) (Chinese)

## License

Released under the [Apache License 2.0](LICENSE).
