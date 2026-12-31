# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.5.3] - 2026-12-31

### Added

- **Official direct (vendor subscription) full workflow.**
  - Live subscription login status detection (`official_auth_status`) for Codex (`.codex/auth.json`) and Claude (`.claude/.credentials.json` & `.claude.json`), displayed on both Provider cards and the Provider Editor (with automatic refresh on focus).
  - Pre-save official draft login (`login_draft`): sign in to a brand-new official provider before clicking Save while preserving the same isolated runtime home and credentials.
  - Headless background OAuth login (`run_background_login`) using `codex login` / `claude auth login` with `CREATE_NO_WINDOW` on Windows — opens the browser directly with no black console window, reports the final login result in the GUI, and automatically fetches the official model list in the Editor once sign-in completes.
  - Keyless official model fetching (`fetch_official_models`): queries Codex's live official account / CLI catalog in a clean, catalog-free temp home via the configured proxy (bypassing the profile's own `model-catalog.json` override) and supports official Claude models.

### Fixed

- **End-to-end provider & session proxy coverage.**
  - Enforced the global Settings proxy for all `official` direct providers across login, model fetch, connection test, save, launch, and session resume (with one-click Settings shortcut when unset).
  - Fixed Windows Terminal (`wt.exe`) single-instance proxy env dropping by writing full proxy env vars (`HTTP_PROXY`, `HTTPS_PROXY`, `ALL_PROXY`, lowercase variants, `NO_PROXY`, `NODE_USE_ENV_PROXY=1`, `GLOBAL_AGENT_*`, `npm_config_*`) directly into generated start/resume/login scripts (and explicitly clearing them in Direct mode), ensuring every child subprocess (CLI, Codex daemon, MCP servers, shell tools) strictly obeys the active proxy mode.
  - Applied `ProxyPolicy::RequireSettings` to provider-level HTTP probes (`test_connection`, `fetch_models`, `detect_capabilities`, `sync_profile_models`, `get_server_cache`) whenever a provider enables proxy mode, and synced the Codex daemon proxy during official login.
- **Custom terminal path resolution.**
  - Added recipe matching for `pwsh.exe`, `WindowsTerminal.exe`, `wezterm-gui.exe`, `ConEmu64.exe`, `git-bash.exe`, `mintty.exe`, `tabby.exe`, `ghostty`, and macOS `.app` bundles; stripped surrounding quotes from pasted Windows paths; switched WezTerm to `wezterm start`; added `CREATE_NEW_CONSOLE` for direct Windows PowerShell/cmd launches; and surfaced fallback warnings whenever a configured custom path cannot be used instead of silently ignoring it.

## [0.5.2] - 2026-12-31

### Added

- **Per-provider "Use configured proxy by default" setting (`provider.use_proxy`).**
  - Added a quick toggle switch directly on every Provider card (and in the Provider Editor under Connection) to pin a provider to the global proxy configured in Settings.
  - When enabled on a provider, launches and session resumes automatically use the configured global proxy and lock the per-launch / per-session Direct–Proxy toggle until the provider's switch is turned off (enforced across Core, CLI, and GUI).

### Fixed

- **Codex managed daemon proxy sync.** Restart a Codex profile's background `app-server` daemon automatically when a launch or resume switches between direct and proxy modes (or changes the proxy URL), preventing new sessions from inheriting a stale proxy route from an earlier daemon.

## [0.5.1] - 2026-12-21

### Fixed

- **Rate-limit-proof update checks behind shared proxy IPs.** When
  `api.github.com` rejects unauthenticated update checks (e.g. HTTP 403 rate
  limit exceeded on shared proxy/NAT exit IPs), the updater now automatically
  falls back to GitHub's web redirect (`releases/latest` →
  `releases/tag/<tag>`) and the release's `SHA256SUMS.txt` manifest, neither
  of which counts against the GitHub REST API quota. Also forwards
  `GITHUB_TOKEN` / `GH_TOKEN` when present and strips optional `*` prefixes in
  `SHA256SUMS.txt` entries.

## [0.5.0] - 2026-12-20

### Added

- **Redesigned Desktop UI (Sidebar Shell, Light/Dark Themes & Native Editor).**
  - Replaced the old topbar layout with a unified left-sidebar shell (responsive compact mode on narrow windows), Lucide icons, Light / Dark / System theme switcher, stacked Toast notifications, and custom non-blocking confirmation dialogs.
  - Rebuilt the Provider Editor into a flat, hairline-divided native desktop settings sheet with overflow-proof capability inputs, embedded token suffixes, inline key visibility toggle, and keyboard shortcuts (`Cmd/Ctrl+S` to save, `Esc` to go back).
  - Added engine filter pills and instant search on Providers and Sessions, Recent Workspaces chips in the Launch modal, optimistic pin/rename/delete in Sessions, and dark-mode-ready interactive charts, tooltips, sortable columns, and a viewport-portaled session drawer in Usage.
- **Settings & CLI improvements.**
  - Added searchable live log viewer with one-click copy in Settings, and surfaced `pool_dir` in `ags settings`.

### Fixed

- **Security & updater hardening.**
  - Added `ProfileStore::validate_id` path-traversal protection and atomic `0o600` profile writes on Unix.
  - Enforced fail-closed SHA-256 verification (`verify_against_sums_strict`) in the updater and added SHA-256 verification to `scripts/install.sh` and `scripts/install.ps1`.
  - Hardened macOS update scripts (safe quoting, temp cleanup, atomic swap with rollback) and Windows update helper (`CREATE_NO_WINDOW`, filename validation).
  - Protected Unix `kill` against `pid <= 1` and PID reuse via process-identity checks, and fixed Windows `ERROR_ACCESS_DENIED` handling so elevated unrelated `node.exe` processes no longer lock sessions as `Unknown`.
  - Isolated API keys on non-AppleScript Unix terminals via the Unix socket env bridge when `nc` is available.
