# SearchUp

[![CI](https://github.com/okko627722-OK/searchup/actions/workflows/ci.yml/badge.svg)](https://github.com/okko627722-OK/searchup/actions/workflows/ci.yml)
[![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)](LICENSE)
[![Platform: Linux](https://img.shields.io/badge/Platform-Linux%20(GTK4%20%2B%20TUI)-informational)](#install-on-ubuntu--debian)
[![Built with Rust](https://img.shields.io/badge/Made%20with-Rust-dea584.svg)](Cargo.toml)

**SearchUp** is a fast, local-first desktop and terminal launcher for Linux built with **Rust**, **GTK4**, and **SQLite FTS5**. Launch applications, search filenames and full document contents, run instant math & unit conversions, jump to `@pin` shortcuts, and use interactive terminal search—all from one lightweight binary. Optional web search and AI queries stay completely off unless you explicitly invoke them.

---

## Highlights

- **Local-First Full-Text & Trigram Search** — Indexes filenames (SQLite FTS5 trigram) and document text (`.txt`, `.md`, source code, `.docx`, `.odt`, and `.pdf` excerpts) across your folders with sleeping, event-driven `inotify` updates off the UI thread.
- **Instant Desktop Launcher (GTK4)** — Warm background activation, 5 built-in color themes (**Aurora**, **Graphite**, **Glacier**, **Evergreen**, **Orchid**), adjustable window opacity (`70%–100%`), resizable window memory, and live file/image previews.
- **Interactive Terminal UI & Scriptable CLI** — Run `searchup` or `searchup --tui` directly in any terminal with mouse support, scope switching, scrollable text previews, and `searchup find` with clickable OSC-8 terminal hyperlinks (or clean TSV when piped).
- **Quick Pins (`@alias`)** — Pin up to 8 frequently used apps, files, or folders (`Ctrl+D`) and jump straight to them by typing `@work`, `@notes`, etc.
- **Built-in Calculator & Unit Converter** — Evaluate math expressions (`(5 + 3) * 12`, `2^10`, `sqrt(144)`) and convert length, mass, volume, temperature, speed, and time (`72 F in C`, `5 mi to km`).
- **Native Desktop Integration** — Reversible global shortcut management on **GNOME** (detects conflicts and restores previous input-source bindings on removal), `KGlobalAccel` integration on **KDE Plasma** (`Meta+Space`), D-Bus activation, and Bash/Zsh completions.
- **Explicit, Keyring-Backed Web & AI** — Optional **Search Web** (Brave Search) and **Ask AI** (ChatGPT OAuth plan sign-in, Claude API, Gemini API). Credentials are stored exclusively in the desktop Secret Service keyring (`libsecret`)—never in plaintext config files.

---

## Install on Ubuntu / Debian

### Option 1: Snap Store *(Ubuntu & Snap-enabled distros)*

```sh
sudo snap install searchup --classic
```

*(Or install a built `.snap` artifact from GitHub Actions locally with `sudo snap install --classic --dangerous ./searchup_1.0.1_amd64.snap`—see [snap/STORE_REQUEST.md](snap/STORE_REQUEST.md) for Snap Store publishing details.)*

### Option 2: Native `.deb` Package

Download the `.deb` package from [**Releases**](https://github.com/okko627722-OK/searchup/releases) (64-bit `amd64`) and install it with `apt`:

```sh
# If upgrading an existing installation, stop the running service first:
searchup --quit

sudo apt install ./searchup_1.0.1-7_amd64.deb
```

Open **SearchUp** from your application menu or trigger it from anywhere using the global shortcut:

| Desktop Environment | Global Shortcut Setup |
| --- | --- |
| **KDE Plasma** *(Wayland & X11)* | **Meta+Space** opens SearchUp out of the box—even when closed. To customize or clear it, open **SearchUp Settings → General → Configure…**, select **Open Search** in Plasma’s Shortcuts settings, and apply. |
| **GNOME** *(Wayland & X11)* | Open **SearchUp Settings → General** and choose **Use Super+Space** or **Custom…**. SearchUp warns before replacing an input-source shortcut and automatically restores your previous binding if you remove SearchUp’s shortcut. |
| **Other Desktops** *(Sway, Hyprland, XFCE, Cinnamon, etc.)* | Bind `searchup --search` in your desktop or compositor’s keybinding configuration. |

Verify the installed version at any time:

```sh
searchup --version
```

---

## Using the Graphical Launcher

Open the launcher via your global shortcut, **Open Search** in Settings, or `searchup --search`. Closing the launcher or Settings leaves the lightweight background service ready for instant activation; enable **Start at login** to keep it ready after sign-in, or click **Quit SearchUp** in Settings (`searchup --quit`) to stop the background process.

### Example Queries

| Query | Action |
| --- | --- |
| `firefox` | Launch an installed desktop application |
| `budget` | Search filenames and indexed document contents |
| `kind:pdf budget` | Filter results by type (`app`, `file`, `folder`, `document`, `pdf`, `image`, `audio`, `video`, `action`) |
| `~/Downloads` | Open a direct filesystem path |
| `@work` | Open a saved Quick Pin immediately |
| `(5 + 3) * 12` | Calculate an expression (press **Enter** to copy) |
| `72 F in C` or `5 mi to km` | Convert units (press **Enter** to copy) |

### Keyboard Shortcuts (Launcher)

| Shortcut | Action |
| --- | --- |
| `↑` / `↓` | Move selection through results |
| `Enter` | Launch app, open file/URL, or copy calculation/AI answer |
| `Ctrl+Enter` | Reveal the selected file in your file manager |
| `Ctrl+Space` | Toggle the side preview pane (document text & scaled image preview) |
| `Ctrl+1` – `Ctrl+4` | Switch scopes (**All**, **Apps**, **Files**, **Actions**) |
| `Ctrl+D` | Pin or edit the Quick Pin (`@alias`) for the selected app, file, or folder |
| `Ctrl+Shift+Enter` | Submit the current query to your configured AI provider (**Ask AI**) |
| `F1` | Open SearchUp Help |
| `Esc` | Close the preview pane, or hide the launcher |

---

## Terminal Search & CLI

SearchUp includes a zero-dependency raw-mode terminal UI (`--tui`) and a script-friendly CLI (`find`) that query the same local index without starting a graphical window.

```sh
# Launch interactive terminal search
searchup
searchup --tui

# Start interactive terminal search pre-filled with a query
searchup budget report

# Print tab-separated results for scripts, fzf, or pipes
searchup find 'kind:pdf budget'
```

- **Interactive controls:** Use `↑ / ↓` or mouse scroll/click to select, `Tab` to cycle scopes (**All**, **Apps**, **Files**, **Actions**), `Enter` to preview text files in-terminal (or launch apps/media), `Ctrl+O` to open in your default desktop app, `F1` for Help, `F2` for Settings, and `Esc` to go back or exit.
- **Smart suggestions:** Type `kind:` to browse available type filters or `@` to autocomplete your Quick Pins.
- **Clickable hyperlinks:** When writing directly to a capable terminal, `searchup find` emits OSC-8 clickable file links; when piped or redirected, it outputs clean plain-text TSV (`<Kind>\t<Target>`).
- **Launcher integration:** Toggle **Run in Terminal** under **Settings → General** to display a quick terminal button inside the graphical launcher header.
- **Shell completion:** The `.deb` package installs completions for both **Bash** (`/usr/share/bash-completion/completions/searchup`) and **Zsh** (`/usr/share/zsh/vendor-completions/_searchup`).

---

## Optional Web Search & AI

Local search never touches the network. Web and AI requests happen **only** when you explicitly click **Search Web** or **Ask AI** (`Ctrl+Shift+Enter`).

| Feature / Provider | Authentication | Notes |
| --- | --- | --- |
| **Brave Search** | API key in Settings | Renders web hits in a dedicated section below local results |
| **ChatGPT** | **Continue with ChatGPT** (OAuth 2.0 + PKCE) | Uses eligible ChatGPT plan usage; tokens verified via OIDC & JWKS |
| **Claude** | Anthropic Console API key | Direct HTTPS call to Anthropic Messages API |
| **Gemini** | Google AI Studio API key | Direct HTTPS call to Gemini `generateContent` API |

All provider keys and OAuth tokens are stored in your desktop keyring via `libsecret-1` (`org.searchup.SearchUp.Credential`).

---

## Indexing, Storage & Privacy

- **Default indexed folders:** `Desktop`, `Documents`, `Downloads`, `Pictures`, `Music`, and `Videos` (resolved from `XDG_*_DIR` in `user-dirs.dirs`, customizable in **Settings → Indexed folders**).
- **Skipped entries:** Hidden files/folders (dotfiles), symlinks, and high-churn directories (`node_modules`, `__pycache__`, `venv`, `snap`).
- **Supported document text:** Plain text & common source files (up to 64 KiB per file), `.docx`, `.odt`, and text-based `.pdf` excerpts (first 8 pages via `pdftotext` with strict timeouts).
- **Local paths & permissions:**
  - Settings: `${XDG_CONFIG_HOME:-~/.config}/searchup/config.json` (`0700` dir / `0600` file)
  - FTS5 Index: `${XDG_CACHE_HOME:-~/.cache}/searchup/index-v2.sqlite3` (`0700` dir / `0600` file)
  - GNOME shortcut backup state: `${XDG_STATE_HOME:-~/.local/state}/searchup/bindings.json`

### Uninstalling

```sh
searchup --quit
searchup --uninstall
sudo apt remove searchup

# Optional: remove local configuration and cached search index
rm -rf "${XDG_CONFIG_HOME:-$HOME/.config}/searchup" \
       "${XDG_CACHE_HOME:-$HOME/.cache}/searchup" \
       "${XDG_STATE_HOME:-$HOME/.local/state}/searchup"
```

---

## Build from Source

### Prerequisites (Ubuntu / Debian)

- **Rust 1.89+** via [rustup](https://rustup.rs/) (`edition = "2024"`)
- Build dependencies: `pkg-config`, `libgtk-4-dev` (GTK 4.12+), `libsqlite3-dev` (SQLite 3.34+ with FTS5 & trigram)
- Optional runtime packages: `libsecret-1-0` (keyring storage), `poppler-utils` (`pdftotext` PDF indexing), `dpkg-dev` (for `.deb` packaging)

```sh
sudo apt install build-essential pkg-config libgtk-4-dev libsqlite3-dev libsecret-1-0 poppler-utils dpkg-dev
```

### Compile & Run

```sh
cargo build --release --locked
./launch --settings
```

To add a source build to your desktop app menu (and remove it later):

```sh
./setup            # installs per-user .desktop and D-Bus service entries
./setup --remove   # removes desktop integration, autostart, and GNOME shortcut
```

### Build a `.deb` Package

```sh
RUSTFLAGS="--remap-path-prefix=$HOME=~ --remap-path-prefix=${CARGO_HOME:-$HOME/.cargo}=/cargo" \
  cargo build --release --locked

./packaging/build-deb.sh
# Output written to dist/searchup_<version>_<arch>.deb
```

---

## Testing & Contributing

Contributions, bug reports, and feature ideas are welcome! Feel free to **fork** the repository, create a feature branch, and open a Pull Request against `main` (all PRs require review and passing CI checks before merging).

```sh
# Run all unit tests (desktop + core)
cargo test --locked

# Run core library tests (config, query parser/calculator, SQLite FTS5 indexer) without GTK4
cargo test --locked --no-default-features

# Run formatting and Clippy lints
cargo fmt --all -- --check
cargo clippy --locked --all-targets -- -D warnings
```

See [CONTRIBUTING.md](CONTRIBUTING.md) for development workflow guidelines and [IMPLEMENTATION.md](IMPLEMENTATION.md) for architectural notes.

---

## License

Released under the [MIT License](LICENSE).
