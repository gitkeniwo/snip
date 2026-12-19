# Changelog

All notable changes to this project are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.7.1] - 2026-12-19

### Added

- **Subscriptions.** `snip subscribe add <URL>` creates a snippet that follows a
  text file on GitHub, in a gist, or at any `https://` URL; `attach` does the
  same for an existing snippet. The content is stored and versioned in the
  library but read-only until `detach`. `status` reports the state offline
  (`--check` asks upstream), `diff` shows an update, `pull` applies it, and
  `sync` goes through all subscriptions by their rule (`manual`, `check`, or
  `apply`; set with `rule` or the `subscribe.update` config key). Updates keep
  file paths, so symlinks to a subscribed file stay valid, and never replace
  local edits without `--force`.
- **Subscriptions in the TUI.** Subscribed snippets are tagged `[sub]` in the
  preview, name their source there, and have an `S` badge and a `Subscribed`
  sidebar filter. On a selected one, `u` updates, `c` checks, `D` shows the
  update as a diff, and `o` opens the source. `Ctrl-f` opens a panel that does
  the same for one or all of them, creates snippets from a link, subscribes
  existing ones, and sets what happens on startup, when the update rules are
  followed in the background like `snip subscribe sync`.
- **A `subscribe` theme role**, the colour of subscriptions. Themes without it
  use `accent_alt`.
- **`snip list --subscribed`**, and a `subscribed` field on full `list` rows.

### Changed

- A change made outside the TUI no longer scrolls the preview back to the top.
- `snip edit` refuses the content of a subscribed fragment before opening the
  editor.
- `snip edit --unlock` no longer needs `--force` on a locked snippet. It must be
  the only change in the call; `--unlock` combined with other edits is still a
  `conflict` (exit 4) without `--force`, and `--if-hash` is still enforced.

## [0.7.0] - 2026-12-03

### Added

- **Token-efficient reads for agents.** All opt-in; default output is unchanged.
  `snip search --brief` returns one row per snippet (`{"total", "results"}` in
  JSON) with sizes, a short fingerprint, and matched fragments instead of one row
  per matching line; `snip list --brief` returns compact rows; `snip show
  --outline` and `--max-bytes N` return a budgeted view with `truncated` and
  `omitted_bytes`; `snip cat --lines A:B` and `--max-bytes N` print a slice and
  report truncation on stderr. Cuts land on line boundaries. Brief and budgeted
  show JSON is compact; brief timestamps have whole-second precision and an
  excerpt that repeats the title is omitted.
- **Edit part of a large fragment.** `snip edit --lines A:B` and `snip fragment
  edit --lines A:B` replace only those lines with `--content` /
  `--content-file`, using `cat --lines` ranges; writing back what `cat --lines`
  printed is a no-op, and the write is pinned to the fingerprint it spliced
  into. `--brief` on `create`, `edit`, and `fragment` returns the brief snippet
  entry instead of echoing the whole snippet.
- **`--if-hash` accepts a fingerprint prefix** of at least 16 hex characters (the
  form brief rows print). Shorter or non-hex values are a usage error (exit 2);
  the full 64-character form keeps working.
- **Snippet citations.** A snippet UUID prefix plus `#n` (`937caecb#2`) is now a
  selector: `show` opens the whole snippet and marks the cited fragment
  (`cited_fragment` in JSON), while `cat`, `path`, `open`, and `edit` act on that
  fragment. Combining `#n` with `--fragment` is a usage error, and commands that
  act on a whole snippet reject it. A selector that resolves as written, such as
  a title containing `#`, still wins.
- **`citation` JSON field** on `list`, `show`, and `search` rows (brief and
  budgeted shapes included): the shortest
  UUID prefix, at least 8 digits, unique among live snippets. Text output of
  `list` and `search` shows it too.
- **`copy.citation`** TUI command, bound to `Y`.
- **`tui.copy_path_style`** (`quote`, `escape`, `raw`; default `quote`) quotes
  the path `p` copies when it contains spaces or shell metacharacters, and the
  new palette command `copy.managed-path-raw` copies it unquoted once.
- **`snip doctor` scans the trash.** Each entry under `trash/` is validated
  like a live package — metadata, structure, and semantic fields — and reported
  on its own, so one broken entry no longer hides the rest. Entries that
  `snip trash` skips silently because `trash.toml` or `package/` is missing are
  now reported as errors instead of staying invisible until a restore. The
  report gains a `checked_trash` count.
- **`snip doctor` warns about cross-platform name clashes.** Sibling names that
  differ only in case or only in Unicode composition, Windows device names
  (`CON`, `LPT1`, … with or without an extension), and names ending in a dot or
  space are reported as warnings, following the portability recommendations in
  `FORMAT.md`. They never change `ok`.

