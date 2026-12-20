# Security Policy

[简体中文](SECURITY.md) | English

RepoBalance is a **local-first** desktop tool: scanning and reporting never touch the network, never upload data, and never execute code from the repositories it scans (it only reads Git objects and worktree files; WASM checkers explicitly imported by the user run in a zero-host-import sandbox, see the security boundaries below). The only outbound behaviour is the update check the user triggers explicitly from the settings page (off by default); see [Network behaviour](#network-behaviour). Security issues therefore fall into two very different categories:

| Category | Examples | Use this process? |
|---|---|---|
| **A. Defects in the program itself** | crash / out-of-bounds / command injection triggered by a crafted repository; over-broad permissions; CSP bypass | ✅ report privately, see below |
| **B. Missed or false findings** | a secret type we do not detect; a sample value flagged as a real secret; an off-by-one in a threshold | ❌ a normal issue is fine (still welcome) |

## Supported versions

| Version | Accepts security fixes |
|---|---|
| Latest release (whatever `master` points at) | ✅ |
| Anything older | ❌ please upgrade first, then report |

## How to report (please do not file publicly)

For category A, do **not** use public issues, discussions or PRs. Use one of these private channels:

1. **Preferred**: GitHub private vulnerability reporting — repository `Security` tab → `Report a vulnerability`
   (https://github.com/dickeryang/repo-balance/security/advisories/new — supports private collaboration and CVE requests)
2. **Alternative**: email `dickeryang@foxmail.com` with a subject starting with `[SECURITY]`

## What to include

- affected version and OS (including CPU architecture)
- the kind of issue and its impact (crash / data exposure / privilege escalation / DoS …)
- **how to construct a minimal reproducing repository** (describe it in a script; do not attach real confidential data)
- reproduction steps and expected vs. actual behaviour
- a suggested fix if you have one

## Our commitments

| Stage | Target |
|---|---|
| Acknowledge receipt | within 72 hours |
| Initial assessment (accepted? severity?) | within 7 days |
| Fix and patch release | negotiated by severity; Critical first |
| Public credit | after the fix ships (if you want to be named) |

## Deliberate security boundaries

These constraints are intentional and are not vulnerabilities in themselves. If you can bypass any of them, report it as category A:

- **CSP is `default-src 'self'`**: no external resource may be loaded (fonts, images, CDNs included)
- **Minimal permissions**: `core:default` + `dialog:allow-open` + `core:event:default` + `updater:default` + `process:default` — **no** `fs` / `shell`
- **Single source of paths**: only the system directory picker; no free-text path input
- **Masked evidence** (built-in checkers): secret values are masked while the evidence is built inside `rb-core`; neither IPC nor exports restore them. WASM plugin findings must mask their own evidence per [`docs/plugins.md`](docs/plugins.md) (the host does not re-mask plugin output)
- **Read-only scanning with two optional writes**: repository scripts are never executed, scanned repositories are never modified, and the git object database and commit history are never touched. Inside a scanned repository there are exactly two **explicit opt-in writes**:
  1. `.repobalance-ignore`, saved from the settings page (ignore rules must travel with the repository);
  2. a baseline file written atomically when the CLI is explicitly passed `--save-baseline FILE` (conventionally `.repobalance/baseline.json`, used for Report as Code baseline diffs; unique temp file in the same directory + rename, a failure leaves the old file intact). Baseline writes are triggered **only** by that explicit flag — the desktop GUI never writes a baseline.
- **WASM plugin sandbox**: checkers explicitly imported by the user run in the wasmi interpreter with **all host imports forbidden** (no filesystem / network / environment entry points) and are bounded by fuel, memory, output and finding-count limits; a load failure blocks the scan with an explicit error, while a runtime failure only yields an Info finding for that plugin and never aborts the scan
- **Bounded offline-index decoding**: bundled or user-imported advisory indexes (JSONL / gzip) are capped at 512 MiB after decompression; oversized / invalid UTF-8 / corrupt streams are rejected, preventing decompression bombs from exhausting memory. Imports are validated before writing and atomically written to the app data directory

## Network behaviour

RepoBalance has exactly two network paths, both explicitly initiated by the user:

- **Local scanning is fully offline**: local scanning, scoring, history, export,
  advisory-index import and reading the bundled advisory baseline never create an HTTP
  client and never open an outbound connection. The advisory index is fetched only at
  release-pipeline build time (`scripts/build-vuln-index.sh`); the app offers no online
  index updates.
- **Remote repository checkup** (optional, user-supplied URL): only when a remote URL is
  entered, `git2` (with https enabled) performs a shallow clone of that URL; no credentials
  are read or stored and the credentials callback explicitly rejects interactive prompts;
  no local repository content is sent anywhere.
- **In-app update check** (desktop, off by default, `tauri-plugin-updater`): occurs only
  when the user clicks "Check for updates" or explicitly enables "Check for updates on
  startup" (stored on this machine, off by default). It fetches version metadata
  (`latest.json`) and the installer only — **no** repository content, paths, scan results or
  device identifiers are sent, there is no background polling and no telemetry.
- **Update packages must be signed**: installers are signed with a minisign private key in the
  release pipeline, and the public key is embedded in `tauri.conf.json`. A missing or
  mismatched signature is rejected, so arbitrary downloaded binaries are never executed.
- **With updates disabled and no remote checkup, no traffic occurs**: verifiable with a
  firewall, `nettop` or a packet capture.
