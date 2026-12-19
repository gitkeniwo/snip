# `snip`: a terminal snippet manager

<img width="948" height="669" alt="image" src="https://github.com/user-attachments/assets/607f8ff2-c229-465c-866a-ebe21818626b" />

<p align="center">

[![Crates.io](https://img.shields.io/crates/v/sniplab?color=2E8B57&label=crates.io)](https://crates.io/crates/sniplab)
[![Downloads](https://img.shields.io/crates/d/sniplab?color=2E8B57&label=downloads)](https://crates.io/crates/sniplab)
[![License](https://img.shields.io/crates/l/sniplab?color=800020)](LICENSE)
[![MSRV](https://img.shields.io/crates/msrv/sniplab?color=E57324)](https://github.com/gitkeniwo/snip/blob/main/Cargo.toml)
[![CI](https://img.shields.io/github/actions/workflow/status/gitkeniwo/snip/ci.yml?branch=main&label=CI)](https://github.com/gitkeniwo/snip/actions)

</p>

<p align="center">

[![Homebrew](https://img.shields.io/badge/homebrew-tap-F28E2B)](https://github.com/gitkeniwo/homebrew-snip)
[![Copr](https://copr.fedorainfracloud.org/coprs/gitkeniwo/snip/package/sniplab/status_image/last_build.png)](https://copr.fedorainfracloud.org/coprs/gitkeniwo/snip/package/sniplab/)
[![OBS](https://img.shields.io/badge/obs-home%3Agitkeniwo-73BA25)](https://build.opensuse.org/package/show/home:gitkeniwo/sniplab)
[![AUR](https://img.shields.io/aur/version/sniplab-bin?color=1793D1&label=aur)](https://aur.archlinux.org/packages/sniplab-bin)
[![Scoop](https://img.shields.io/badge/dynamic/json?url=https%3A%2F%2Fraw.githubusercontent.com%2Fgitkeniwo%2Fscoop-snip%2Fmain%2Fbucket%2Fsnip.json&query=%24.version&label=scoop&prefix=v&color=FF69B4)](https://github.com/gitkeniwo/scoop-snip)
[![Gentoo](https://img.shields.io/badge/gentoo-overlay-8A7BBF)](https://github.com/gitkeniwo/gentoo-snip-overlay)
[![Nix](https://img.shields.io/badge/nix-flake-7EBAE4)](https://github.com/gitkeniwo/snip#nix)
[![Cachix](https://img.shields.io/badge/cachix-snip-lightgrey)](https://app.cachix.org/cache/snip)
[![Platform](https://img.shields.io/badge/platform-Linux%20%7C%20macOS%20%7C%20Windows-lightgrey)](https://github.com/gitkeniwo/snip#installation)

</p>

`snip` is a terminal replacement for the macOS app SnippetsLab: 
save your snippets as plain files, version them with Git, 
and let AI agents read and write the snippet library for you through packaged agent skills.
Code, notes, and metadata in `snip` are ordinary text you can freely grep, diff, edit in any editor, and put
under Git. 

Runs on Linux, macOS, and Windows.

- [Installation](#installation) · [Quick start](#quick-start) · [What it does](#what-it-does)
- [Terminal browser](#terminal-browser) · [Agent-friendly operations](#agent-friendly-operations)
- [AI agent skills](#ai-agent-skills) · [Configuration](#configuration)
- [Files are the database](#files-are-the-database) · [Preview and editing](#preview-and-editing)
- [SnippetsLab migration](#snippetslab-migration) · [Git backup and deletion](#git-backup-and-deletion)
- [Share as a gist](#share-as-a-gist) · [Follow remote files](#follow-remote-files)
- [Manual pages](#manual-pages) · [Shell completion](#shell-completion)
- [Development](#development) · [License](#license)

## Installation

Every route installs one command, `snip`. The crate and the Linux
distribution packages are named `sniplab`; Homebrew and Scoop use `snip`.
Linux packages cover x86_64 and arm64.

| System | Quick start |
|---|---|
| [macOS, Linux (no `sudo`)](#install-script) | `curl -fsSL https://github.com/gitkeniwo/snip/releases/latest/download/install.sh \| sh` |
| [Homebrew](#macos--linux-homebrew) | `brew install gitkeniwo/snip/snip` |
| [Debian, Ubuntu, Mint, Kali](#debian--ubuntu--mint--kali) | add the OBS repository, then `sudo apt install sniplab` |
| [Fedora, RHEL, Rocky, Alma](#fedora--enterprise-linux) | `sudo dnf copr enable gitkeniwo/snip`, then `sudo dnf install sniplab` |
| [openSUSE Tumbleweed, Leap](#opensuse) | add the OBS repository, then `sudo zypper install sniplab` |
| [Arch, Manjaro, EndeavourOS](#arch-linux) | `yay -S sniplab-bin` |
| [Gentoo](#gentoo) | `sudo emerge --ask app-misc/sniplab-bin` from the snip overlay |
| [Nix, NixOS](#nix) | `nix profile install github:gitkeniwo/snip` |
| [Windows](#windows-scoop) | `scoop bucket add snip https://github.com/gitkeniwo/scoop-snip`, then `scoop install snip` |
| [Rust toolchain](#cargo) | `cargo binstall sniplab` |

Homebrew, Nix, Gentoo, and the repository-built deb and rpm packages install
the manual pages and shell completions, so `man snip` and tab completion work
right away. The AUR packages and the standalone release `.deb` / `.rpm` carry
the manual pages only. Everywhere else both are opt-in, through
`snip man install` and `snip completion`.

### Install script

```bash
curl -fsSL https://github.com/gitkeniwo/snip/releases/latest/download/install.sh | sh
```

The script installs `snip` to `~/.local/bin` without `sudo`.
Re-run it to **upgrade**, or pass `--uninstall` to **remove** the binary:

```bash
curl -fsSL https://github.com/gitkeniwo/snip/releases/latest/download/install.sh | sh -s -- --uninstall
```

Manual pages and shell completions are not installed by the script; see
[Manual pages](#manual-pages) and [Shell completion](#shell-completion).

### macOS / Linux (Homebrew)

```bash
brew install gitkeniwo/snip/snip
```

### Cargo

Prebuilt binary via [cargo-binstall](https://github.com/cargo-bins/cargo-binstall), no compilation:

```bash
cargo binstall sniplab
```

Or build from crates.io (Rust 1.89 or newer):

```bash
cargo install sniplab
```

### Debian / Ubuntu / Mint / Kali

Each release is compiled on the target distribution by the
[Open Build Service](https://build.opensuse.org/package/show/home:gitkeniwo/sniplab)
(OBS), so `apt` installs a prebuilt `snip` without a Rust toolchain on your
machine, and `apt upgrade` picks up new releases.

Pick `REPO` from the table (derivatives use their Debian or Ubuntu base), then
paste the block below it:

| Distribution | `REPO` |
|---|---|
| Ubuntu 26.04 LTS | `xUbuntu_26.04` |
| Ubuntu 24.04 LTS, Linux Mint 22.x, Pop!_OS 24.04, Zorin OS 18, elementary OS 8 | `xUbuntu_24.04` |
| Ubuntu 22.04 LTS, Linux Mint 21.x, Pop!_OS 22.04, Zorin OS 17 | `xUbuntu_22.04` |
| Debian 13 (trixie), LMDE 7 | `Debian_13` |
| Debian testing (forky), Kali Linux | `Debian_Testing` |
| Debian unstable (sid) | `Debian_Unstable` |

```bash
REPO=xUbuntu_24.04    # from the table above
BASE=https://download.opensuse.org/repositories/home:/gitkeniwo/$REPO

sudo install -d /etc/apt/keyrings
curl -fsSL "$BASE/Release.key" |
  sudo gpg --dearmor -o /etc/apt/keyrings/home_gitkeniwo.gpg
echo "deb [signed-by=/etc/apt/keyrings/home_gitkeniwo.gpg] $BASE/ /" |
  sudo tee /etc/apt/sources.list.d/home_gitkeniwo.list
sudo apt update
sudo apt install sniplab
```

Each repository carries both amd64 and arm64, and `apt` picks the right one, so
the block above is the same on either architecture.

On a distribution missing from the table, such as Debian 12 or a non-LTS Ubuntu,
install the standalone `.deb` from a release instead (see [Notes](#notes)):

```bash
curl -fLO https://github.com/gitkeniwo/snip/releases/latest/download/snip-x86_64-unknown-linux-gnu.deb
sudo apt install ./snip-x86_64-unknown-linux-gnu.deb
```

On arm64, swap `x86_64` for `aarch64`.

### Fedora / Enterprise Linux

Each release is compiled on Fedora's build machines by
[Copr](https://copr.fedorainfracloud.org/coprs/gitkeniwo/snip/), so `dnf`
installs a prebuilt `snip` without a Rust toolchain on your machine, and
`dnf upgrade` picks up new releases:

```bash
sudo dnf copr enable gitkeniwo/snip
sudo dnf install sniplab
```

This covers the currently supported Fedora releases and the Enterprise Linux 9
and 10 families (RHEL, Rocky Linux, AlmaLinux, Oracle Linux, and CentOS Stream)
on both x86_64 and arm64. On Enterprise Linux, `dnf copr enable` ships in
`dnf-plugins-core`, so install that first if the subcommand is missing:

```bash
sudo dnf install dnf-plugins-core
```

Or grab the standalone `.rpm` from a release. Its glibc 2.35 floor rules out
Enterprise Linux 9 (glibc 2.34), so use Copr there; Fedora and the Enterprise
Linux 10 family are fine:

```bash
curl -fLO https://github.com/gitkeniwo/snip/releases/latest/download/snip-x86_64-unknown-linux-gnu.rpm
sudo dnf install ./snip-x86_64-unknown-linux-gnu.rpm
```

On arm64, swap `x86_64` for `aarch64`.

### openSUSE

Built natively for each release on the
[Open Build Service](https://build.opensuse.org/package/show/home:gitkeniwo/sniplab),
so `zypper` installs a prebuilt `snip` and `zypper up` picks up new releases.

Pick `REPO` from the table, then paste the block below it:

| System | `REPO` |
|---|---|
| Tumbleweed, Slowroll (x86_64) | `openSUSE_Tumbleweed` |
| Tumbleweed (aarch64) | `openSUSE_Factory_ARM` |
| Leap 16.0 (x86_64, aarch64) | `16.0` |

```bash
REPO=openSUSE_Tumbleweed    # from the table above

sudo zypper addrepo https://download.opensuse.org/repositories/home:gitkeniwo/$REPO/home:gitkeniwo.repo
sudo zypper --gpg-auto-import-keys refresh
sudo zypper install sniplab
```

Tumbleweed is split by architecture because its aarch64 packages build against
openSUSE Factory ARM, a separate upstream project. Leap serves both from one
repository.

### Arch Linux

From the AUR. The prebuilt `sniplab-bin` installs the release binary without
compiling:

```bash
yay -S sniplab-bin
```

`paru -S sniplab-bin` works too. If you prefer to build from source, install
`sniplab` instead:

```bash
yay -S sniplab
```

Or clone `https://aur.archlinux.org/sniplab.git` and run
`makepkg -si`. Both packages provide `snip`, so they conflict with each
other.

### Gentoo

From the standalone [snip overlay](https://github.com/gitkeniwo/gentoo-snip-overlay).
The prebuilt `app-misc/sniplab-bin` package installs the static musl release
binary without compiling:

```bash
sudo eselect repository add snip git https://github.com/gitkeniwo/gentoo-snip-overlay.git
sudo emaint sync -r snip
sudo emerge --ask app-misc/sniplab-bin
```

Needs `app-eselect/eselect-repository` (or add the overlay path by hand under
`/etc/portage/repos.conf`). The package starts with testing keywords, so a
stable profile must first accept `app-misc/sniplab-bin ~amd64` or
`app-misc/sniplab-bin ~arm64` under `/etc/portage/package.accept_keywords`.
Those are the only supported architectures for now.

### Nix

Needs the `nix-command` and `flakes` experimental features. Linux and Apple
silicon; nixpkgs no longer supports Intel macOS.

```bash
nix profile install github:gitkeniwo/snip
```

The first run asks whether to trust the project's Cachix substituter; accept it
to download a prebuilt binary instead of compiling on your machine.

Append a tag to pin a release: `github:gitkeniwo/snip/vX.Y.Z`. Or run it without
installing:

```bash
nix run github:gitkeniwo/snip -- list
```

On NixOS, install it declaratively instead: add the flake input, then apply the
overlay in a module:

```nix
inputs.snip = {
  url = "github:gitkeniwo/snip";
  inputs.nixpkgs.follows = "nixpkgs";
};

nixpkgs.overlays = [ inputs.snip.overlays.default ];
environment.systemPackages = [ pkgs.sniplab ];
```

Manual pages and shell completions ship with the package, so `man snip` works
without `snip man install`.

### Windows (Scoop)

```bash
scoop bucket add snip https://github.com/gitkeniwo/scoop-snip
scoop install snip
```

`scoop update snip` picks up new releases. x86_64 only for now.

### Manual download

Binaries and packages are on the
[latest release](https://github.com/gitkeniwo/snip/releases/latest):

| Platform | Asset |
|---|---|
| macOS (Apple Silicon) | `snip-aarch64-apple-darwin.tar.gz` |
| macOS (Intel) | `snip-x86_64-apple-darwin.tar.gz` |
| Linux x86_64 (GNU) | `snip-x86_64-unknown-linux-gnu.tar.gz`, `.deb`, `.rpm` |
| Linux arm64 (GNU) | `snip-aarch64-unknown-linux-gnu.tar.gz`, `.deb`, `.rpm` |
| Linux x86_64 (musl, static) | `snip-x86_64-unknown-linux-musl.tar.gz` |
| Linux arm64 (musl, static) | `snip-aarch64-unknown-linux-musl.tar.gz` |
| Windows x86_64 | `snip-x86_64-pc-windows-msvc.zip` |

```bash
curl -L https://github.com/gitkeniwo/snip/releases/latest/download/snip-aarch64-apple-darwin.tar.gz | tar xz
install -m 755 snip /usr/local/bin/snip
```

The Unix archives also carry `man/`; see [Manual pages](#manual-pages).

### From source

```bash
git clone https://github.com/gitkeniwo/snip.git
cd snip
cargo install --path .
```

For a smaller binary without the terminal browser, add `--no-default-features`.

### Notes

GNU Linux archives and the release `.deb` / `.rpm` packages are built on Ubuntu
22.04 and need glibc 2.35 or newer. The static musl archives have no glibc
version floor; the install script uses them on Linux. Upgrading a downloaded
`.deb` / `.rpm` means downloading the newer file again.

The distribution repositories are not affected by either requirement: Copr, the
Open Build Service, and the AUR source package all compile against the release
you install on, and both Copr and OBS cover x86_64 and arm64.

Release history is in [CHANGELOG.md](CHANGELOG.md).

## Quick start

Install `snip`, then run it in an interactive terminal and answer the setup
questions. It creates a library (or connects an existing one) and can make it
your default:

```bash
snip
```

For scripts and remote shells, use the non-interactive path instead:

```bash
snip init ./Main.sniplib --name Main
snip config set default-library ./Main.sniplib

printf 'echo hello\n' | snip create \
  --title "Hello" \
  --folder Scripts/Shell \
  --tag demo \
  --language bash \
  --content-file -

snip list
snip list --sort modified          # modified | created | title
snip search hello
snip Hello                         # shorthand for `snip preview Hello`
snip preview Hello --pager         # options need the explicit form
snip open Hello                    # open its directory in your GUI editor
```

`snip <selector>` is exactly `snip preview <selector>`. Quote selectors that
contain spaces, and use `snip preview` for a title that matches a subcommand
name.

Then open the terminal browser:

```bash
snip tui                              # or plain `snip` in an interactive terminal
snip --library ./Main.sniplib tui
```

When `--library` is omitted, `SNIP_LIBRARY` is checked next, then the nearest
`snip.toml` walking up from the current directory, and finally `default_library`
in the user config. Commands run inside a library never jump to the global
default.

## What it does

- **Plain-file library.** One directory per snippet, holding fragments, notes, a
  README, and a TOML manifest. [FORMAT.md](FORMAT.md) specifies it normatively.
- **CLI for everything.** Create, list, search, show, edit, move, tag, trash,
  restore, import, and repair, with `--output json` or `jsonl` on every command
  that returns records.
- **Terminal browser.** Three-pane TUI with syntax highlighting, live reload,
  and mouse support.
- **Concurrency-safe writes.** Library lock, atomic writes, and `--if-hash`
  fingerprint checks so a writer cannot overwrite a version it never read.
- **Structure-aware search.** Regex, field filters (title, tag, README,
  content, note), and context lines.
- **SnippetsLab import.** Preserves UUIDs, hierarchy, tags, flags, timestamps,
  content, and notes.
- **Optional Git backup.** Commit, push, and fetch scoped to the library, with
  an interactive console in the TUI.
- **Subscriptions.** Let a snippet follow a text file on GitHub or any
  `https://` URL, with a diff before you update, from the CLI or the TUI.
- **Agent skill.** [`skills/snip`](skills/snip/SKILL.md) packages the CLI
  contract for coding agents.

## Terminal browser

Three panes: the library on the left, snippets in the middle, a preview on the
right. `S` hides the library pane on a narrow terminal until the TUI restarts.
A file watcher picks up changes made outside the browser.

The left pane holds the scopes you can be in (`All snippets`, `Uncategorized`,
`Trash`), then `Filters`, then the folder and tag trees. Moving the cursor onto
a scope applies it, `Trash` included. Deleted snippets open in the snippet pane
and preview normally, so you can read one before restoring it with `u` or
purging it with `x`. `Published`, under `Filters`, is a toggle that narrows
whatever you are already looking at; press `Enter` or click to apply it.

`/` filters the list as you type and highlights matches; the active query
shows as the last breadcrumb segment. `Enter` or `Esc` stops typing and keeps
the filter; a second `Esc` clears it.

| Key | |
|---|---|
| `?` | the full key map |
| `:` / `Ctrl-P` | command palette |
| `/` | search |
| `S` | show or hide the library pane |
| `Tab`, `h`/`l` | switch pane; back out or drill in |
| `j`/`k`, `g`/`G` | move; first/last |
| `n`, `e`, `d` | create, edit in `$EDITOR`, move to trash |
| `y` | copy content |
| `A` | toggle light/dark for this session |
| `Ctrl-g`, `Ctrl-s`, `Ctrl-f` | Git console, gist panel, subscriptions |

Bindings can be changed per mode in `keys.toml`. Run `snip keys list` to see
the effective map, `snip keys path` to locate the file, or `snip keys export`
to write the full default map as a starting point; `snip keys check` validates
it. The file syntax is in `snip man show keys.5`.

`?` opens a cheatsheet for the context that was active when help opened. Use
`/` to filter it, `a` to switch between that context and all modes, and `s` to
sort by key or action. The generated [key reference](docs/keys.md) lists every
mode, inherited binding, and fixed input.

Keys mirror the CLI where they can: `r` on a folder is `snip folder rename`.
The mouse works as expected: click to focus, double-click to
drill in, scroll the pane under the cursor, drag across the preview to copy.

### Command palette

`:` or `Ctrl-P` opens a fuzzy-matched list of every command, each spelled out
(`Folder: Rename`, `Snippet: Rename`, `Git: Commit`) and runnable regardless of
which pane has focus. Commands that cannot run right now stay visible, greyed
out with the reason; the rest show their key binding.

### Appearance

On macOS the TUI follows the system light/dark setting and updates while it
runs; Linux uses `GTK_THEME` or `COLORFGBG` when available. Override it for a
terminal whose background differs from the system:

```bash
SNIP_TUI_THEME=light snip     # or: snip config set tui-theme light
```

`SNIP_TUI_THEME` also accepts a theme name, which pins that theme for the run
(see [Themes](#themes)).

While the TUI is running, `A` toggles light/dark for this session only, for
example when you reach the host over SSH from a phone in dark mode. It takes
precedence over `SNIP_TUI_THEME`; if the variable pinned a name, the first press
drops the pin and loads your configured `light_theme` or `dark_theme`. **Clear
Appearance Override** in the command palette goes back to normal resolution.
Neither writes to `config.toml`.

### Themes

Open the command palette and run **Change Color Theme** to preview every theme
for the current light or dark appearance; `Esc` restores the previous theme and
`Enter` saves the choice. The same slots can be set from the command line:

```bash
snip theme use dark-nord                  # writes to the theme's own slot
snip theme list                           # every installed name
snip theme show dark-nord                 # the resolved colors
```

`snip theme use` saves to the theme's own slot unless `--appearance light|dark`
forces another. Theme *names* go in the `tui-light-theme`/`tui-dark-theme` slots
(see [Configuration](#configuration)); `tui-theme` only picks `auto|light|dark`.

User themes live in the directory printed by `snip theme path` (normally
`~/.config/snip/themes`). See [docs/themes.md](docs/themes.md) for the complete
format, inheritance, validation, and base16 role mapping; `snip theme import
SCHEME.yaml` converts a base16 or base24 scheme into an editable local theme.

Language badges are plain ASCII (`[rs]`, `[py]`, `[sh]`, `[md]`) so they render
in any font. The rounded caps on the top and bottom bars need a Nerd Font or
another Powerline-patched font. Without one, use square bars instead:

```bash
snip --simplified-ui                          # this run only
snip config set tui-simplified-ui true        # save it
snip --simplified-ui=false                    # Powerline bars for one run
```

**Toggle Simplified UI** in the command palette switches and saves it while the
TUI is open. Only the bar caps change; borders, arrows, and stars stay.

## Agent-friendly operations

Every command that returns records takes `--output json` or `jsonl`. Use UUIDs or citations from that output for
deterministic operations; titles are accepted only when they identify exactly one
snippet.

```bash
snip --output json list
snip --output json list --folder Scripts        # includes Scripts/Shell
snip --output json list --folder Scripts --no-subfolders
snip --output json search terraform
snip --output json show 428ac138

# Regex, context lines, and field filters
snip --output json search 'kubectl (apply|rollout)' --regex
snip --output json search rollout --context 2      # surrounding lines
snip --output json search deploy --field title --field tag --limit 10

# Token-efficient reads: locate, outline, then read only what you need
snip --output json search terraform --brief -m 20  # one row per snippet, no content
snip --output json show 428ac138 --outline         # fragments with bytes/lines, no text
snip cat 428ac138 --fragment 2 --lines 10:40       # a slice; truncation notes go to stderr
snip --output json show 428ac138 --max-bytes 4000  # budgeted, cut on line boundaries
snip edit 428ac138 --title New --if-hash a26fb40ed738e6be  # 16-char prefix is enough
snip edit 428ac138 --fragment 2 --lines 10:40 --content-file part.txt \
  --if-hash a26fb40ed738e6be --brief               # replace just those lines; no echo

# Content, notes, and READMEs take an inline value or a file (- is stdin)
snip edit 428ac138 --content 'replacement content' --if-hash a26fb40ed738e6be
snip edit 428ac138 --content-file - --if-hash a26fb40ed738e6be <<'EOF'
replacement content
EOF
```

With `--output json`, the `--brief`, `--outline`, and `--max-bytes` shapes are
compact one-line JSON.

`search` results carry the snippet's `fingerprint`, so a metadata change can go
straight to `--if-hash` without a separate `show`. Commands that would open an
editor fail with a usage error when stdout is not a terminal, so scripts never
block on an editor that cannot appear.

Structured stdout is kept separate from errors. Exit codes are stable:

| Code | Meaning |
|---:|---|
| 0 | success |
| 1 | I/O or internal failure |
| 2 | invalid CLI usage |
| 3 | missing or ambiguous selector |
| 4 | lock or fingerprint conflict |
| 5 | invalid library data |

## AI agent skills

[`skills/snip`](skills/snip/SKILL.md) packages all of the above into a skill any
agent can load: vocabulary, selectors, JSON payload shapes, and the `--if-hash`
workflow. The skill names the snip version it was written for, and an agent
that sees a different `snip --version` re-fetches the matching one. Symlinking
from a checkout keeps it current as the CLI evolves.

```bash
mkdir -p ~/.agents/skills && ln -s "$PWD/skills/snip" ~/.agents/skills/snip
```

`~/.agents/skills/` is the vendor-neutral location. Support for it is still
uneven, so also link it into the directory your agent actually reads:
`~/.claude/skills/` (Claude Code), `~/.codex/skills/` (Codex),
`~/.opencode/skills/` (opencode), `~/.omp/skills/` (oh-my-pi). One pass covers
whichever of them exist:

```bash
for dir in ~/.agents ~/.claude ~/.codex ~/.opencode ~/.omp; do
  [ -d "$dir" ] || continue
  mkdir -p "$dir/skills"
  ln -sfn "$PWD/skills/snip" "$dir/skills/snip"
done
```

Or hand the job to the agent itself:

```text
Run `snip --version`, then install the snip agent skill from
https://github.com/gitkeniwo/snip/tree/v<that version>/skills/snip
(the release tag, so the skill matches the flags this binary has).

Fetch that directory (SKILL.md plus everything under references/) and put it at
~/.agents/skills/snip if you read that location, otherwise your own skills
directory. If the snip repository is already cloned locally, symlink its
skills/snip instead of copying, so the skill tracks the CLI. Then tell me the
path you used and confirm `snip --version` runs.
```

Once loaded, the agent works the library directly:

```text
Save the fish function we just wrote to snip under Shell/Fish, tag it fish and
clipboard, and add a note explaining why the pbcopy fallback is there.

My fish config drifted from the copy in snip. Diff ~/.config/fish/config.fish
against that snippet and update whichever is stale, keeping the note intact.

Run brew bundle dump, compare it with the Brewfile snippet in snip, and commit
the update to the library's Git repo if anything changed.
```

The skill assumes `snip` is on `PATH` and a library is reachable. See
[`skills/README.md`](skills/README.md) for project-scoped installs, the Claude
Agent SDK, and runtimes that take a system prompt instead of skill files.

## Configuration

The config lives at `$XDG_CONFIG_HOME/snip/config.toml`, or
`~/.config/snip/config.toml` when `XDG_CONFIG_HOME` is unset.

```bash
snip config init --library /path/to/Main.sniplib
snip config show
snip config path
```

Supported values can be changed without editing TOML by hand:

```bash
snip config set default-library /path/to/Main.sniplib
snip config set output json
snip config set color auto
snip config set preview-render ansi
snip config set preview-pager false
snip config set editor 'nvim -f'
snip config set editor-cwd snippet
snip config set pager 'less -R'
snip config set default-language rust
snip config set default-folder Agents/Generated
snip config set default-tags 'ai,generated'
snip config set tui-theme auto
snip config set tui-light-theme light-default
snip config set tui-dark-theme dark-default
snip config set tui-sort modified
snip config set tui-density compact
snip config set tui-line-numbers false
snip config set tui-simplified-ui true
snip config set tui-copy-path-style escape
snip config set gui-editor zed
snip config set git-auto-commit-interval 15
snip config set git-auto-push true
snip config set git-auto-pull true
snip config set git-backup-on-quit true
snip config set subscribe.update check
snip config unset default-folder
```

The complete schema is:

```toml
schema_version = 1
default_library = "/path/to/Main.sniplib"
output = "human"             # human | json | jsonl
color = "auto"               # auto | always | never
preview_render = "ansi"      # ansi | plain | html
preview_pager = false
editor = "nvim -f"
editor_cwd = "inherit"       # inherit | library | folder | snippet | fragment
gui_editor = "zed"
# vscode_cmd = "code"        # deprecated alias retained through 0.x
pager = "less -R"
default_language = "text"
default_folder = ""
default_tags = ["personal"]

[tui]
theme = "auto"             # auto | light | dark
light_theme = "light-default"
dark_theme = "dark-default"
sort = "modified"          # modified | created | title
density = "comfortable"    # comfortable | compact
line_numbers = true        # preview gutter; toggled with `N`
simplified_ui = false      # square bar caps; no Powerline font required
copy_path_style = "quote"  # quote | escape | raw; shell quoting for the `p` copy

[git]
auto_commit_interval = 0   # minutes; 0 disables automatic Git operations
auto_push = false          # push unpushed commits in the background
auto_pull = false          # pull once when the TUI starts
backup_on_quit = false     # commit and push when the TUI quits

[subscribe]
update = "check"           # manual | check | apply; for `subscribe sync` and TUI start
```

`SNIP_TUI_THEME` overrides `[tui].theme` (see [Appearance](#appearance)).
Config values are defaults only; explicit CLI options override them. Unknown
TOML fields are preserved when `snip config set` or `unset` rewrites the file,
so future settings can coexist.

In the TUI, `y` copies the fragment content, `Y` copies a citation (`937caecb`, or
`937caecb#2` with a fragment open) that `snip show` and `snip cat` resolve, and
`p` copies a path: the fragment's file when one is open, otherwise the snippet
directory. `p` quotes paths containing spaces or shell characters according to
`tui.copy_path_style`; the palette's `Copy: Managed Path (raw)` skips the
quoting once. `snip path` output is never quoted.

`SNIP_CLIPBOARD=system|osc52|auto` controls where copies go (default `auto`).
Over SSH, `auto` prefers the OSC 52 terminal escape so text lands on the client
machine's clipboard instead of the host's; this applies to every TUI copy and
to `snip gist url --copy`. `system` forces the local system
clipboard, and `osc52` forces the escape sequence; both fail hard when their
method is unavailable instead of falling back.

`editor_cwd` controls the working directory of terminal editors opened by both
the CLI and TUI:

| Value | Editor working directory |
| --- | --- |
| `inherit` | The directory from which snip was started (default) |
| `library` | The `.sniplib` root |
| `folder` | The folder containing the snippet package |
| `snippet` | The snippet package containing `snippet.toml` |
| `fragment` | The fragment or note directory; README and metadata use the snippet package |

Snippet packages are replaced by renaming their whole directory when changes
are saved. If another process may write concurrently while the editor is open,
prefer the more stable `folder` or `library` values over `snippet` and
`fragment`. On Windows, the child working directory can participate in lookup
of a bare editor executable name; use an absolute `editor` path when opening
libraries from untrusted sources. Editor commands containing a relative path
such as `./tools/editor` are resolved before the child working directory is
changed.

## Files are the database

```text
Main.sniplib/
├── snip.toml
├── tags.toml
├── snippets/
│   └── Dotfiles/
│       └── Brewfile--a5792745/
│           ├── snippet.toml
│           ├── README.md
│           ├── fragments/001-Brewfile
│           ├── notes/001.md
│           └── attachments/
├── trash/
├── .snip/
└── .gitignore
```

The path below `snippets/` *is* the folder hierarchy, and a directory is a
snippet if it contains `snippet.toml`. Directory names are descriptive only, so
you can move or rename them by hand; the UUID in the manifest is the stable
identity. Nothing under `.snip/` is user data, and deleting it while snip is not
running never loses anything.

Library data travels with the library through Git; machine state and your
preferences do not:

| Where | What | Scope | In Git |
|---|---|---|---|
| `Main.sniplib/snip.toml`, `tags.toml` | library identity (UUID, name, schema) and the tag registry | one library | yes |
| `Main.sniplib/snippets/`, `trash/` | every snippet and every soft-deleted one | one library | yes |
| `Main.sniplib/.snip/` | library lock, in-flight transactions, reserved cache | one library, one machine | no |
| `~/.config/snip/config.toml` | your preferences: default library, editor, pager, colors, theme, Git automation | all libraries, one machine | no (it lives outside the library) |

Because `snip.toml` travels, a library keeps its UUID on every machine.
Because `config.toml` does not, a second machine needs its own
`snip config set default-library` after a clone.

Files edited by hand are picked up on the next scan. CLI writes take the library
lock and stage each change as a transaction, so `snip doctor --repair` can
finish or roll back one that was interrupted.

[FORMAT.md](FORMAT.md) specifies the format normatively, so another tool can
read and write a library without going through snip.

## Preview and editing

```bash
snip preview ID --render ansi
snip preview ID --render plain
snip preview ID --render html > preview.html
snip preview ID --pager
```

`snip edit ID` copies the first fragment to a temporary file and opens the
configured `editor`, then `$VISUAL`, then `$EDITOR`, then `vi`. It checks the
original fingerprint before committing the result. Additional editor targets are
available with `--fragment`, `--note-editor`, `--readme-editor`, and
`--metadata-editor`.

## SnippetsLab migration

The source library is opened read-only. Import is staged, validated, and only
then renamed to the requested destination.

```bash
snip import snippetslab \
  /path/to/main.snippetslablibrary \
  --into ./Main.sniplib \
  --dry-run

snip import snippetslab \
  /path/to/main.snippetslablibrary \
  --into ./Main.sniplib
```

The importer preserves snippet and fragment UUIDs, hierarchy, tags, flags,
timestamps, content, notes, and original lexer names. Attachments are counted
in the report but not imported.

## Git backup and deletion

Git is optional. `snip git status` reports the branch, upstream, ahead/behind
counts, uncommitted changes, conflicts, and last commit for the library. File
counts and commits are scoped to the library when it lives inside a larger
repository.

```bash
snip init Main.sniplib --git
snip --library Main.sniplib git init
snip --library Main.sniplib git commit
snip --library Main.sniplib git commit -m "before refactoring"
snip --library Main.sniplib git backup
snip --library Main.sniplib git push
snip --library Main.sniplib git fetch
snip --library Main.sniplib git pull
```

```bash
snip git clone <remote> [path] [--gh] [--set-default]
```

`snip init --git` only applies at creation time; `snip git init` turns an
existing library into a repository and does nothing if it already is one.
`commit` stages and commits only library content. `backup` commits when the
library is dirty and pushes whenever the branch is ahead of its upstream, so it
also pushes earlier local commits and is safe to repeat. `push` retries only
the push step. `fetch` refreshes and prunes remote-tracking refs without
changing the worktree. `pull` fetches and merges the upstream branch; pass
`--ff-only` to reject a diverged history instead of creating a merge commit.
If a merge conflicts, snip aborts it and leaves the library at its pre-pull
state. `clone` restores a library (see below).

Git subcommands and background automation never prompt: credentials come from
Git or, for `clone --gh`, the GitHub CLI, and an authentication failure exits
immediately.

In the TUI, `Ctrl-g` opens the Git console: `b` backs up, `c` commits, `p`
pushes, `f` fetches remote status in the background, and `C` enters a custom
message. `l` pulls from the upstream in the background. Automation is editable
there too: `i` sets the commit interval, `u` toggles automatic push, `U`
toggles a one-time pull on TUI startup, `o` toggles backup on quit, and `a`
pauses automation for the current session. In a library that is not yet a
repository, `i` initializes it.

Automatic behavior is off by default. Set `git-auto-commit-interval` to make the
TUI create a local commit when the library is dirty and the last commit is at
least that many minutes old. Set `git-auto-push` to push ahead commits in a
background worker on the same interval. Automatic work skips conflicts, detached
HEADs, in-progress Git operations, open modals, and a library lock held by
another snip process. Set `git-auto-pull` to fetch and merge once when the TUI
starts; a repository that is dirty or cannot be pulled is skipped silently.

snip never switches branches or resolves conflicts. If a pull cannot merge
cleanly, reconcile it with Git in the library directory.

### Restoring a library on another machine

A backed-up library is restored by cloning it and pointing snip at it
(`default-library` lives in your config, not in the library):

```bash
gh repo clone OWNER/Main.sniplib ~/Main.sniplib
snip config set default-library ~/Main.sniplib
```

Use `gh repo clone` for a private repository, so credentials stay with `gh`;
`git clone` works for a public one. Nothing else needs restoring: the library
UUID, every snippet, the trash, and the tag registry are all in the repository.

The same restore is available as one command:

```bash
snip git clone OWNER/Main.sniplib --gh --set-default
```

It clones to `~/Main.sniplib` and, with `--set-default`, runs
`snip config set default-library` for you.

Keep that restored library synchronized with later upstream commits by pulling
them into its current branch:

```bash
snip --library ~/Main.sniplib git pull
```

The default merge mode handles both fast-forwards and cleanly diverged snippet
changes. Use `--ff-only` when you require linear history.

`.snip/` is excluded from Git and Git does not record empty directories, so a
clone arrives without it (and without `snippets/` or `trash/` if either was
empty). snip recreates them the first time it opens the library, so there is
nothing to repair by hand.

`snip delete` moves packages into tracked `trash/`. `snip restore` moves them
back. `snip purge ENTRY_ID --yes` deletes permanently; it never prompts, so
`--yes` is required.

## Share as a gist

`snip gist` publishes a snippet to GitHub Gists through the
[GitHub CLI](https://cli.github.com), so snip never handles a token. Install
`gh` and authorize the `gist` scope once:

```bash
gh auth login
gh auth refresh -h github.com -s gist
```

Each fragment becomes one gist file and the README becomes `README.md`, so a
multi-fragment snippet arrives intact. Gists are secret unless you ask for
`--public`.

```bash
snip gist push Brewfile          # publish, and update on later pushes
snip gist url Brewfile --copy    # copy the link
snip gist status Brewfile        # local vs published, no network
snip gist delete Brewfile --yes
```

`push` keeps the same URL for the life of the snippet, so a link you already
shared stays valid, and records the gist in `snippet.toml` so it travels with
the library. It skips the network entirely when nothing has changed. `attach`
adopts a gist you created elsewhere and `detach` forgets one without deleting
it. snip only manages the files it published, so anything you add to the gist
in the browser is left alone.

Visibility is fixed at creation (GitHub cannot turn a secret gist public), so
changing it means publishing a new one with `--new`.

In the TUI, `Ctrl-s` opens the gist panel for the selected snippet: `p`
publishes or updates, `y` copies the link, `o` opens it in a browser, and `a`,
`r`, `d`, `x` link an existing gist, check it still exists, unlink, and delete.
`P` publishes a *public* gist and is offered only before the first publish;
`P`, `d`, and `x` confirm first. Published snippets carry `G✓` in the list and
preview header, or `G+` once you have edited since publishing. Unpublished
snippets carry no marker.

## Follow remote files

`snip subscribe` keeps a fragment up to date with a text file somewhere else,
such as an agent skill on GitHub. The file is stored in your library like any
other, so it is searchable, backed up by Git, and available offline, but its
content is read-only. Paste the link from the browser:

```bash
snip subscribe add https://github.com/o/r/blob/main/skills/audit/SKILL.md --folder Skills
snip subscribe status --check    # ask upstream; writes nothing to your snippets
snip subscribe diff audit        # what would change
snip subscribe pull audit        # update it
snip list --subscribed
```

GitHub pages, raw links, gists (`--file` picks one of several files), and any
other `https://` URL that returns text all work. snip fetches with `curl`, and
uses `gh` for private GitHub repositories if you are logged in. `attach` makes
an existing one-fragment snippet follow a URL, and `detach` turns a subscription
back into an ordinary, editable snippet.

`snip subscribe sync` goes through all subscriptions and follows each one's
update rule:

| Rule | `sync` |
| --- | --- |
| `manual` | leaves it alone |
| `check` (default) | reports that an update is available |
| `apply` | writes the update |

Set the default with `snip config set subscribe.update <rule>`, and override it
with `snip subscribe rule <selector> <rule>`. Use `apply` only for sources you
trust: it writes whatever upstream publishes, without showing it to you.

Local edits are never lost silently. `sync` skips a file you changed, and `pull`
refuses it unless you pass `--force`. If upstream disappears or returns a web
page, your copy stays as it is. Checking does not touch any tracked file, so the
library's Git tree stays clean.

**In the TUI**, `Ctrl-f` opens the subscriptions panel. `n` creates a snippet
from a link and `a` subscribes the selected one; if its text differs from the
source, you see the diff before anything is replaced. `v` shows what an update
would change and `Enter` applies exactly that version. `p` pulls the selected
snippet, `m` switches its rule, `o` and `y` open and copy its link, and `d`
detaches it. `r` checks and `P` pulls all subscriptions.

The TUI also runs `sync` in the background when it starts, after any automatic
Git pull; `i` in the panel switches the default rule, and `manual` turns this
off. While it runs, the `Subscribed` line in the sidebar shows `…`, and `↓2`
afterwards if two updates are waiting. Subscribed snippets carry `S✓` in the
list, `S↓` when an update is available, `S+` after a local edit, and `S!` when
the source has a problem.

**Symlinks.** An update keeps the file's path, so you can link to it from
wherever another tool expects it:

```bash
mkdir -p ~/.claude/skills/audit
ln -s "$(snip path audit --fragment 1)" ~/.claude/skills/audit/SKILL.md
```

Moving or retitling the snippet changes the path and breaks such a link. So do
renaming its folder, `snip organize`, and changing the fragment's language.

**Session-start hook.** To refresh subscriptions whenever a coding agent starts,
run `sync` from its hook. For Claude Code, in `~/.claude/settings.json`:

```json
{
  "hooks": {
    "SessionStart": [
      { "hooks": [{ "type": "command", "command": "snip subscribe sync" }] }
    ]
  }
}
```

`sync` exits 0 when a source fails or the network is down, so it does not
disturb the session. It prints one summary line, plus a line for each
subscription that needs attention.

## Manual pages

Homebrew, Nix, AUR, Gentoo, and the deb and rpm packages install them, so
`man snip` works right away. For `cargo install` or a downloaded archive,
install the pages embedded in the binary:

```bash
snip man path                                # where they will go
snip man install                             # default ~/.local/share/man
sudo snip man install --prefix /usr/local    # system-wide, never implicit
snip man uninstall
```

`snip man install` warns when the destination is missing from your `MANPATH`
and prints the line to add. Uninstalling keeps any page you edited yourself.
`snip man show snip-create` reads a page without installing anything. Section 5
and 7 pages can be selected by stem or explicitly, for example `snip man show
sniplib` and `snip man show config.5`. `snip man generate DIR` exports the pages
below `DIR/man1`, `DIR/man5`, and `DIR/man7`. Windows has no `man`; use `snip
--help`.

## Shell completion

Homebrew, Nix, Gentoo, and the repository deb and rpm packages already install
these. Elsewhere, generate them yourself:

```bash
snip completion zsh > ~/.zfunc/_snip
snip completion fish > ~/.config/fish/completions/snip.fish
```

Bash, Elvish, and PowerShell are also supported.

## Development

Rust 1.89 or newer. Dependencies are pinned in `Cargo.lock`.

```bash
cargo fmt --check
cargo clippy --locked --all-targets --all-features -- -D warnings
cargo test --locked --all-features
cargo test --locked --no-default-features
cargo build --locked --release --all-features
```

Man pages, built-in themes, and the key reference are generated and committed
(`man/`, `assets/themes/`, `docs/keys.md`). Regenerate after changing CLI help,
themes, or key bindings, check that they are current, or preview a page:

```bash
cargo run --locked --all-features --example generate-man
cargo run --locked --all-features --example generate-themes
cargo run --locked --all-features --example generate-keys-doc
cargo run --locked --all-features --example generate-man -- --check
cargo run --locked --all-features --example generate-man -- --preview snip-create
```

`Main.sniplib/` is a scratch library for development, ignored by the repository.
Recreate it any time with `snip init ./Main.sniplib --name Main`.

### CI

| Workflow | |
|---|---|
| `CI` | pushes and PRs: fmt, Clippy on both feature sets, tests on Linux (stable, 1.89 MSRV, `--no-default-features`), macOS arm64, and Windows; checks generated man pages, themes, and key reference, and lints the roff |
| `Nix` | pushes and PRs: builds the flake on Linux (x86_64, arm64) and macOS, checks the installed layout, and verifies the hashes in `nix/package.nix` |
| `Deep tests` | manual: full deterministic suite, importer fixture, watcher regression, coverage |
| `OBS packaging probe` | manual: rebuilds the openSUSE rpm and the Debian source transform the way OBS does, before a release relies on them |
| `Release build` | `v*` tags and manual: builds every platform, then publishes (see below) |

### Releasing

1. Bump `version` in `Cargo.toml` and the "Written for **snip X.Y.Z**" line in
   [`skills/snip/SKILL.md`](skills/snip/SKILL.md) (`tests/skill.rs` checks they
   match), then rerun
   `cargo run --locked --all-features --example generate-man`. The pages embed
   the version, so CI fails without it.
2. Add the release to [CHANGELOG.md](CHANGELOG.md).
3. Commit, then tag `vX.Y.Z` and push the tag.

The tag is the source of truth: the run fails if it disagrees with `Cargo.toml`.
It then attaches the platform archives and a signed `sniplab-X.Y.Z.tar.gz`
source archive to a GitHub release. The AUR package and the Copr SRPM both build
from that source archive; the AUR package also verifies its detached PGP
signature.

Before the first release, configure the following repository secrets and
variable. `PGP_PRIVATE_KEY` must be an ASCII-armored private signing-key export;
keep it and its passphrase out of the repository. `PGP_FINGERPRINT` is a
repository variable (not a secret) containing the uppercase, whitespace-free
primary-key fingerprint used in the AUR `validpgpkeys` field.

| Configuration | Purpose |
|---|---|
| Secret `PGP_PRIVATE_KEY` | ASCII-armored private key used only to sign release source archives |
| Secret `PGP_PASSPHRASE` | Passphrase for that private key |
| Variable `PGP_FINGERPRINT` | Public primary-key fingerprint expected by the release workflow and AUR |

It then updates each downstream package, every one gated on its own secret and
skipped when that secret is absent:

| Target | Secret |
|---|---|
| crates.io | `CARGO_REGISTRY_TOKEN` |
| [homebrew-snip](https://github.com/gitkeniwo/homebrew-snip) | `HOMEBREW_TAP_TOKEN` |
| AUR (`sniplab`) | `AUR_SSH_PRIVATE_KEY` |
| [scoop-snip](https://github.com/gitkeniwo/scoop-snip) | `SCOOP_BUCKET_TOKEN` |
| [gentoo-snip-overlay](https://github.com/gitkeniwo/gentoo-snip-overlay) (`sniplab-bin`) | `GENTOO_OVERLAY_TOKEN` |
| [Copr](https://copr.fedorainfracloud.org/coprs/gitkeniwo/snip/) (`sniplab`) | `COPR_API_CONFIG` |
| [Open Build Service](https://build.opensuse.org/package/show/home:gitkeniwo/sniplab) (`sniplab`) | `OSC_CONFIG` |

Copr builds run in mock without network access, and OBS builds run offline in
their own workers, so the release job vendors the crate dependencies into the
sources it submits to both. `OSC_CONFIG` is a complete `oscrc` for
`https://api.opensuse.org`; the job replaces every file in
`home:gitkeniwo/sniplab` with the freshly rendered spec, `.dsc`, Debian files,
and source archives, and commits only when something changed.

`Release build` can also be dispatched manually from `main` with `obs_only`, to
resubmit the current version to OBS without cutting a GitHub release.

The workflow rewrites only URLs and checksums, so the tap's own `man1`, `man5`,
and `man7` install declarations are maintained in `gitkeniwo/homebrew-snip`.

Re-running a release is safe: the crates.io step skips a version already on the
registry, and the package updates are no-ops when nothing changed.

## License

MIT. See [LICENSE](LICENSE).