- **Core, CLI & desktop bug fixes.**
  - Deduplicated resumed Codex rollout copies in both `list_usage` and `export_csv`.
  - Fixed Windows PowerShell duplicate argument passing and Alacritty terminal launch flags.
  - Prevented background model-list sync from clobbering concurrent profile edits; routed vLLM `/metrics` through `http::client_for_ca` with proxy/private-CA support and fixed Windows semicolon `ProxyServer` parsing; forwarded proxy env vars during official login.
  - Guarded pool migration against nested parent/child targets and symlink/junction traversal; unified runtime log rotation (`.old.log`, daily & 5 MB rollover); made session metadata writes atomic and cleaned Codex titles when clearing unpinned sessions.
  - Portaled all desktop modals and the Usage session drawer to `document.body` so WebKit stacking/transform contexts never clip overlays.

### Changed

- **Performance & polling optimizations.**
  - Added `(path, mtime, size)` process-level metadata caching in session scanning and parallelized uncached transcript parsing with `std::thread::scope`, plus streaming `BufWriter` CSV export.
  - Paused desktop background polling automatically when the window is hidden (`visibilitychange`) and parallelized capability probing.

## [0.4.28] - 2026-12-15

### Fixed

- **CLI/GUI launches use catalog limits when a profile's capability fields
  are empty.** The editor intentionally leaves those fields blank until the
  user runs **Detect & recommend**, but the launcher previously injected
  nothing in the meantime, so Claude Code fell back to its 64000-token output
  ceiling (and the old default context). A launch now resolves missing
  context, output and auto-compact values from the same model catalog used
  by the detect action: `deepseek-flash[1m]` gets 1M context, 128K output and
  an 840K compact point; known Claude families get their published limits;
  explicit profile values still win. This applies to both the GUI and the
  CLI because it lives in the shared launcher core.

## [0.4.27] - 2026-12-14

### Added

- **Versioned CLI snapshots (Windows; no more update gaps).** The first launch of
  each installed CLI version is hard-linked into
  `<config-root>/clis/<engine>/<version>/` and every profile launches that
  immutable copy. A CLI self-update now produces a second snapshot: new
  sessions start on the new version, while a resumed session runs the
  version recorded in its transcript (`version` / `cli_version`). A broken
  or half-finished live install falls back to the last good snapshot
  instead of stranding every profile. Claude launches also carry
  `DISABLE_AUTOUPDATER=1`, so Agent Switch decides when a new version is
  adopted (on the next launch, after the live CLI passes a health check).
- **Codex capability detection now reads the CLI's own catalog.**
  `codex debug models` is the source of truth for the per-model reasoning
  ladder, context window and default: `gpt-6.1-sol` is 500K context and
  `gpt-6.3-astra` exposes `persistent`, while a small model may have no
  `ultra` at all. The editor's effort field is a picker fed by that exact
  ladder (labels: Low / Medium / High / Extra high / Persistent / Max /
  Ultra) with the CLI's description for the selected level. `max` is the
  recommended default; `ultra` and `persistent` stay selectable. The
  generated Codex model catalog copies the same per-model metadata and
  `max_context_window` (872K) instead of flattening every model to 272K.
- **Session pool collapses Codex resume snapshots.** Codex writes a new
  rollout file on every resume while keeping the same `session_meta.id` and
  copying the full history. The pool previously listed every file, so one
  conversation appeared several times and rename/delete targeted a stale
  snapshot. `list_sessions` now keeps only the newest snapshot per
  `(profile, engine, session id)`, `find_session` returns that newest
  snapshot, and delete removes the whole lineage. Renaming stays a
  `sessions-meta.json` display-only operation (the transcript is never
  rewritten); it updates the row immediately and shows an explicit hint
  when the session is still open.
- **Usage page rebuilt as a dashboard.** Four KPI cards (prompt, client
  hit rate with a meter, output, sessions/turns) replace the two oversized
  cards; the trend card now carries daily-average/peak facts; the former
  tall server card becomes a compact **Cache health** panel with a client
  hit ring, token-composition strip, local-vLLM stats and a collapsible
  methodology note. The session table has a count badge, consolidated
  filters, a clear-filters action and a labelled input/cache/output trio;
  the whole page has staggered entrance animations and responsive
  breakpoints (4→2→1 KPI columns, single-column chart/cache stack).
- **Capability fields are empty by default; one explicit action fills them.**
  Opening a profile or changing the model no longer auto-fetches `/v1/models`
  or silently applies catalog defaults. An empty-state callout explains that
  the fields stay empty until the user clicks the single **Detect &
  recommend** button, which probes the provider (or reads the Codex CLI
  catalog) and fills reasoning level, context, output and auto-compact in
  one go. A field the probe cannot determine is left untouched, so a
  manually typed custom effort survives when no ladder is detected.
- **The effort probe now tests every level instead of assuming.** A vLLM
  can accept `low/high/xhigh` while rejecting `medium` and `max`; the old
  probe found one accepted level and offered the whole ladder, so Medium
  failed after selection. The probe now records exactly the values the
  provider accepted (e.g. `["low","high","xhigh"]`) and builds the picker
  from that list. A relay that ignores unknown values still gets no
  invented ladder.
- **Self-hosted/vLLM models are no longer given a fake effort ladder.**
  An unknown model declares no reasoning levels: the editor falls back to a
  free-text effort field instead of offering Claude/Codex levels that the
  server never advertised. A probe only fills the ladder when the provider
  strictly validates effort values. The single **Detect & recommend** action
  asks `/v1/models` for `max_model_len`, so a vLLM deployment's 1M window
  drives both the context field and auto-compact instead of staying blank.