### Changed

- **The agent skill is smaller.** `skills/snip/SKILL.md` drops from 21.5 KB to
  under 7 KB; organizing, deleting, backup, sharing, and health procedures moved
  to `skills/snip/references/workflows.md`, and the reading section now teaches
  the locate → outline → read → write workflow.
- **`Y` copies the citation, and `p` copies the directory.** `Y` used to copy
  the full UUID; that is now the palette-only `copy.snippet-id`. With no
  fragment open, `p` copies the snippet directory instead of its `README.md`,
  so the sibling fragments stay visible. Paths with spaces or shell characters
  are quoted by default; set `tui.copy_path_style = "raw"` for the old output.
- **Folder-and-title selectors.** Every command that takes a snippet selector
  now accepts `folder/title`, split at the last slash, the same spelling
  `snip edit --create` files a new snippet under. It is tried only after
  package paths, UUID prefixes, and exact titles, so a title that itself
  contains a slash still resolves as before. A leading `snippets/` is accepted
  too, so a path from `snip path` resolves without its package suffix.
- **Mutation output names what happened.** The human-mode first line reads
  `created:` for `snip create` and for `snip edit --create` when it creates a
  snippet, and `restored:` for `snip restore`, instead of `updated:` for all
  of them. The JSON mutation record itself is unchanged; the one JSON change is
  `snip edit --create` below.

### Fixed

- **`snip edit --create` no longer reports `unchanged:` for a new snippet.**
  Closing the editor without saving still leaves the created snippet in place,
  and the command now says `created:` instead of implying nothing happened. In
  `--json` and `--jsonl` modes this case now emits the usual mutation record
  instead of `{"unchanged": true, "id": ...}`.
- **`snip-query(1)` described ambiguous selectors as conflicts.** They have
  always been `not_found` (exit 3), as `snip(1)` already says.

## [0.6.4] - 2026-09-25

### Added

- **Bare selectors for quick lookup.** `snip <selector>` renders a snippet
  exactly as `snip preview <selector>` does, header included, so a cheatsheet
  is one word away. Preview options still belong on the explicit command, and
  subcommand names take precedence over titles, so a snippet called `list` is
  reached with `snip preview list`. A mistyped subcommand now suggests the
  closest real one instead of failing as a missing snippet.
- **`snip edit --create`.** The external-editor form creates a missing snippet
  and opens it in one step. A selector containing a slash files the new snippet
  under that folder, so `snip edit scratch/notes --create` creates `notes` in
  `scratch`, and repeating the command edits that snippet instead of making a
  second one. `--folder`, `--tag`, and `--language` configure the new snippet;
  `--if-hash` and content-bearing flags are refused because `snip create`
  already covers non-interactive creation.

### Changed

- **Ambiguous selectors list their candidates.** A title shared by several
  snippets now reports each one's package path and folder, and those package
  paths are themselves valid selectors, so the error states how to resolve
  itself. The exit code is unchanged at 3 (`not_found`).
- **`snip cat` announces a truncated snippet.** Reading a multi-fragment
  snippet without `--fragment` still prints fragment 1, and still writes
  nothing but that fragment to standard output; it now notes the fragment count
  on standard error so the rest are no longer silently invisible.

### Fixed

- **Documented exit code for ambiguous selectors.** `snip(1)` and the agent
  skill described an ambiguous selector as a `conflict` (exit 4). It has always
  been `not_found` (exit 3), and the documentation now says so.

## [0.6.3] - 2026-08-23

### Added

- **SSH-aware clipboard copying.** All copy paths (TUI `y`/`Y`/`p`, mouse
  selection, gist URL copies, and CLI `--copy`) now prefer the OSC 52 terminal
  escape over SSH so text lands on the client machine's clipboard instead of
  the host's, falling back to the system clipboard when the terminal does not
  respond. The new `SNIP_CLIPBOARD=system|osc52|auto` environment variable
  forces a strategy; unknown values fall back to `auto`.

### Fixed

- **One-shot CLI copies survive on X11.** `snip gist url --copy` keeps serving
  the X11 clipboard after exiting (printing a notice before it blocks), where
  previously the copied URL died with the process unless a clipboard manager
  was running.

## [0.6.2] - 2026-08-22

### Added

- **Vendor-neutral GUI editor naming.** The `gui_editor` config key and
  `snippet.open-gui` command replace VS Code-specific vocabulary, and the TUI
  palette, help panel, search, and launch status name the configured editor.
  `gui-editor` is supported by `snip config set` and `unset`.

### Changed

- **Preview ownership uses shared snapshots.** The TUI and search index share
  one catalog allocation. Live and trash previews borrow snippets instead of
  copying their content each frame.
