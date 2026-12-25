# Changelog

All notable changes to SysMedic are documented here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and the project uses
[Semantic Versioning](https://semver.org/).

## [Unreleased]

## [0.2.1] — 2026-12-25

### Security

- **Enabling the firewall could still lock SSH out**, in cases the port
  detection further down did not cover: `ListenAddress 0.0.0.0:2222`,
  `Port=2222`, a relative `Include`, several paths on one `Include` line, and
  a drop-in containing a `Match` block, which hid every setting after it. All
  of them were read as port 22. sshd's configuration now has a parser of its
  own, compared with the real `sshd -T` on every CI run. And whatever the
  parser says, the fix is not offered when no configured SSH port is actually
  listening while other TCP ports are.
- The `sudo ufw enable` command shown for copying had the same lockout; it now
  allows the SSH port first.
- **Consent covers what is removed, not only the command.** `apt-get
  autoremove` is the same command whether it removes one kernel or a database
  server with it. The packages (and Flatpak runtimes) are now part of the
  plan's fingerprint and all listed in the preview, which used to stop at
  twelve.
- Undoing the firewall fix no longer deletes `ufw` rules you had written
  yourself, and applying it no longer replaces a `ufw limit` with an `allow`.
- Six RUSTSEC advisories cleared from `Cargo.lock`, and a weekly audit that
  does not wait for a pull request.

### Fixed

- When the helper refused a plan because root can see more than the preview
  could, every retry was refused the same way. The GUI and CLI now show the
  plan as root sees it and ask again.
- A fix stopped after its time limit left the processes it had started running
  as root. The whole process group is stopped, politely first.
- Two fixes applied at the same time could erase each other's journal entry,
  and with it the way to undo one. The second now says that another is running.
- A bad command-line argument exits 3 as documented, not 2, which means
  "critical finding".
- Choosing a second folder on the Disk Usage page during a scan left two scans
  competing for the page.
- Disk usage counts the space files occupy: a sparse disk image no longer
  shows at its full size, nor a hard-linked file once per link.
- "Overheating" no longer fires on a low vendor limit alone (55 °C on DDR5
  modules) or on a zone's *passive* trip point; the sensor has to be within
  10 °C of its critical limit.
- "Remove old kernels" is offered only when apt would remove one.
- An IPv6-only connection counts as online.
- Browsers' temporary UDP sockets are not listed as exposed services, and one
  service on IPv4 and IPv6 is listed once.
- A wireless mouse's battery is not taken for the laptop's.
- Latin folder names in the Arabic treemap start on the right, like the rest.
- The main menu button is announced as "Main menu", not "About SysMedic".
- The helper's success messages follow the interface language; "5 تحديثات
  أمنية" takes the form the number demands; tanween is written one way.

### Changed

- `sysmedic fix`, `sysmedic network` and the privileged helper run only the
  collectors they need.

The following had accumulated since 0.2.0:

### Security

- **What the user reads is what runs.** The fix preview is built from an
  unprivileged snapshot at checkup time; the helper rebuilt the plan from a
  root snapshot at confirm time, and nothing held the two together (a
  `sshd_config.d` drop-in readable only by root, a journal size that differs
  with privileges, a window left open for hours). The GUI and CLI now pass
  the previewed plan's fingerprint (SHA-256 over its commands) with the fix
  id, and the helper refuses — "the system changed since the preview" — when
  the plan it rebuilt would run anything else. The argument is validated for
  shape before any privileged work, like the id.
- **Enabling the firewall respects SSH on any port.** The SSH allowance
  added in the previous round knew only about 22/tcp. With `Port 2222` in
  `sshd_config` — one of the most common hardening steps — the fix allowed a
  port nobody listened on, enabled `deny incoming`, and locked the
  administrator out while its preview promised the opposite. The security
  collector now reads every `Port` directive (`SecurityInfo::ssh_ports`), the
  fix allows each exposed SSH port and names them, and `undo` removes exactly
  those (each journal value validated on its own).
- **A corrupt fix journal no longer disables every fix.** It is moved to
  `journal.json.corrupt-<time>` (the audit record is kept) and a fresh one
  started; an unprivileged reader that cannot move it still sees the error.
- **Desktop notifications no longer announce "overheating" for a GPU under
  load.** See *Changed*.

### Fixed

- `flatpak.unused_runtimes` counted every extension — `.Locale`,
  `.GL.default`, `.openh264`, an app's own `.Locale` — as an unused runtime, so
  it fired on every desktop with one Flatpak app and the consent dialog listed
  things `flatpak uninstall --unused` would never remove. Extensions now count
  as needed by the id they extend, and the fix runs `--system` (all a root
  helper can touch) and says so.
- `storage.snap_old_revisions` and `fix.snap_retain` counted every disabled
  revision, but `refresh.retain=2` keeps one per snap: the finding never
  cleared and the fix stayed on offer — and was journalled — forever after
  being applied. Both now use the excess beyond one rollback per snap, and
  the fix is not offered once `refresh.retain` is at the target.
- The GUI's failure dialog for a fix that *ran* and failed said
  "Authorization was cancelled or failed" above the helper's own words. It
  now says the fix ran but did not complete.
- `sysmedic undo` previewed a title; it now shows when the fix was applied
  and the exact commands that will run, as apply does. The GUI undo dialog
  shows the same.
- Arabic folder names in the Disk Usage treemap were drawn as disconnected,
  reversed glyphs (cairo's toy text API has no shaping or bidi); labels are
  laid out with Pango, ellipsized to the tile and clipped.
- The health-history strip rendered right-to-left in Arabic while its tooltip
  said "newest on the right"; the strip is now isolated left-to-right.
- Paths in the disk page subtitle, the export toast and desktop alerts are
  bidi-isolated; alerts use `٪` like every finding; Arabic counts
  ("5 نتائج", "نتيجتان") take the form the number demands instead of
  "5 نتيجة".
- `--lang` on the CLI did not reach the privileged helper (pkexec strips the
  environment), so an Arabic `sysmedic fix … --yes` ended with an English
  line from it. The helper accepts a validated trailing `--lang=en|ar` from
  the CLI and the GUI.
- "Running SysMedic checkup...", "Report written to", the PDF/HTML fallback
  lines and the `--deep` messages now follow `--lang` like the rest of the
  terminal.
- Inside a Flatpak sandbox the GUI no longer offers "Apply fix" buttons that
  can only end in "the fix helper is not installed"; it says once that fixes
  need the `.deb`.
- The refresh, choose-folder and stop-scan icon buttons have accessible
  names; the launcher entry has Arabic `Keywords`.

### Changed

- **Thermal findings are judged against each sensor's own limit.** One fixed
  85/95 °C pair on the hottest sensor turned a GPU hotspot at 100 °C (limit
  110) into a Critical finding that capped the score at 59 and sent a critical
  notification on every scheduled run. Sensors now carry their driver's
  `_crit`/`_max` (or thermal-zone trip points) and the finding names the
  limit; the fixed pair applies only to sensors that publish none.
- `services.failed` was High for any count, so `fwupd-refresh.service` alone
  capped a healthy machine at 74 "Fair". Known-noisy units are Low, one or
  two real failures Medium, three or more High.
- `sysmedic` exits 3 on its own failures; 1 and 2 stay reserved for
  `--exit-code` verdicts. `--help` documents the codes.
- The default deep-explanation model is `claude-opus-5-5` (the current Opus,
  at a lower price than `claude-opus-5`).
- `fixes::undo_commands` (no callers) and the GUI's `FixOutcome` wrapper
  (a bool in an enum) are gone; the GUI launches the helper from one
  `run_helper`.

- **Enabling the firewall no longer locks a remote administrator out.**
  `fix.enable_ufw` ran `ufw --force enable` with ufw's default `deny incoming`
  policy and nothing else. On a machine being administered over SSH — which
  SysMedic can see, from the listening socket on 22/tcp and from the sshd
  configuration it already parses — the current session survived on conntrack
  while every *new* login was refused, and `undo`, the thing that would put it
  right, needed the access that had just been removed. The plan now allows
  `22/tcp` **before** it enables the firewall, says so in the consent preview,
  names the ports that will start being blocked, and carries the rule into the
  journal so `undo` removes exactly what was added (disabling first, so a
  stale-rule failure cannot leave the firewall up).
- **The ufw fix is no longer offered on firewalld machines.** `firewall_active()`
  learned to read firewalld's unit state, but the answer it returned said
  nothing about *which* front-end it described — so a Fedora/RHEL box with
  firewalld installed and switched off produced a `Some(false)`, ufw-specific
  rule text, and an "Enable the firewall" button that the user authorized with
  their password and which then failed inside the privileged helper with
  "failed to launch `ufw`". `SecurityInfo` now carries a `firewall_frontend`,
  the fix requires ufw, and the rule names and suggests the front-end that is
  actually installed.
- **The privileged helper collects only what the fix needs.** It rebuilt the
  whole snapshot as root — all sixteen collectors, including `smartctl`
  opening every block device and the apt/dpkg/snap/flatpak parsers — to apply
  a fix that reads one section. Each fix now declares `needs_collectors()` and
  the helper builds the snapshot from those alone.
- **Fix commands run non-interactively, and under a timeout.** `RealRunner`
  had no time limit, an inherited stdin and no `DEBIAN_FRONTEND`, so a debconf
  prompt nobody can see or a held dpkg lock hung the root helper forever with
  the GUI's "Applying the fix…" toast still turning. Commands now get
  `DEBIAN_FRONTEND=noninteractive`, a closed stdin, and a ten-minute ceiling.
- **Release artifacts carry checksums and build provenance.** The `.deb`
  installs two helpers that run as root; the release workflow published it
  with neither. It now attaches `SHA256SUMS` and an
  `actions/attest-build-provenance` attestation, and `contents: write` moved
  from the whole file to the one job that needs it.
- **The Flatpak manifest stops granting what it never uses.** `--share=network`
  was permanent for an opt-in feature that also needs an API key, and
  `--system-talk-name=org.freedesktop.PolicyKit1` authorized a pkexec call
  that is never made from inside the sandbox. Both are gone; the README says
  how to grant network per-install for `explain --deep`.

- **The firewall check can finally fire.** `firewall_active()` could only ever
  return `Some(false)` from `ufw status`, which needs root — and both the
  `security.firewall_inactive` rule and `fix.enable_ufw` require exactly that
  value. On the normal unprivileged run (the mode the whole app is built
  around) a machine with ufw installed and switched off produced no finding, no
  fix button, and a clean 100 for Security. It now reads `ENABLED=` from
  `/etc/ufw/ufw.conf`, which is world-readable, and falls back to firewalld's
  unit state only when firewalld is actually installed.
- **New rule `security.index_stale`.** The pending-security-update count is
  computed from the package index, so on a machine that has not refreshed in
  months "0 security updates pending" was an absence of knowledge reported as
  an all-clear. The index age is now collected (apt, dnf and pacman) and a
  Medium finding is raised past seven days.
- **UDP sockets are audited.** `security.exposed_ports` describes itself as
  "services listening on the network" but only read `/proc/net/tcp{,6}`, so
  mDNS/avahi, a resolver on 53, SSDP and WireGuard were invisible. `/proc/net/udp{,6}`
  is now parsed too.
- **Two privileged helpers, two polkit actions.** pkexec derives its action
  from the path of the program it launches, so one binary meant one generic
  prompt for both "empty the download cache" and "purge packages and their
  configuration". `sysmedic-fix-helper` now handles reversible setting changes
  and `sysmedic-fix-helper-destructive` the rest; each refuses the other's fix
  ids, and an administrator can allow one class without the other.
- **The PDF converter runs under the sanitized `PATH`, and with a timeout.**
  It was the one external command that inherited the ambient `PATH`, and the
  only one with no time limit — a wedged headless browser hung the CLI
  indefinitely. Tool detection no longer launches each candidate browser just
  to ask its version, and the output path is made absolute so it cannot be
  read as an option.

### Changed

- **Minimum supported Rust version is declared: 1.87.** The code has used
  `u64::is_multiple_of` (1.87) and other recent std APIs for a while with no
  `rust-version` in the manifest, so an older toolchain failed somewhere deep
  in a dependency build instead of saying so up front. A CI job checks the
  floor still compiles.
- **`once_cell` is gone.** `LazyLock` has been in the standard library since
  1.80, and the repository was using `once_cell::sync::Lazy` in two crates and
  `std::sync::OnceLock` in a third — one fewer dependency, one pattern.

### Fixed

- **`sysmedic undo` previews the journal the helper actually writes.** Every
  fix applied through pkexec lands in `/var/lib/sysmedic/journal.json`, but
  the preview read the per-user path that no privileged apply ever writes — so
  it answered "Nothing to undo" and then `--yes`, which delegates to the
  helper, went on to undo something. The journal is now `0644` in a `0755`
  root-owned directory: it needs integrity, not secrecy, and the unprivileged
  UI has to be able to read it.
- **The GUI can undo a fix.** The confirmation dialog has always promised
  "This fix can be undone"; the only way to act on it was to know
  `sysmedic undo --yes` exists and open a terminal. There is now an
  "Undo last fix…" menu entry (Ctrl+Z) that names the fix, confirms, and goes
  through the same polkit-authorized helper.
- **A failed fix says which of three things went wrong.** The GUI ran the
  helper with `.status()`, threw its stderr away, and showed one sentence —
  "Authorization was cancelled or failed, or the fix helper is not installed"
  — whether the user had dismissed the password prompt, polkit had refused, or
  `apt-get` had died on a held dpkg lock. It now distinguishes pkexec's 126
  and 127 from a real helper failure and quotes the helper's last lines.
- **`security.exposed_ports` stopped firing on every desktop.** Auditing UDP
  was right, but it swept up the DHCP client socket (68/udp, 546/udp for v6)
  and mDNS, so virtually every machine carried a permanent "2 services
  listening on the network" finding and a standing 5-point deduction — the
  kind of finding users learn to scroll past, which is what makes them miss it
  on the day it names something real. Client sockets are no longer counted,
  and discovery services (mDNS/Avahi, SSDP/UPnP) get their own `Info` finding,
  `security.discovery_services`, which explains them and costs nothing.
- **The whole terminal speaks the user's language.** `fix`, `undo`, `network`,
  `monitor`, `history` and `schedule` printed English whatever the locale, so
  an Arabic user got an Arabic window, an Arabic checkup, and then an English
  `sysmedic fix`. All six now render from a bilingual table, and `--lang` is a
  global flag accepted before or after any subcommand instead of a `checkup`
  and `explain` privilege.
- **The Markdown report localizes its severity badges.** `to_html` has used
  `label_in` since badges were localized; `to_markdown` was missed, so an
  Arabic report pasted into an issue carried `[CRITICAL]` above an Arabic
  title.
- **The score colour agrees with the grade beside it.** The colour bands
  (75/50) were not the grade bands (75/60/40), so 55 read "Poor" in amber
  while 60 read "Fair" in the same amber. A test now holds the two together
  across every score.
- **The disk page names the folder it is scanning.** It said "Scanning your
  home folder…" after the user had picked a different one, and appended a bare
  entry count with no unit.
- **`sysmedic network` no longer claims to list TCP ports only.** It has
  audited UDP since the sweep was widened.
- **The trend strip is translated.** `(+5 since first)` sat untranslated under
  an Arabic score.

- **A mounted ISO no longer tanks the health score.** `iso9660`, `udf` and
  `erofs` are read-only images that are 100% full by construction; they were
  raising a Critical `storage.disk_nearly_full` finding, and a Critical caps
  the overall score at 59. Plugging in an install USB dropped the machine from
  "Excellent" to "Poor".
- **The score no longer counts what was never measured.** A category with no
  data produced no findings and therefore scored 100, so a container without
  systemd, battery or SMART graded higher than a laptop with one full disk.
  The weighted average now covers measured categories only, and the report,
  dashboard and JSON carry a `coverage` figure ("9/12") next to the score.
- **`undo` for `fix.snap_retain` restores the user's own value.** It hardcoded
  snapd's default of 3, so someone running `refresh.retain=10` who applied the
  fix and pressed undo silently ended up at 3 — which makes "reversible: yes"
  in the consent dialog untrue. The previous value is captured in the plan,
  carried in the journal, and validated as an integer in snapd's range before
  a root process substitutes it.
- **The `fix.autoremove` preview names what it actually removes.** It spoke of
  old kernels while `autoremove --purge` deletes every auto-installed package
  nothing needs any more, along with their `/etc` configuration. The plan now
  lists the packages (from an unprivileged `apt-get -s` simulation) and lists
  `/etc` among the affected paths.
- **Severity badges are localized.** The GUI and the terminal report printed
  the machine-facing `CRITICAL` above Arabic text; they now use
  `Severity::label_in`, which already existed and was already used by the HTML
  report.
- **Values interpolated into Arabic text are bidi-isolated.** Mount points,
  device nodes and unit names are Latin/neutral runs inside RTL sentences, so
  the bidi algorithm reordered them on screen — a finding title could show its
  path scrambled. `render_template` now wraps each value in FSI/PDI, which
  fixes the GUI, terminal, HTML and Markdown at once.
- **The GUI pins its text direction.** The app chose Arabic strings from the
  environment while GTK derived layout direction from its own translations; if
  those were missing (slim container, Flatpak without locale data) the result
  was Arabic text in a left-to-right layout.
- **The disk page scans lazily.** Building the window kicked off a full walk of
  `$HOME` on every launch, even for a user who never opened the Disk Usage
  tab — minutes of I/O and battery on a large home directory. It now scans the
  first time the page is actually shown.
- **The treemap mirrors in RTL.** It is drawn by hand with cairo, so GTK's
  automatic mirroring never reached it: in an Arabic window the tiles stayed
  left-to-right and the arrow keys walked against the visual order.
- **Language detection follows POSIX.** All five entry points read `LANG`
  alone; `LC_ALL` and `LC_MESSAGES` now take precedence, from one shared
  `Lang::from_env()` instead of five copies of the same line.
- **`sysmedic explain --lang ar` prints Arabic labels.** The five answers were
  localized but their field names were hardcoded English.

### Added

- `sysmedic checkup --exit-code` exits 1 when the worst finding is High and 2
  when it is Critical, so a scheduled checkup can drive monitoring. Without the
  flag the exit code stays 0, as scripts have always been able to rely on.
- End-to-end tests for the `sysmedic` binary (`crates/sysmedic-cli/tests/cli.rs`):
  the `--format json` shape, the exit-code contract, refusal of unknown finding
  and fix ids, and bilingual `explain` output. Everything else in the workspace
  is a unit test over a pure function; nothing covered the interface people
  actually script against.
- The GUI string tables are checked exhaustively (every field, both languages)
  by destructuring `Strings`, so a newly added string cannot ship untranslated.

### Changed

- The default deep-explanation model is `claude-opus-5`. The previous id was
  stale and would be rejected, which made `--deep` fail silently back to the
  offline answer. `max_tokens` was also raised from 1024, which current models
  can spend on reasoning before the answer begins, and the request asks for low
  effort since restating a diagnosed finding is not a hard reasoning task.
- Arabic prose in the knowledge base uses the Arabic percent sign `٪`
  consistently; the file mixed it with `%` inside the same paragraph. The
  policy is documented at the top of `knowledge.yaml`.
- `CODE_REVIEW_SysMedic_2026-08-03.md` moved to `docs/`, alongside the other
  reviews.

### Security
- Report and state files are now forced to `0600` **after** opening, not only
  at creation. `OpenOptions::mode` is ignored for a file that already exists,
  so regenerating a report over one an editor had rewritten as `0644` silently
  republished hostnames, listening ports and the package inventory
  world-readable.
- `apply` now journals a fix as `pending` *before* running its commands and
  only then marks it `applied`/`failed`. Journalling afterwards meant a failed
  journal write — most plausibly a full disk, a common reason to run SysMedic
  at all — left the system changed with nothing for `undo` to find.
- `SYSMEDIC_HELPER` is compiled out of release builds. It could redirect
  `pkexec` at an arbitrary binary; not an escalation (polkit still
  authenticates) but the prompt named a program the user had not chosen.
- History is written with `O_NOFOLLOW`, matching the journal. Neither file
  falls back to `/tmp` any more when `HOME`/`XDG_STATE_HOME` are unset — a
  predictable path in a world-traversable directory invited a planted symlink.
- Filenames printed by `sysmedic disk` are stripped of control characters, so
  a crafted name cannot inject terminal escape sequences.
- `smartctl` is invoked with `--` before the device path.
- Replaced the archived `serde_yaml` 0.9 with the maintained `serde_yaml_ng`.

### Added
- An application icon (scalable + symbolic), installed by all four packaging
  formats. The `.desktop` file and About dialog had always named one.
- The disk scan reports progress and can be cancelled, and the Disk Usage page
  can scan any folder rather than only `$HOME`.
- Treemap tiles are keyboard-navigable (arrows, Home/End) with a visible focus
  ring, and announce themselves to assistive technology.
- Reduced-motion support in the app and on both site pages.

### Changed
- Fix plans carry bilingual titles and descriptions, so the Arabic consent
  dialog translates the substance of a privileged change and not just the
  labels around it. Desktop alerts are localized too.
- HTML reports ship an Arabic font stack and isolate evidence blocks to LTR so
  paths and commands are not bidi-reordered inside an RTL document.
- Renamed `packages.security_updates` to `security.updates_pending` and
  `snap.old_revisions` to `storage.snap_old_revisions` so every id prefix
  matches its scoring category. **The old ids still resolve** in
  `sysmedic explain`.
- `FIX_IDS` is derived from the fix registry instead of hand-maintained.

### Fixed
- Rule count in the README, both site pages, `ISSUES.md` and `ROADMAP.md`
  (said 27 and 21; there are 28), now guarded by a test.
- `padding-inline-*` instead of physical properties on the Arabic page.

## [0.2.0] — 2026-07-26

The hardening-and-honesty release: everything from the comprehensive
engineering/UX/security review, the complete Arabic story, and package
hygiene beyond Debian.

### Added
- **dnf security advisories** — `security_upgrades` is populated from
  `dnf updateinfo --list --security`, with a dnf-appropriate remedy.
- **pacman cache finding** — `packages.pacman_cache_large` (with bilingual
  knowledge and a `paccache -rk2` hint); pacman never prunes its cache.
- **Real Arabic screenshot** — `dashboard-ar.png` is now captured from the
  live app running under an `ar_SA.UTF-8` locale, confirming full RTL
  mirroring end-to-end.
- **Finding titles in Arabic** — the finding titles/summaries themselves now
  localize through a per-id message catalog in the knowledge base (templates
  with `{0}`-style placeholders filled from the finding's recorded values),
  completing the Arabic story across the CLI report, HTML/Markdown reports
  and the GUI. Missing translations fall back to the English rule text.
- **Export from the GUI** — "Export report…" (Ctrl+E) saves the last checkup
  as HTML, Markdown or JSON via a file dialog, written owner-only (0600).
- **dnf and pacman support** — the packages collector detects the system's
  package manager and reports correct upgradable/broken counts on Fedora and
  Arch (with manager-appropriate fix hints) instead of a "dpkg not found"
  error; apt keeps the fullest coverage.

### Security
- polkit: `allow_active` is `auth_admin` (was `auth_admin_keep`) — a cached
  authorization let any session process silently re-invoke the fix helper
  (e.g. `undo` right after enabling the firewall) for ~5 minutes.
- CI/supply chain: least-privilege `GITHUB_TOKEN`, every GitHub Action pinned
  to a commit SHA, and a `cargo audit` (RUSTSEC) gate on `Cargo.lock`.
- `notify-send` gets `--` before dynamic text; C0/C1 control characters are
  stripped from finding titles/evidence and LLM output before terminal
  rendering; PDF converters no longer run with `--no-sandbox`; reports and
  history are written `0600`; the scheduled systemd user unit is sandboxed
  (`NoNewPrivileges`, `PrivateTmp`, `ProtectSystem=full`).

### Changed
- **Parallel checkup** — collectors run on scoped threads; the checkup now
  takes about as long as its slowest tool instead of the sum of ~16 of them.
- **Arabic** — category labels, grades, severity badges, the CLI report
  chrome, the HTML report (including `lang="ar"`) and, most importantly, the
  fix-confirmation preview are now localized; `Lang` moved into
  `sysmedic-core`.
- **GUI** — adaptive narrow-width layout (`adw::Breakpoint` +
  `ViewSwitcherBar`), toast feedback while and after a fix runs, destructive
  styling for irreversible fixes, a monospace start-aligned consent preview,
  local-time timestamps, LevelBar color offsets, F5/Ctrl+R refresh, disk-scan
  error/empty states, a curated treemap palette with contrast-aware labels
  and an accessible list view of the same data.
- **CLI** — every command honors `NO_COLOR` and pipes (not just `checkup`);
  checkup output prints each finding's id so `sysmedic explain` is
  discoverable.
- Thresholds for boot, journal, battery, SMART and packages are centralized
  in `sysmedic_core::thresholds` and shared with fix applicability; engine
  construction has a single composition root
  (`sysmedic_diagnostics::default_engine`).
- The `sysmedic-daemon` crate is renamed `sysmedic-fix-helper` to match what
  it actually is; typed errors (`FixError`/`JournalError`/`HistoryError`)
  replace stringly errors; systemd durations with day/week units parse; the
  Flatpak unused-runtime check matches refs exactly.

### Added
- **Optional LLM deep explanations** — `sysmedic explain <id> --deep` asks Claude
  for a context-aware explanation on top of the offline knowledge base. Strictly
  opt-in via `ANTHROPIC_API_KEY` (model overridable with `SYSMEDIC_LLM_MODEL`);
  it sends only the finding id and its evidence, and falls back silently to the
  offline answer on any error. Implemented over the raw Messages API behind an
  injectable HTTP transport, so request-building and response-parsing are
  unit-tested without a network.
- **Packaging** — `.deb` build script (verified), plus Flatpak, AppImage and
  Snap manifests under `packaging/`.
- **Release CI** — a tag-triggered workflow builds the `.deb` and attaches it to
  the GitHub release.
- Project `INSTALL.md`, a GitHub Pages website page under `docs/site/`, and this
  changelog.

## [0.1.0] — M1–M5

The full doctor's visit: **checkup → diagnose → explain → prescribe → follow-up.**

### Added
- **Engine & CLI (M1)** — weighted 0–100 health score; 16 collectors (CPU, memory,
  disks, thermal, processes, services, packages, boot, logs, network, security,
  battery, snap, flatpak, SMART, ports); 27 diagnostic rules with stable ids;
  bilingual (en/ar) offline knowledge base; `checkup` (text/json/markdown/html),
  `checks`, `explain`.
- **Desktop app (M2)** — GTK4/libadwaita GUI (MVVM), automatic dark/light, Arabic
  and English, dashboard with score hero and per-category bars, findings list
  with the five-question explanation pane, checkup on a worker thread.
- **Safe fixes (M3)** — preview → apply → undo with a transaction journal; six
  fixes (apt clean, journal vacuum, autoremove kernels, snap retain, flatpak
  remove unused, enable ufw); privileged `sysmedic-fix-helper` authorized through
  pkexec/polkit — the app never runs as root; the helper accepts a fix id only
  and rebuilds the plan, so nothing can be injected.
- **Advanced tools (M4)** — disk analyzer with a squarified treemap (GUI) and a
  CLI breakdown; SMART disk-health diagnostics; security audit of exposed ports,
  SSH password/root login and firewall; `sysmedic network`.
- **Follow-up (M5)** — scheduled checkups via systemd user timers; desktop
  notifications with alert thresholds; append-only health-score history with a
  GUI trend strip; PDF export via a headless browser (HTML fallback).

[Unreleased]: https://github.com/abosalehg-ui/SysMedic/compare/v0.2.1...HEAD
[0.2.1]: https://github.com/abosalehg-ui/SysMedic/compare/v0.2.0...v0.2.1
[0.2.0]: https://github.com/abosalehg-ui/SysMedic/releases/tag/v0.2.0
[0.1.0]: https://github.com/abosalehg-ui/SysMedic/releases/tag/v0.1.0