- **Auto-compact now keeps up to 90% of the window.** The old 75% cap made
  a 1M model compact at 750K (and a 272K Codex default at 204K). The rule
  is now `min(90% of context, context - output reserve - 32K)`: 1M with a
  128K output ceiling compacts at 840K, an 872K Codex window at 785K, and
  a vLLM 1M window with a 32K output at 944K.
- **Model capability detection + recommended config.** The provider editor
  can probe a model's real effort ladder (one 16-token request per
  candidate, with a sentinel that detects relays which ignore unknown
  effort values) and shows the context window, output ceiling and a safe
  auto-compact point. "Use recommended config" fills all four fields from
  the local model catalog plus the server's `max_model_len`; the same
  recommendation auto-fills empty fields when a model is typed or fetched.
- **`auto_compact_window` profile field.** Written as
  `CLAUDE_CODE_AUTO_COMPACT_WINDOW` for Claude and
  `auto_compact_token_limit` in the Codex model catalog. Combined with the
  new full `context_window` support for Claude
  (`CLAUDE_CODE_MAX_CONTEXT_TOKENS`), the highest-effort/longest-context
  setup no longer trips the provider's context limit.

### Changed

- The editor's parameter area is engine-aware and shared: effort is now a
  datalist fed by detection (Claude *and* Codex), context/auto-compact are
  visible for both engines, and the hints describe what is actually
  injected.
- **The provider editor is now a sectioned, animated layout.** Basics,
  connection, model and capabilities are four numbered cards; optional CA
  and model-list fields fold behind animated disclosures; capability
  values are four metric cards (effort / context / max output /
  auto-compact) with detect and "use recommended config" actions; a sticky
  footer keeps test status and Save visible. It collapses to one column
  under 900 px and to stacked metric cards under 560 px.
- **Every page follows the window width.** The topbar navigation wraps and
  scrolls horizontally on narrow windows, provider cards reflow, session
  rows stack their action column, and the About/Settings grids collapse to
  one column. Reduced-motion users get the same layout without animation.

## [0.4.26] - 2026-12-11

### Fixed

- **The update output no longer names one file twice.** Updating through
  the alias printed "Updated …\ags.exe" and "Alias updated …\ags.exe" —
  the long-named binary refreshed next to it went unmentioned. The first
  line now names the main slot explicitly.

## [0.4.25] - 2026-12-11

### Fixed

- **The CLI hid a session's name behind its UUID.** The `sessions` table
  and the interactive resume picker showed only the raw session id (and
  the transcript preview), even for sessions the user had named in the
  GUI. Both now lead with the session's custom title; a titled row keeps
  its 8-char short id in dim so the resume handle stays reachable, and
  untitled sessions render exactly as before.

### Added

- **`ags title <SESSION> [NAME]`** — show (no NAME) or set a session's
  display name from the CLI; the GUI's Sessions page sets the same titles
  (one shared `sessions-meta.json`). Accepts a unique id prefix, since the
  listings show short ids; an empty NAME or `--clear` removes the title.

## [0.4.24] - 2026-12-11

### Fixed

- **`ags update` no longer leaves the long name one version behind.**
  The update installed the package's main binary into whichever slot the
  running binary occupied — updating through the alias aimed BOTH entries
  at ags.exe, collided on the ".old" rename ("access denied" on Windows)
  and left agent-switch.exe on the previous version. Each entry now goes
  to its own slot (`update::install_pair`), with a regression test for
  both invocation paths and for pre-alias packages.

## [0.4.23] - 2026-12-11

### Fixed

- **An update no longer dies on a checksum mismatch it can recover
  from.** When a release's assets get replaced (a re-run re-uploads
  them) between the version check and the download, the package no
  longer matches the release's SHA256SUMS.txt and the update used to
  fail outright. The GUI update and the CLI `update` now re-check the
  release once and retry the download — landing on the newer package
  when the release moved on in the meantime.
- **The release pipeline can no longer leave stale checksums behind.**
  The checksums job now runs even when a platform builder failed, so
  SHA256SUMS.txt always describes the assets the release actually holds.
  v0.4.21 shipped a sums file from an earlier build — its later tag
  pushes replaced the binaries without re-merging the sums, and the
  GUI updater failed with "checksum mismatch" until the file was
  recomputed by hand.

## [0.4.22] - 2026-12-11

### Added

- **`model.max_output_tokens` — per-profile output cap.** A relay whose
  response ceiling sits below what Claude Code requests ends the reply at
  its ceiling and Claude Code errors with "response exceeded the N output
  token maximum". The new optional profile field (GUI: *Max output tokens*
  / 输出上限 on claude profiles) is injected as
  `CLAUDE_CODE_MAX_OUTPUT_TOKENS` on every launch path, so the CLI asks
  for exactly what the relay allows.

## [0.4.21] - 2026-12-10

### Added