- **Preview tabs use four-cell stops.** Fragment, README, and note previews
  expand tabs after syntax highlighting. Wrapping and mouse selections match
  the visible columns. Full-content copy preserves source tabs.

### Deprecated

- The `vscode_cmd` config key and `snippet.open-vscode` command slug remain
  compatible throughout 0.x. Config output and key checks point users to their
  replacements without rewriting existing files.

## [0.6.1] - 2026-08-20

### Added

- **Configurable terminal-editor working directory.** `editor_cwd` can keep the
  inherited directory or launch TUI and CLI external edits from the library,
  containing folder, snippet package, or fragment/note directory. The default
  remains `inherit` for backward compatibility. Package-level directories may
  move during a concurrent save, so `folder` or `library` is recommended for
  concurrent writers. On Windows, use an absolute editor executable path for
  libraries from untrusted sources because bare-name lookup can include the
  selected child working directory.
- **Gentoo overlay.** `app-misc/sniplab-bin` installs the static musl release
  binary, manual pages, and shell completions from a standalone Portage overlay;
  tagged releases update its ebuild and thin Manifest automatically.
- **Open Build Service packages for openSUSE and the apt family.** Tagged
  releases submit vendored, offline-buildable sources to
  `home:gitkeniwo/sniplab`, which compiles `sniplab` natively for openSUSE
  Tumbleweed and Leap 16.0, Ubuntu 22.04/24.04/26.04, and Debian 13, testing,
  and unstable — covering derivatives such as Linux Mint, Pop!_OS, Zorin OS,
  elementary OS, LMDE, and Kali, on both x86_64 and arm64. `zypper` and `apt`
  install a prebuilt `snip` with its manual pages and shell completions, and
  pick up later releases on upgrade. An `OBS packaging probe` workflow rebuilds
  the openSUSE rpm and the Debian source transform the way OBS does, and
  `Release build` accepts an `obs_only` dispatch that resubmits the current
  version without cutting a release.

### Changed

- **The v1 library format reference now matches current behavior.** It documents
  metadata fields, fingerprints, gist payload digests, portable paths, trash,
  and crash recovery, and `snip init` now ignores the complete `.snip/` runtime
  tree.
- **Format checks are safer without making old libraries unreadable.** New writes
  validate timestamps and remote metadata; `snip doctor` reports those mistakes
  in existing libraries while normal reads remain available. Transaction and
  trash recovery reject escaping paths, package scans reject symbolic links in
  unreferenced files, failed writes no longer leave incomplete transactions,
  every gist mutation holds the library lock through its local write, and
  `doctor --repair` holds the lock and removes safe staging debris.
- **Task-oriented manual.** The generated manual is consolidated into 15
  substantive command pages with 16 compatibility stubs, plus four file-format
  pages in section 5 and `snip-agents(7)`. Generated command skeletons are
  enriched with checked prose, examples, cross-references, and command-tree
  coverage validation so a new visible clap command cannot silently lose
  documentation.
- **Section-aware manual management.** `snip man path` now prints the man
  hierarchy root, `snip man generate DIR` writes `man1`, `man5`, and `man7`
  subdirectories, and install, uninstall, packages, and release archives manage
  all three sections. `snip man show` accepts either a short stem or an explicit
  section such as `config.5`.
- **The Windows binary no longer needs a Visual C++ runtime.** MSVC builds link
  the static CRT, so `snip.exe` from the release ZIP and from Scoop runs on a
  clean Windows installation. A shared `dumpbin /dependents` gate fails CI on
  any dynamic VC, MSVC, or UCRT import, both in normal CI and before the release
  archive is assembled. The setting lives in `.cargo/config.toml`, which Cargo
  does not publish to crates.io, so `cargo install sniplab` links as before.

### Fixed

- **`install.sh` installs the native binary under Rosetta 2.** A Rosetta
  terminal on Apple Silicon makes `uname -m` report `x86_64`; the script now
  checks `sysctl.proc_translated` and fetches the `aarch64-apple-darwin` build
  instead of silently installing the slower Intel one.
- **`snip man install` prunes pages the previous version installed.** It
  overwrote the files it was about to write and left the rest behind, so a page
  the manual overhaul dropped stayed in the install root and kept resolving.
  Installing now removes managed files the current version no longer ships,
  along with any directory left empty; a file edited since it was installed no
  longer matches its recorded hash and is kept.

## [0.6.0] - 2026-08-10

### Added

- **Context-first TUI help.** `?` now opens a compact, selectable cheatsheet
  derived from the command registry and effective keymap. `/` filters visible
  and hidden command metadata, `a` switches between the opening context and all
  modes, and `s` changes key/action sorting; wrapped rows and mouse or half-page
  navigation keep every key, action slug, and description visible. The complete
  generated reference is available in `docs/keys.md`.
- **Font-independent TUI bars.** `--simplified-ui` and
  `tui.simplified_ui = true` replace the Powerline-only bar caps with square
  cells while preserving ordinary Unicode symbols. **Toggle Simplified UI** in
  the command palette previews and saves the preference without restarting.
- **Hideable library pane.** `S` toggles the sidebar for the current TUI
  session, giving its width to the list and preview on narrow terminals without
  changing the next session's desktop layout.
- **Usable snippet titles on narrow terminals.** List rows now reserve ten
  display cells for the title before hiding the date, gist, and language
  columns in that order; pinned and locked state markers always remain visible.
- **Session appearance override.** Press `A` in the TUI to toggle light/dark
  without changing config, even when `SNIP_TUI_THEME` is set; **Clear Appearance
  Override** in the command palette restores normal theme resolution.
- **Visible search matches.** While a query is active, the matching text is
  highlighted in every list row — title and excerpt alike — and stays legible on
  the selected row. The active query also appears as the last breadcrumb
  segment (`~ / Scripts / /kubectl`) and tints the top-bar brand, so a filtered
  list can no longer be mistaken for the whole library.
- **User-defined TUI key bindings.** Every bindable action can be overridden by
  mode in `keys.toml`, kept separate from the automatically rewritten
  `config.toml`. The command palette, help pane, bottom bar, and Git/Gist panels
  all show the effective bindings; changed help rows are marked. `snip keys`
  lists or looks up bindings, prints the resolved path, exports an authoritative
  default file, validates conflicts and lockouts, and supports JSON/JSONL output.

### Changed

- **The search field stays open until you leave it.** `Up` and `Down` no longer
  close the query editor and move the list selection; type, then `Enter` to
  accept or `Esc` to dismiss.
- **GitHub and Nord expose their intended accents.** Built-in generation now
  transposes syntax-oriented Base16 slots before UI conversion: GitHub uses its
  blue general accent, Primer-green primary actions, darker green success, and
  purple tag colours, while Nord uses its documented nord8 primary accent. The
  vendored YAML remains unchanged.
- **A blue default light theme.** `light-default` now uses a GitHub Primer-style
  blue palette that matches `dark-default`; the previous teal palette remains
  available as the new `light-teal` built-in.
- **Deliberate bar and chip contrast.** Generated Base16 themes now separate the
  top and bottom bars from the canvas by at least 1.35:1, then move secondary
  pills another 1.5:1 neutral step in the same direction. Secondary action and
  sort labels use the neutral bar
  foreground while primary pills keep their accent colour. Primary pills now
  clear 4.5:1 against the canvas. Future `snip theme import` conversions use the
  refined mapping; already-imported user themes are unchanged. The three
  terminal-surface defaults now use the same surface derivation through curated
  generator sources instead of hand-maintained output colours.
- **Flush screen-corner caps.** Only the four pill caps touching the screen
  corners are squared off, so the bars form clean rectangular edges while
  interior pills keep their rounded shape.
- **The top-bar breadcrumb names the library.** The `~` root of the breadcrumb
  is now the library's display name from `snip.toml` (a stray `.sniplib`
  suffix is dropped), so switching libraries is visible at a glance.
- **Bottom-bar hints read better at a glance.** The left pill now shows
  `j/k nav` instead of arrow glyphs, which some fonts render poorly, and a
  `: cmd` pill for the command palette sits next to `/ search`. Git and `q
  quit` are the first pills to drop as the terminal narrows; the most compact
  layout keeps `j/k / : ?`.
- **Top-bar position pill caps open inward.** In the right-hand cluster each
  sub-pill now opens with a rounded cap facing its own content —
  `(git main ok  ↓ modified ( #1/2]` — instead of the closing cap whose
  rounded edge pointed back into the previous pill; the cluster still ends
  flush at the screen corner.
- **The TUI keyboard is one table.** Every key now resolves through a keymap of
  *(mode, chord) → action* instead of six hand-written dispatch functions, which
  is the groundwork for user-defined bindings. Four keys behave differently:
  `q` in the trash and in the help pane closes the overlay instead of quitting
  the application (matching the Git console, and `ctrl-c` still quits from
  anywhere); `Home` and `End` jump to the first and last item in every pane, not
  only in the trash; `Ctrl-d` and `Ctrl-u` page the trash as they already paged
  the help pane; and modified character chords no longer fall through to their
  plain key (`Alt-s`, for example, no longer cycles the sort order). Everything
  else is unchanged.

## [0.5.5] - 2026-08-07

### Changed