- **An interactive picker: `ags` with no arguments.** In a terminal with at
  least one profile, the no-subcommand run opens a numbered menu instead of
  the guide — pick a profile by number or by NAME (the auto-generated UUID
  ids never have to be typed), then run a new session, resume one, test,
  edit, show, remove — or log in, for official profiles. The resume picker
  lists the profile's sessions (state, age, preview) and a session whose
  window died is taken over on the spot (0.4.21's takeover, from the menu).
  Internal commands work at the prompt: `list`, `sessions`, `update`,
  `help`, `n` (new profile), `q` (quit). Pipes, scripts and the first run
  keep the quick-start guide; every subcommand stays available unchanged.
- **The interactive menu speaks your language.** Labels, prompts and the
  add/remove wizards render in Chinese on a zh locale (the Windows user
  locale, or `LANG` / `LC_ALL` on Unix) and English otherwise;
  `AGENT_SWITCH_LANG=zh|en` overrides the machine. Every screen but the
  profile list carries an explicit back option (0 / b / back / 退), the
  back words are bilingual, and the add wizard gained a back escape (b at
  the name prompt cancels without saving).
- **Colour where the states differ.** A minimal ANSI palette, gated on a
  real terminal (`NO_COLOR`, `TERM=dumb` and pipes stay plain): the session
  state is the colour carrier — green 运行中, dim 已关闭, yellow 启动中 /
  未知, cyan 后台 — plus green ✓ verdicts, red ✗ failures, the yellow
  update notice, dim hints/previews and a green download bar. Windows
  consoles get VT processing enabled first, so conhost / PowerShell 5.1
  render the sequences instead of printing `←[32m`. Tables and menu columns
  now size on DISPLAY width, so Chinese names and previews no longer slide
  the columns out of alignment.
- **`ags` — a short alias for the CLI.** Every `agent-switch` command can
  now be typed `ags`: the CLI package ships a second binary built from the
  same source, and help / `--version` / the quick-start guide / every hint
  message print the name you actually invoked (`ags update`, not
  `agent-switch update`). The installers put both on PATH, the release ZIPs
  carry both, and the self-update replaces both.
- **The update notice names your command and never stalls a launch.** It is
  served from the local check cache (refreshed by a background thread for
  the NEXT launch — only the very first launch, with no cache at all, pays
  the synchronous check) and ends with the update command in the invoked
  name — `ags update` when you are on the alias.
- **The update download shows a progress bar.** A TTY-gated, 150 ms
  throttled bar (`[########----------]  50%  2.1 / 4.2 MiB`) replaces the
  raw byte counter; piped output keeps one plain line per 10%, and a failed
  download no longer glues its error onto the half-drawn progress line.

### Changed

- **Reopening a session takes it over instead of dead-looping.** A VS Code
  window closed mid-session used to leave its CLI running: the session
  stayed "open" forever and every resume failed with `session already
  open`. The resume path now stops the recorded owner unconditionally —
  the owner's whole process tree (npm shim → native CLI → daemon, so no
  layer keeps writing behind the takeover) plus the agent-switch launcher
  in its ancestry — prunes a launch lock whose launcher died, and reopens
  the conversation, with a one-line note when something had to be stopped.
  The old "orphaned vs hosted" ancestry check is gone from the decision:
  a VS Code window that closed leaves the CLI alive under a *persistent
  server pty* whose chain reaches systemd with every process alive, and
  that tree now goes down with the reopen. `session already open` only
  survives for a session still starting; the same takeover applies to
  deleting a session.
- **`test` leads with the context.** Profile / endpoint / model print
  before the verdict, and the verdict line carries the check's detail (the
  connected URL, or "nothing to test" for a keyless official login) instead
  of a bare "✓ Success".
- **The `run` banner prints before the slow phase.** Profile / CLI / base
  URL / model no longer wait behind the model sync and the CLI health
  probe, and the health probe is memoized per engine — `run` no longer
  spawns `--version` twice per launch.
- **Prompts and tables speak the user's language.** `remove` confirms with
  the profile name (`Delete "GPT Relay" (5c6479a1…)? [y/N]`), `sessions`
  gained a NAME column (the PROFILE column keeps the resume-handle id),
  long cells are capped, `show` hides `codex.provider_name` for claude
  profiles, and `add` re-asks after an invalid answer instead of discarding
  the whole run.
- **Errors print the full anyhow chain** (`error: outer: cause`) — the
  terminal and the log file agree on what failed.
- **`sessions` ages past ~60 days switch to a date** instead of an
  ever-growing `200 d ago`.

### Fixed

- The no-argument guide claimed the workspace goes after `--`; it is a
  positional argument (`run <profile> [workspace] [-- <extra CLI args>]`),
  and the guide now says so.

## [0.4.20] - 2026-12-02

### Added

- **`provider.ca_cert`** - a profile can point at a PEM bundle so the
  launched CLI trusts a private CA (self-hosted HTTPS endpoints behind an
  internal CA). The launcher injects `NODE_EXTRA_CA_CERTS` and
  `SSL_CERT_FILE`; the isolated launch environment (`env_clear`) would
  otherwise drop an ambient value. The path is also written into the
  generated terminal start scripts.
- The app-side probes (`test`, `models`) now build a rustls client that
  trusts that bundle, so `agent-switch test` no longer reports a
  certificate failure for an endpoint the real session can reach.
- `agent-switch show` prints `provider.ca_cert`.
## [0.4.19] - 2026-11-20

### Fixed

- **The macOS built-in update always failed with "running outside a
  packaged .app (dev build)"**: the bundle detection walked up only two
  path levels from the running binary (`<bundle>/Contents/MacOS/<bin>` →
  `Contents`) instead of three (→ `<bundle>.app`), so the `.app`
  extension check failed for every installed build and the updater never
  started. The walk-up now reaches the bundle, and the logic lives in a
  pure helper with a unit test covering installed, DMG-mounted and dev
  build paths.

## [0.4.18] - 2026-11-20

### Fixed

- **The About page's "check for updates" could present a cached version
  as a fresh result**: when a forced check failed to reach the API it
  silently fell back to the last successful check — potentially days old
  — and the UI toasted "you are on the latest version (vX)" as if it had
  just verified it. Check results now carry a `cached` flag, and a
  forced check served from the cache says so explicitly (with the
  cached version) instead of claiming the app is up to date.

## [0.4.17] - 2026-11-20

### Added

- **Per-launch connection mode (direct vs proxy)** — previously the proxy
  from Settings applied to every GUI launch and every pool resume, with no
  way to run one session direct. The launch dialog now carries a
  "Connection" switch (Direct / Proxy): Direct is the default and forces
  all traffic out with no proxy environment; Proxy requires the proxy
  configured in Settings — while none is configured the launch button is
  held and an amber hint links straight to the Settings page. The session
  pool got the same switch on every row (default Direct), and a row's
  choice only affects the next resume of that session — it never changes
  the global proxy setting. On the backend, `launch_profile` and
  `resume_session` accept an optional `use_proxy`: absent keeps the old
  follow-the-global-setting behaviour, `true` requires a configured proxy,
  and `false` forces this run direct.