- **The README is a first-class preview item.** Snippet-level prose used to be
  appended below whichever fragment was on screen, under a `── readme ──`
  rule — it read as a tail of that fragment and repeated on every switch.
  It is now the last row of the fragment tree, labelled `README.md`, selected
  and previewed like a fragment. `[` from the first fragment wraps straight to
  it, copy and edit follow the selection, and the row appears only when a
  README exists. It remains a non-fragment on disk: no manifest entry, no id,
  and no change to the fingerprint or to `snip fragment`.

## [0.5.4] - 2026-08-07

### Added

- **Standalone install script.** `curl -fsSL
  https://github.com/gitkeniwo/snip/releases/latest/download/install.sh | sh`
  installs `snip` to `~/.local/bin` without `sudo`, on macOS and Linux. Re-run
  it to upgrade and pass `--uninstall` to remove the binary. It verifies the
  download against the published checksums, refuses to downgrade, and leaves an
  installation owned by Homebrew, apt, dnf, nix, or cargo untouched. Manual
  pages and shell completions stay opt-in through `snip man install` and
  `snip completion`.
- **Static musl Linux binaries.** `snip-x86_64-unknown-linux-musl.tar.gz` and
  `snip-aarch64-unknown-linux-musl.tar.gz` are statically linked and have no
  glibc version floor, so they run on Alpine and on distributions older than the
  GNU archives support. The install script uses them on Linux, and
  `cargo binstall sniplab` picks them up on musl hosts.
- **Published checksums.** Every release now carries a `SHA256SUMS` file
  covering all of its assets, plus a detached OpenPGP signature in
  `SHA256SUMS.asc`.

### Changed

- **Lower glibc requirement.** The GNU Linux archives and the `.deb` / `.rpm`
  packages are built on Ubuntu 22.04 and need glibc 2.35 rather than 2.39, so
  Ubuntu 22.04, Debian 12, and their derivatives are supported again.

## [0.5.3] - 2026-08-04

### Added

- `snip git pull [--ff-only]` fetches and merges the configured upstream,
  aborting conflicts without leaving merge markers in the library.
- `git-auto-pull` optionally pulls once in the background when the TUI starts;
  `Ctrl-g l` pulls manually and `Ctrl-g U` toggles the startup behavior.

## [0.5.2] - 2026-08-03

### Added

- **One-command library restore.** `snip git clone` restores a library through
  non-interactive `git clone` or `gh repo clone`, validates it, and can record
  it as the default with `--set-default`.

### Changed

- **Cached preview rendering.** Wrapped preview layouts and styled span runs are reused to reduce repeated allocation and rendering work.

### Fixed

- **Grapheme-safe preview layout.** Preview measurement, truncation, and wrapping now keep Unicode grapheme clusters intact.
- **Cloned libraries open without manual repair.** Missing `snippets/`,
  `trash/`, and `.snip/` runtime directories are recreated automatically, so a
  clone no longer fails with `library is missing directory`.

## [0.5.1] - 2026-08-03

### Added

- **Fragment editing in the terminal browser.** In-place fragment operations in the preview pane: add (`n.add`), rename (`n.rename`), reorder (`n.reorder`), and remove (`n.remove`), matching the CLI's `snip fragment` commands.
- **Fragment grab interaction.** Interactive grab-and-move for reordering fragments directly within a snippet in the TUI.

### Fixed

- **Viewport offset clamping on list refresh and sidebar rebuild.** `refresh_visible` no longer selects an out-of-bounds index on short or filtered lists and clamps list viewport offsets to prevent the cursor row from going off-screen while preserving valid offsets during background rescans. `rebuild_sidebar` clamps excess sidebar offsets similarly.

## [0.5.0] - 2026-08-02

### Added

- **Publish a snippet as a gist.** `snip gist` adds `push`, `url`, `status`,
  `attach`, `detach`, `delete`, and `open`, each with exact human output, a
  stable JSON contract, and `--copy` clipboard support. `push` maps a snippet
  to its publishable `(filename, content)` set, creates or updates the gist,
  and skips the network entirely when a BLAKE3 digest shows nothing changed;
  `open` delegates to `gh gist view --web` so the browser launches on every
  platform.
- **Published copies are recorded in the manifest.** Snippet `snippet.toml`
  files gain a `remotes` table remembering where each copy was published —
  host, id, URL, visibility, published files, and the payload digest. `status`
  recomputes the digest with the recorded payload options, so a push with
  `--include-notes` no longer reports a forever-modified snippet.
- **GitHub CLI runs through a hardened process layer.** `gh` is spawned quiet
  and non-interactive with an `SNIP_GH_BIN` override, and its failures are
  classified — missing binary, missing login, or failed request — with the
  HTTP status pulled from stderr so token-scope problems get precise errors
  and hints.
- **Gist panel in the terminal browser.** `Ctrl-S` opens the gist panel for
  the selected snippet, `P` publishes a public gist, and the list and preview
  draw a gist badge. A published filter in the sidebar toggles to show only
  snippets that have a remote.
- **Regrouped sidebar and trash panes.** The sidebar reads as three groups —
  scopes, filters, then the folder and tag trees — and navigation no longer
  fires row actions: the published toggle waits for Enter or a click instead
  of toggling as the cursor passes over it. The trash view opens in the list
  and preview panes instead of covering them with a popup.
- The preview metadata line now shows created and modified dates, and marker
  separators appear only between markers that are present.
- Confirm modals repeat their confirm and cancel keys inside the box, so a
  modal centred on a tall terminal can never appear with no visible way out.

### Changed

- The README gains shields badges for releases and the install channels, with
  the crates.io downloads badge pinned to the current version.
- The agent skill documents gist publishing, including that `gh` needs the
  `gist` scope and that publishing is public and irreversible.

### Fixed

- Compact TUI rows reserved space for the gist badge but never drew it,
  leaving a phantom gap; they now render it ahead of the date with the date
  column kept aligned.
- An unconditional marker separator left an orphan dot on snippets that were
  neither pinned nor locked; separators are now emitted only between present
  markers.

## [0.4.1] - 2026-08-01

### Added

- **Base16 theme import and a wider built-in set.** `snip theme import` turns
  local base16/base24 scheme files (or stdin) into validated, editable themes,
  and the curated built-ins now cover 28 light and dark palettes.
- **`sniplab-bin` AUR package.** Arch users can install the release binary
  without compiling (`yay -S sniplab-bin`). The release pipeline now maintains
  both the source `sniplab` and prebuilt `sniplab-bin` PKGBUILDs; the two
  conflict so only one is installed at a time.
- **Fedora Copr builds.** Every release is submitted as a source-built SRPM to
  the `gitkeniwo/snip` Copr project, so Fedora and Enterprise Linux 10 users can
  `dnf copr enable gitkeniwo/snip && dnf install sniplab` and let `dnf upgrade`
  pick up new releases. Dependencies are vendored into the SRPM because Copr
  builds run in mock without network access; the step is skipped when
  `COPR_API_CONFIG` is unset.

### Changed

- The portable Unix release archives now also carry `LICENSE` and `README.md`,
  so a packaged install can install the license text and docs.

### Fixed

- Theme validation warnings no longer pin a message over the bottom bar
  indefinitely. Warnings were re-emitted on every auto tick and surfaced on
  startup; they are now shown only when the theme actually changes, and the
  `computed-foreground` finding — an automatic black/white fallback that is
  never actionable at runtime — is downgraded to a Note-level result that
  cannot pin a warning at all.

## [0.4.0] - 2026-08-01

### Added

- **Expandable fragment tree.** A snippet with several fragments renders as
  a selectable tree in the preview instead of a flat tab strip: `=` expands
  it, `-` collapses it, clicking a row jumps to that fragment, and the tree
  stays reachable from the command palette as a registered command.
- **Readable text on every surface.** Foregrounds that miss the WCAG 4.5
  body-text floor against their actual background now fall back, at render
  time, to the most legible colour the theme has. This covers the bottom-bar
  shortcut pills, the top-bar context pill, position pill and breadcrumbs,
  the retained selection in an unfocused pane, and selected fragment-tree
  rows — several built-ins previously drew such text at 1.0:1.

### Changed

- **Generated themes clear stricter contrast floors.** `muted`, `bar_fg`,
  `tag`, `accent`, `accent_alt`, `warning`, `error`, and `success` now blend
  toward black or white until they reach 4.5:1 on their background, `rule`
  needs 3.0:1, and `border` 2.5:1. All fifteen base16 built-ins were
  regenerated.
- **`snip theme check` verifies the pairs the UI actually renders.**
  `foreground-contrast` and `selection-contrast` stay 4.5:1 failures;
  `role-legibility` is now a 4.5:1 warning; `graphic-legibility` covers
  `rule` and `border`; and `computed-foreground` warns when a theme's
  surfaces would force the black/white fallback.

## [0.3.2] - 2026-07-31

### Added

- **Selectable TUI color themes.** Seventeen built-in light and dark themes,
  editable themes under the user config directory, `snip theme` inspection and
  switching commands, `tui-light-theme` / `tui-dark-theme` config keys, and a
  command-palette picker with live full-UI and syntax-highlighting preview.

## [0.3.1] - 2026-07-31

### Added

- Interactive first-run setup for `snip` and `snip init`, plus actionable hints
  when a library cannot be resolved.