## [0.4.16] - 2026-11-18

### Fixed

- **A fresh Codex profile sent `reasoning.effort: "none"` and the relay
  rejected it**: the generated model catalog advertises `none` as the
  default level, but relays that only accept `low..max` (GPT-6.2 among
  them) answer the first message with `unsupported_value`
  (`reasoning.effort`), so a newly created profile could not run at all
  until the user manually picked a strength in the TUI. A profile's
  `[model] effort` now seeds `model_reasoning_effort` in the generated
  `config.toml` (values outside the catalog ladder are dropped), so the
  launch sends a level the server accepts and Codex's `/model` picker
  starts on that strength.
- **A pinned effort could have made Codex reject the whole config**:
  carrying the TUI's picker choice over the every-launch rewrite always
  inserted its own `model_reasoning_effort` line, so once a profile pins
  an effort the file would have carried the key twice — a duplicate TOML
  key, which makes Codex fail to load `config.toml`. The picker value now
  replaces the profile default in place, and the file keeps exactly one
  copy of the key.

## [0.4.15] - 2026-11-11

### Fixed

- **Codex TUI could not pick a model reasoning effort**: the generated
  model catalog only exposed the profile's default effort level, so the
  Codex TUI's model picker had no strength options to show. Catalog
  entries now carry the full reasoning ladder (none → low → medium →
  high → xhigh → max → ultra), and the effort the user picks is carried
  over when the home's `config.toml` is rewritten on the next launch, so
  the choice persists.
- **Codex strength picker still stale after a catalog fix**: the
  per-home Codex app-server daemon caches `config.toml` and
  `model-catalog.json` in memory for its whole lifetime and serves that
  cached state to every TUI that connects, so a TUI restart alone kept
  showing the old (single-strength) catalog. Launch now stops a daemon
  whose state is older than the rewritten files (Windows verifies the
  process image before terminating, Unix falls back to a plain signal),
  and the next TUI start auto-launches a fresh daemon that reads the
  new catalog.
- **Pool migration left the home split and history looking wrong**: the
  automatic 0.4.9→0.4.10 home move only renamed an entry to the *same*
  name, and the as-is→compact move ran only at that profile's next
  launch. A home a running session kept locked therefore sat in
  `runtime/` with its full-id name forever, and a session listed from a
  leftover home resumed in the profile's (empty) current home, so the
  conversation appeared to vanish. Homes are now migrated
  profile-aware in one pass — a legacy/as-is entry lands directly in the
  profile's compact home, merging with what is already there (transcripts
  are never clobbered), and the as-is→compact move no longer waits for a
  launch. Every session also records the pool dir that actually holds
  its transcript, and resume/attach now launch the CLI inside THAT dir,
  so history from a leftover home is found and carried on.

## [0.4.14] - 2026-11-11

### Added

- **Session pool migration** — the Settings page now shows where the
  session pool lives (default location, entry/session counts, leftover
  0.4.9 `runtime/` entries, open sessions) and lets you change the pool
  path. Saving a new path stops every session launched by agent-switch
  (the CLIs, the terminals hosting them and the daemons holding the
  homes), then moves every profile home to the new folder — homes are
  moved or merged, never copied-over, and Codex daemon junctions are
  repaired in every moved home. The old `runtime/` leftovers and a
  previous custom pool path are folded in too, so the pool is whole
  afterwards.
- **Settings redesign** — every user-modifiable item (dangerous mode,
  proxy host/port, terminal, pool path) has its own 保存修改 button and a
  status chip that states at a glance whether it is on/off, enabled and
  where, or missing. Text fields have a clearly distinct non-edit state
  (flat, dashed, muted — click to edit) and an edit state (accent border
  and glow, Enter saves, Esc cancels) instead of always-editable inputs.

### Fixed

- **Sessions from the 0.4.9 `runtime/` directory were missing from the
  pool**: the pool only enumerated the active `rt/` root, while a home a
  still-running session held could not be renamed out of `runtime/` (see
  0.4.12) and simply stayed there. Every pool read — the session list,
  usage/export, delete/clear, and the session-ownership scan — now
  enumerates all pool roots (active + legacy `runtime/`) and de-duplicates,
  so sessions in a leftover root are visible, resumable and cleanable
  again. The session-ownership scan covers the leftover roots too, so an
  open session in a legacy home is still reported as open (and not
  double-resumed).

## [0.4.13] - 2026-11-11

### Fixed

- **Codex profiles failed to launch with "daemon executable not found at
  …\packages\app-server-daemon\current\bin\codex.exe"** after a home
  migration: Codex (≥ v0.166) points its app-server daemon's `current`
  directory junction at the installed release with an ABSOLUTE path, so
  every home move (0.4.9 `runtime/` → `rt/`, full-id → compact name)
  left the junction dangling and the daemon could not start. The app now
  re-creates that junction (as an absolute junction, the same layout
  Codex and `mklink /J` write) pointing at the release the home actually
  holds — the version recorded in `auto-update-version` when present,
  else the newest `releases/` entry — after every home migration and on
  every Codex launch. The repair is best effort: nothing blocks launch.

## [0.4.12] - 2026-11-11

### Fixed

- **Launch aborted with "IO error: 拒绝访问。 (os error 5)"** when a
  still-running session held a 0.4.9 `runtime/<id>` directory: the
  0.4.10→0.4.11 migration moved every legacy entry into `rt/` on each
  launch, and Windows refuses to rename a directory whose files are still
  open (a terminal left open in it, a background session, a file being
  written) — so every subsequent launch re-ran the migration and failed
  the same way. The per-entry moves are now best effort: an in-use entry
  is skipped with a warning and migrates automatically on a later start
  once the handle is gone; the current launch proceeds. No session data
  is ever deleted — entries are moved, and the legacy `runtime/` root
  stays until every entry has moved.