- **Nix flake support.** NixOS users can install `pkgs.sniplab` through the
  supplied overlay, other Nix users can use `nix profile install`, and
  `nix run github:gitkeniwo/snip` runs the `snip` binary. The package includes
  shell completions and all manual pages, which are available without
  `snip man install`. A nixpkgs-ready package definition is included under
  `nix/package.nix`.

### Fixed

- The terminal browser's shortcut pills now use the primary color when the
  trash view is active, matching the rest of its visual state.

### Security

- Release source archives for the AUR are now detached-signed and the PKGBUILD
  verifies that signature before building.

## [0.3.0] - 2026-07-30

### Added

- **Manual pages.** One section 1 page per command, generated from the clap
  command tree and committed under `man/`. The Homebrew, `.deb`, `.rpm`, and AUR
  packages install them, so `man snip` and `man snip-create` work after any
  packaged install. CI fails when the checked-in pages drift from the CLI and
  lints their roff, so the pages cannot quietly fall behind `--help`.
- **`snip man`**, for the installations no package manager owns — `cargo install`
  or a downloaded archive. The pages are embedded in the binary, so nothing is
  regenerated on your machine: `snip man path`, `snip man install`,
  `snip man uninstall`, `snip man show [PAGE]`, and `snip man generate DIR`.
  Installs are user-level (`$XDG_DATA_HOME/man/man1`, otherwise
  `~/.local/share/man/man1`) unless `--prefix` says otherwise, and snip never
  invokes `sudo` itself. Installing warns when the destination is missing from
  your `MANPATH`, which is the usual reason a freshly installed page cannot be
  found.
- `snip man install` refuses to overwrite a page it did not write, and
  `snip man uninstall` removes only files whose contents still match its own
  manifest. A page you edited by hand, or one owned by a package manager, is
  reported and left in place.
- **Debian/Ubuntu and Fedora/Enterprise Linux packages.** Every release now
  attaches `.deb` and `.rpm` artifacts next to the portable archives.
- **AUR package** `sniplab`, which builds from the release source rather than
  repackaging the Ubuntu-built binary.
- **Scoop bucket** for Windows: add `gitkeniwo/scoop-snip`, then
  `scoop install snip`.
- `cargo binstall sniplab` metadata, so the prebuilt binary can be installed
  without compiling it.

### Changed

- The Unix release archives now contain `snip` plus a `man/` directory; they
  held only the executable before. The executable is still at the archive root,
  so `cargo binstall` and the Homebrew formula are unaffected, but a script that
  unpacks an archive into a shared directory now receives `man/` as well.

## [0.2.1] - 2026-07-29

### Added

- `snip git init` makes an existing library a Git repository. Previously only
  `snip init --git` could do it, at creation time, so a library created without
  that flag had no supported way back — while the terminal browser could do it
  from the Git console. Idempotent: it reports `created: false` and succeeds on
  a library that is already a repository, and creates no commit.
- `tui-line-numbers` config key. The preview gutter was the one display
  preference that could not be persisted; toggling it with `N` now saves, the
  same way density does. Defaults to on, and configs written before the key
  existed keep that behaviour.

### Fixed

- `App::new` no longer reads the on-disk `state.toml`. Loading it in a
  constructor meant every test inherited whatever the developer's own recent
  commands happened to be, so two palette tests passed or failed depending on
  the machine. The real entry point loads it explicitly instead.
- The help overlay documents `i` in the Git console as initializing a
  repository as well as setting the automatic interval — the key does both
  depending on whether the library is a repo, but only one meaning was listed.

### Documentation

- The agent skill's main page covers `snip git`, `snip info`, and `snip init`,
  and says which commands it deliberately leaves to the reference.
- Corrected the claim that the TUI suspends the terminal for manual Git
  operations; that changed in 0.2.0.

## [0.2.0] - 2026-07-29

First release published to [crates.io](https://crates.io/crates/sniplab). The
crate is named `sniplab`; the binary it installs is still `snip`.

### Added

- **Command palette.** Press `:` or `Ctrl-P` in the terminal browser to search
  every command by name, keyword, or category and run it from one list. Every
  keybinding is now a registered command, so keys and the palette share a single
  execution path.
- Git commands are grouped as palette entries (`Git: Commit`, `Git: Push`,
  `Git: Pull`, …) alongside the existing `Ctrl-G` console, which still works.
- Commands that cannot run right now stay visible and explain why when selected
  (for example `not a Git repository`, `git not found in PATH`) instead of
  silently doing nothing.
- Recently used commands are ranked first, and that history is persisted to
  `~/.config/snip/state.toml` (up to 20 entries) so the ordering survives a
  restart. A missing, corrupt, or newer-schema state file degrades silently.
- The palette shows a position indicator when matches exceed the visible rows.
- `cargo install sniplab` as an installation route.

### Changed

- Manual Git actions run on a background thread and no longer suspend the
  terminal, so the UI stays responsive during a slow push or pull.
- Picker modals (language, folder) rank with `nucleo-matcher` using an explicit
  tier order — exact alias/label match, then exact file-extension match, then
  prefix, then fuzzy — and cache their filtered results. Picker results now
  resolve languages consistently with the CLI.
- The terminal browser's input routing, git panel, preview panel, and modal
  components were each split into focused submodules.

### Fixed

- Language pickers no longer resolve short aliases to the wrong language
  (`java`, `rs`, `c`, `cs`, `r`, `sh`, `m`, `v` all now match what the CLI
  resolves them to).
- The palette no longer overdraws its border or the bottom bar on short
  terminals; visible rows are measured from the popup's actual inner frame.
- Changing the palette query resets the selection, so Enter can no longer run a
  command left over from a previous query.

## [0.1.0] - 2026-07-28

Initial release, distributed as prebuilt binaries and through the
`gitkeniwo/snip` Homebrew tap.

### Added

- **Filesystem-native library.** Snippets, fragments, folders, tags, and
  metadata are stored as ordinary text files that can be grepped, diffed,
  edited by any tool, and tracked in Git. The layout is documented in
  `FORMAT.md`.
- **CLI.** Create, read, update, move, and delete snippets and fragments;
  manage folders and tags; query and list; run `doctor`; generate shell
  completions. Every command speaks JSON, snippets are addressed by UUID, and
  writes are guarded by a content fingerprint so concurrent writers cannot
  clobber each other.
- **Terminal browser.** Sidebar, snippet list, and syntax-highlighted preview,
  with modals for creating and editing, text selection with drag-to-copy,
  digit-key jumps, paragraph navigation, a help overlay, a trash view, and
  configurable themes and compact rows.
- **Git integration.** Status and log parsing, an interactive sync console
  (`Ctrl-G`), auto-commit on an interval, and auto-push.
- **Search.** Regex support, context lines, and field filters.
- **SnippetsLab import**, reading the SnippetsLab library format directly.
- Editor and VS Code handoff from the browser, and clipboard copy of a
  snippet's content or its managed path.
- An agent skill under `skills/snip/` describing the CLI and data model.
- CI, deep-test, and release-build workflows covering Linux, macOS, and Windows.

[0.7.1]: https://github.com/gitkeniwo/snip/compare/v0.7.0...v0.7.1
[0.7.0]: https://github.com/gitkeniwo/snip/compare/v0.6.4...v0.7.0
[0.6.4]: https://github.com/gitkeniwo/snip/compare/v0.6.3...v0.6.4
[0.6.3]: https://github.com/gitkeniwo/snip/compare/v0.6.2...v0.6.3
[0.6.2]: https://github.com/gitkeniwo/snip/compare/v0.6.1...v0.6.2
[0.6.1]: https://github.com/gitkeniwo/snip/compare/v0.6.0...v0.6.1
[0.6.0]: https://github.com/gitkeniwo/snip/compare/v0.5.5...v0.6.0
[0.5.5]: https://github.com/gitkeniwo/snip/compare/v0.5.4...v0.5.5
[0.5.4]: https://github.com/gitkeniwo/snip/compare/v0.5.3...v0.5.4
[0.5.3]: https://github.com/gitkeniwo/snip/compare/v0.5.2...v0.5.3
[0.5.2]: https://github.com/gitkeniwo/snip/compare/v0.5.1...v0.5.2
[0.5.1]: https://github.com/gitkeniwo/snip/compare/v0.5.0...v0.5.1
[0.5.0]: https://github.com/gitkeniwo/snip/compare/v0.4.1...v0.5.0
[0.4.1]: https://github.com/gitkeniwo/snip/compare/v0.4.0...v0.4.1
[0.4.0]: https://github.com/gitkeniwo/snip/compare/v0.3.2...v0.4.0
[0.3.2]: https://github.com/gitkeniwo/snip/compare/v0.3.1...v0.3.2
[0.3.1]: https://github.com/gitkeniwo/snip/compare/v0.3.0...v0.3.1
[0.3.0]: https://github.com/gitkeniwo/snip/compare/v0.2.1...v0.3.0
[0.2.1]: https://github.com/gitkeniwo/snip/compare/v0.2.0...v0.2.1
[0.2.0]: https://github.com/gitkeniwo/snip/compare/v0.1.0...v0.2.0
[0.1.0]: https://github.com/gitkeniwo/snip/releases/tag/v0.1.0