## [0.4.11] - 2026-11-11

### Fixed

- **Model list fetch and connection test ignored the Settings proxy** (e.g.
  `unreachable … (os error 10060)` for a relay behind Cloudflare while the
  launched CLI reached the very same relay fine through the proxy): the app's
  own HTTP requests — the model-list fetch, the connection test and the
  release check/download — now resolve a proxy the same way the launched CLIs
  get one: the Settings proxy first (the value injected into every launched
  CLI), then `HTTPS_PROXY`/`ALL_PROXY`/`HTTP_PROXY`, then the Windows
  "System Proxy" (Clash & co). Loopback hosts (`localhost`, `127.x`, `::1`)
  and `NO_PROXY` entries always stay direct, so self-hosted vLLM/SGLang
  profiles are never tunneled through the proxy.
- Probes now retry once (after a short pause) on a transport-level failure
  and use a 20 s timeout (was 5 s for the model list, 10 s for the
  connection test), so a flaky-but-reachable relay is no longer reported as
  unreachable.
- Probe error messages now say which route was attempted ("via proxy
  http://…" vs "direct connection, no proxy") instead of the bare error.

### Changed

- The Settings proxy hint now notes that the connection test, the model-list
  fetch and the update download route through the proxy too.

## [0.4.10] - 2026-11-10

### Fixed

- **Codex profiles fail to launch on Windows** ("Error: app server did not
  become ready … path must be shorter than SUN_LEN"): Codex v0.166.0's new
  background app-server daemon binds an AF_UNIX socket inside `CODEX_HOME`,
  and the previous home layout (`runtime/<36-char-profile-uuid>/.codex/...`)
  pushed that socket path to 133+bytes — over Windows' 108-byte `SUN_LEN`
  limit for every username, so the daemon never started and the TUI exited
  with the error.

### Changed

- Per-profile homes moved to a shorter layout so the socket path fits
  (100+bytes; fits usernames up to 7 chars on Windows, unaffected on
  macOS): the root segment `runtime/` is now `rt/`, and per-profile
  directories use a compact name — the profile id verbatim when it is
  already short, otherwise an 8-hex-char token derived from the id (auto
  UUIDs map to their first 8 hex digits).
- Existing installs migrate automatically on next start: `runtime/` →
  `rt/` and full-id dirs → their compact names. Session history stays
  resumable; nothing is deleted.

## [0.4.9] - 2026-10-25

### Added

- The server card now shows average **generation throughput** and **prefill
  throughput** in tokens/s, plus average time-to-first-token and inter-token
  latency. The values come from vLLM's prompt/generation token counters and
  TTFT/ITL histograms.
- Throughput is computed over the interval between the last two `/metrics`
  samples (about 12 s), so the first sample shows "采样中". TTFT/ITL are
  averages since the server started.

## [0.4.8] - 2026-10-22

### Changed

- Simplified the summary area to two wide cards: **total prompt tokens** and
  **total output tokens**. The recent-hit-rate and session-count cards were
  removed; cache hit rate remains in the session table, server card and
  detail drawer.

## [0.4.7] - 2026-10-22

### Fixed

- The scope selector only lists profiles that actually have usage, and it
  automatically falls back to "全部配置" if the selected profile disappears.
- Added a visible "全部配置" reset next to the selector and inside the empty
  state, so a down/misconfigured local profile can always be left.
- The server overview only lists local profiles with usage; clicking a dead
  profile no longer traps the page on an empty table.

## [0.4.6] - 2026-10-22

### Changed

- The primary cache stat is now the **last-30-turn hit rate** (97% on warm
  sessions), with cumulative cache tokens and the cumulative rate as a
  secondary line. This removes the 2.9% headline that was dominated by the
  thousands of pre-flag turns.
- Added a scope note to the server card: server counters run since vLLM
  started and include every session/tool on that profile, while the client
  rate is the selected scope's last 30 turns.

## [0.4.5] - 2026-10-22

### Changed

- The session cache badge and the drawer ring now use the **last 30 turns**
  (weighted) instead of a single last turn. A single turn was noisy when a
  new request carried a large uncached prefix — e.g. 49% on the last turn
  versus 97% over the recent window and on the server.
- The top "cache read" card shows both the recent (30-turn) and cumulative
  rates; the drawer keeps the cumulative line separately. Historical
  pre-flag turns no longer dominate the headline number.
- One page scope: the header "配置范围" selector now drives the stat cards,
  trend, server card and session table together. The independent table
  profile filter and the server-card dropdown were removed.
- With "全部配置", the server card lists every local vLLM profile with its
  own hit rate; click a profile to scope the whole page. Selecting a
  relay/official profile shows "no /metrics" and scopes the client-side data.

## [0.4.4] - 2026-10-22

### Fixed

- Refresh `Cargo.lock` for the 0.4.x version bump so `cargo test --locked`
  and the GitHub release workflow no longer fail before building. The 0.4.3
  tag was withdrawn before any assets were published.

## [0.4.3] - 2026-10-22

### Fixed

- Unified the cache metrics across the page: the top cards and the table's
  token column are cumulative, while the table badge and the drawer ring are
  the last turn; the drawer now also shows the cumulative rate explicitly.
- Distinguish "the gateway did not report cache fields" from a real 0%: a new
  `cache_reported` flag is derived from the transcript, and the table shows
  `未上报` (not `0.0%`) when neither client nor server data exists.
- The server-cache dropdown now lists every profile with a base URL,
  including relays and official endpoints; non-local profiles show a note
  instead of silently missing from the list.

### Notes

- Local vLLM needs `--enable-prompt-tokens-details` for per-request cache
  fields; without it the table uses the profile-wide `/metrics` value (SV).

## [0.4.2] - 2026-10-22

### Added

- The session table now falls back to the profile-wide server cache hit rate
  (badge `SV`) when a request has no client cache fields, instead of showing
  a misleading `0.0%`. The value comes from vLLM `/metrics` and is labelled
  as profile-wide.
- The banner explains the vLLM `--enable-prompt-tokens-details` flag needed
  for per-request `cache_read_input_tokens`; with it, new turns show their
  own exact cache hit rate and do not use the SV fallback.

### Notes

- Requests made before the flag was enabled keep the SV aggregate; historical
  per-request cache counts cannot be reconstructed.

## [0.4.1] - 2026-10-22

### Fixed

- Windows auto-update failed with `Windows 找不到 '\\' 文件`: the detached
  `cmd /C "... start "" "..." "` line was re-quoted by cmd, so the installer
  path collapsed to a bare backslash. The updater now writes a tiny `.cmd`
  next to the installer and launches it through `%~dp0`, which avoids the
  nested quoting entirely. The downloaded installer is now actually started,
  so the old process is replaced instead of leaving the user on the previous
  version with the update dialog still appearing.
- If an old Agent Switch window is still open after an update, fully quit it
  before launching the newly installed build; the 0.4.1 check treats the
  matching release as up to date.

## [0.4.0] - 2026-10-22

### Added

- **CSV export** on the Usage page: one row per assistant request (Claude)
  or `token_count` event (Codex) across every session, with timestamp,
  session/profile/model, request index, input / cache-read / cache-write /
  output tokens, total prompt tokens and per-request cache hit rate.
- Native save dialog (`@tauri-apps/plugin-dialog`) and a UTF-8 BOM so Excel
  opens Chinese titles correctly. The export always covers the full history,
  independent of the page filters and of the 200-turn UI cap.
- New Tauri command `export_usage_csv` and core `usage::export_csv`.

### Notes

- The CSV is generated from the same de-duplicated transcript parsing as the
  dashboard; cache columns stay 0 when the gateway does not report them.

## [0.3.0] - 2026-10-22

### Added

- **Usage Insights (用量洞察)** — a new top-level view next to Sessions.
  Per-session token accounting parsed from the isolated Claude/Codex
  transcripts, de-duplicated by message id so streaming chunks no longer
  inflate input/output counts.
- Prompt / cache-read / cache-write / output totals, a 14-day aggregate
  chart, per-turn SVG bars in the session drawer, filters by profile, CLI
  and time range, plus search.
- **Server cache card** — reads vLLM `/metrics` (`prefix_cache_hits_total`,
  `prefix_cache_queries_total`, KV usage, running requests) for the selected
  local profile and refreshes every 12 s. This is the authoritative cache
  hit rate when the Anthropic-compatible gateway does not return
  `cache_read_input_tokens` (the CLI-side number stays at 0%).
- Explain banner when the gateway omits cache fields, connecting the client
  0% to the server-side number.

### Changed

- New Tauri commands `list_session_usage` and `get_server_cache`. Transcript
  scans are cached by (path, mtime, size), so multi-megabyte JSONL files are
  not re-read on every poll.
- Version bumped to 0.3.0 across desktop, core and CLI.

### Notes

- Client cache numbers are only meaningful for gateways that return
  Anthropic cache usage; vLLM's Anthropic frontend currently does not.

## [0.2.6] - 2026-10-15

### Fixed

- Resume live Claude background sessions with `claude attach` in the same
  isolated profile home instead of starting a competing `--resume` writer.
  The GUI offers "Attach background session" while a background owner is live.
- Detect session ownership from actual agent arguments and Claude's session
  registry, including process creation identity. Terminal hosts, stopped tabs,
  fork source transcripts and unrelated prompts no longer keep sessions open.
  Incomplete scans remain unverified instead of allowing duplicate writers.
- Validate CLI startup with a successful, time-bounded version probe. Broken npm
  shims and native-binary placeholders left by a full disk are reported before
  opening a terminal, and no longer count as healthy installed CLIs.
- Roll back failed launches and release session locks when their CLI exits,
  even if the terminal shell remains open. Ownership tokens protect newer locks;
  CLI resumes now enforce the same exclusive lock as the GUI.
- Preserve launch warnings in the session UI, protect active transcripts from
  deletion, and skip PowerShell profiles for predictable terminal startup.
- Route release downloads through the configured/system proxy and provide
  clearer network failure messages.

## [0.2.5] - 2026-09-17

### Fixed

- Windows: the per-session start script is now written with a UTF-8 BOM, so
  workspace paths containing non-ASCII characters (e.g. Chinese) no longer
  come out garbled and break `Set-Location` when launching from the GUI.

### Performance

- Status checks are faster: the Codex/Claude version probes run in parallel
  and the cache lock is released while they run.
- Launches no longer wait on the network: the Codex model-list sync now runs
  in the background.
- The Sessions page refresh is faster: transcript heads are streamed and stop
  reading as soon as the working directory and first message are known, and
  pools with many sessions parse in parallel.

## [0.2.4] - 2026-09-13

### Added

- Built-in update system, on every end:
  - GUI: checks the official GitHub releases on launch (cached,
    non-blocking) and offers a confirmation dialog when a new version
    is available; confirming shows a download progress bar, verifies
    the package's SHA-256 against the release's `SHA256SUMS.txt`,
    replaces the old version and relaunches automatically (macOS
    swaps the .app bundle, Windows runs the new installer after the
    app exits). The About page adds a manual "check for updates"
    button.
  - CLI: a one-line notice on every launch when a newer version exists
    (network wait capped at 2.5s, disable with
    `AGENT_SWITCH_NO_UPDATE_CHECK=1`), plus `agent-switch update`
    which downloads, checksum-verifies and replaces the binary in
    place (`--check` only reports the latest version).

## [0.2.3] - 2026-09-13

### Fixed

- Apps launched from the Dock, Finder or Start menu no longer report the
  Codex/Claude CLIs as not installed: when the shell-less process PATH
  misses a CLI, the app now probes well-known install locations (Homebrew,
  npm/bun/volta globals, nvm/fnm/asdf/mise node trees, scoop, nvm-windows)
  and, on macOS/Linux, the user's login-shell PATH.
- The version probe adds the CLI's own directory to the child PATH so the
  `#!/usr/bin/env node` shebang resolves even in a minimal GUI environment.
- Ship the installer fixes committed after the v0.2.2 tag (release-metadata
  JSON parsing, Windows asset enumeration) — the published v0.2.2
  installers predate them.

## [0.2.2] - 2026-09-12

### Fixed

- Parse GitHub release metadata as JSON, so both compact and formatted
  responses work with the macOS/Linux installer.

### Documentation

- Document the Node.js prerequisite for the macOS/Linux install script.

## [0.2.1] - 2026-09-12

### Added

- macOS Apple Silicon GUI (DMG) and CLI (ZIP) packages, with SHA-256 checksums.
- A tag-triggered macOS release workflow that builds and verifies packages
  before publishing them to GitHub Releases.

### Fixed

- Detect the standard macOS Terminal.app and iTerm.app bundles when selecting
  a terminal for GUI launches.
- Restrict Unix profile/runtime directories to mode 0700 and profile files to
  mode 0600.
- Keep API keys out of the terminal command text when launching on macOS.
- Correct the size and spacing of the GUI launch dialog.
- Preserve self-hosted provider categories when editing profiles.
- Use environment-backed API keys for GUI connection tests and model-list requests.
- Recognize Apple Silicon asset names and use POSIX-compatible syntax in the
  Unix installer.
- Fix the Unix installer's syntax error when piped into macOS `/bin/sh`.
- Select the newest stable release containing a package for the current
  platform, so releases for other platforms do not break installation.

### Documentation

- Clarify CLI prerequisites, platform downloads and macOS first-launch steps.
- Explain profile key storage, configuration isolation and model-sync behavior.

## [0.1.0] - 2026-09-10

### Added

- Initial release.
- Profile-driven launcher for Codex CLI (OpenAI protocol) and Claude CLI
  (Anthropic protocol) against relays and local vLLM servers.
- Per-profile isolated persistent runtimes (`CODEX_HOME` / `CLAUDE_CONFIG_DIR`);
  global `~/.codex` and `~/.claude` are never touched.
- Session pool: list and resume conversations per profile (CLI `sessions`,
  GUI Sessions page).
- CLI: `init`, `list`, `show`, `add`, `edit`, `remove`, `test`, `models`,
  `sessions`, `run`, `doctor`, `cleanup`.
- GUI (Tauri + React): bilingual (zh/en) profile list / editor / launch /
  session pool / about pages; connection test and model-list fetch in the editor.
- API keys injected per-process only — never written to runtime configs or
  start scripts; masked everywhere they are displayed.
- Clean-environment launch: ambient nested-session and provider variables are
  stripped from spawned CLIs.
- First-launch onboarding pre-seed for Claude homes (theme, onboarding,
  workspace trust).
- Optional `model.effort` field (Claude) injected as `CLAUDE_CODE_EFFORT_LEVEL`.
- Session open-state: a session whose terminal is still running shows an "Open"
  indicator and cannot be resumed twice (atomic lock file + live process
  command-line scan, 60 s grace, dead locks auto-pruned); deleting a session
  clears its lock.
- Launch-time model auto-sync for Codex profiles: the provider's model list is
  fetched on every launch, merged additively into the profile, and written into
  a multi-entry model catalog — switch models with `/model` in the TUI.
  Failures never block launch.
- Editable per-profile model list (`model.models`, GUI "Model list" field) for
  models a relay's `/v1/models` endpoint omits; "Fetch model list" merges
  additively instead of overwriting.
- GUI: back button in the profile editor.

### Changed

- README: installation restructured into three paths — CLI-only, packaged GUI
  (GitHub Releases), build from source — each with explicit uninstall steps.
- README: intro rewritten around the core pain point (a CLI is hard-bound to
  its single global config, so the same CLI could not use different relay /
  model chains at the same time); usage section gained an "after launch"
  guide (`/model`, history, quitting).

### Fixed

- Codex TUI `/model` picker: relays that serve `codex-auto-*` model ids made
  the picker a two-tier menu ("All models" indirection) instead of one flat
  list; such ids are now excluded from the generated catalog, so every
  profile model appears in a single list.
- Codex TUI `/model` picker: selecting a model did not close the picker
  (the model was actually changed behind the still-open menu, and selecting
  again repeated the change); catalog entries now declare exactly one
  supported reasoning level (`none`), so a selection applies the model and
  dismisses the picker in one step.
- Model auto-sync no longer adds `codex-auto-*` ids to the profile's model
  list.
- Codex launches: an interactive "Set up the Codex agent sandbox" prompt
  appeared on every launch (the generated config left the Windows sandbox
  mode unresolved). The profile config now pins
  `[windows] sandbox = "unelevated"` — the restricted-token sandbox that
  needs no Administrator permissions.
- Codex launches: Codex's startup update check showed a dialog whose
  default option runs `npm install -g @openai/codex` against the user's
  GLOBAL install. Profile runtimes now set
  `check_for_update_on_startup = false`, so launches start straight into
  the TUI.
- Codex launches: the per-directory trust question re-appeared on every
  launch because the runtime `config.toml` is regenerated each start and
  that wipe dropped the `[projects]` trust table Codex writes into it.
  Existing `[projects]` entries are now carried over, and the launch
  workspace is marked trusted automatically (mirroring the existing
  Claude workspace pre-seed).
