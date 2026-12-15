<div align="center">

# Sakana Code · Linux

**Unofficial Linux repack of the Sakana Code desktop app — rebuilt on Tauri 2, Rust, and the open-source `sakanacode-core`.**

[![Platform](https://img.shields.io/badge/platform-Linux%20x86__64-1f6feb?style=flat-square&logo=linux&logoColor=white)](#supported-distributions)
[![UI](https://img.shields.io/badge/UI-Tauri%202-24c8db?style=flat-square)](https://tauri.app/)
[![Core](https://img.shields.io/badge/core-sakanacode--core%200.2.1-dea584?style=flat-square&logo=rust&logoColor=white)](https://crates.io/crates/sakanacode-core)
[![License](https://img.shields.io/badge/license-Apache--2.0-3fb950?style=flat-square)](LICENSE)
[![Build](https://img.shields.io/badge/packages-deb%20%C2%B7%20rpm%20%C2%B7%20tar.gz-8957e5?style=flat-square)](#packages)

**Languages:** **English** · [繁體中文](README.zh-TW.md) · [日本語](README.ja.md)

</div>

> [!NOTE]
> This is a community-made, **unofficial** Linux build. It is not affiliated with,
> sponsored by, or endorsed by the original publisher. No upstream logos or brand
> artwork are used in this document.

---

## Table of Contents

- [Why this exists](#why-this-exists)
- [How it works](#how-it-works)
- [Features](#features)
- [Supported distributions & packages](#supported-distributions--packages)
- [Installation](#installation)
- [Providers & configuration](#providers--configuration)
- [UI plugins](#ui-plugins)
- [Linux sandbox](#linux-sandbox)
- [Manually reconstructed / added functionality](#manually-reconstructed--added-functionality)
- [Differences from the macOS build](#differences-from-the-macos-build)
- [Limitations](#limitations)
- [Building from source](#building-from-source)
- [Packaging with GitHub Actions](#packaging-with-github-actions)
- [Privacy](#privacy)
- [Repository layout](#repository-layout)
- [License](#license)

---

## Why this exists

The desktop application ships for macOS as a **Tauri 2** app (Rust backend + WebKit
webview), but the Linux desktop build is not published. The public upstream
repository provides `sakanacode-core` and the `sakana` CLI; the desktop wrapper
itself is not public.

This project takes the web UI already embedded in the official macOS 0.2.1
bundle, pairs it with a clean-room Linux Tauri backend built on the published
`sakanacode-core 0.2.1` crate, and packages the result for Arch Linux, Debian/Ubuntu,
and Fedora/RHEL.

## How it works

```mermaid
flowchart LR
    subgraph UI["WebView (frontend-dist)"]
        A[Recovered React UI]
        B[UI plugin iframes]
    end

    subgraph BACKEND["src-tauri (Rust)"]
        C[Tauri command layer<br/>71 IPC commands]
        D[Session manager<br/>event bridge]
        E[UI plugin host]
        F[Local file / provider helpers]
    end

    CORE[sakanacode-core 0.2.1<br/>agent loop · tools · sessions · middleware · login · credentials]
    LLM[OpenAI Responses API<br/>Sakana API / Magpie / any compatible gateway]
    DISK[(~/.sakana & session workspaces)]
    SBX[Linux sandbox<br/>Landlock + seccomp + bubblewrap]

    A <-->|Tauri IPC + sakanacode-event| C
    C --> D --> CORE
    C --> E --> B
    C --> F
    CORE --> LLM
    CORE --> DISK
    CORE --> SBX
```

### The short version

1. **Frontend** — the compiled React/Vite UI and its 1,129 assets are recovered from
   the macOS Mach-O binary's embedded asset table and served as a static
   `frontendDist`.
2. **Backend** — a Rust Tauri 2 application implements the IPC surface the frontend
   expects (`send_chat_message`, `session_history`, `refresh_models`, tool module
   commands, middleware parameter commands, local file helpers, UI plugin commands,
   and so on).
3. **Agent core** — sessions are driven in-process by `sakanacode-core`:
   `Conversation::resume` opens a transcript, submits `Op`s, and streams `Event`s
   back to the UI on the `sakanacode-event` channel. The core owns the model client,
   built-in/Wasm tools, permissions, sandboxing, attachments, transcripts, and
   middleware.
4. **Isolation** — on Linux, shell tools run under Landlock + seccomp, with
   `bubblewrap` mount namespaces when the workspace has protected files (such as
   `.git` hooks). The app calls `sandbox::enter()` at process start so the sandbox's
   inner re-exec step works correctly.
5. **UI plugins** — four official embedded UI plugins are served from local assets
   and loaded into sandboxed iframes; the backend enforces their manifest
   capabilities and workspace-file policies.

## Features

| Area | What works |
| --- | --- |
| 💬 **Chat** | Streaming responses, tool call cards, reasoning/usage events, compaction, queued/steering messages, session history and resume |
| 🗂 **Projects & chats** | Multiple project workspaces, per-session transcripts, rename, fork, delete, pinning, search |
| 🧰 **Tool modules** | Built-in tools, embedded Wasm tools, module enable/disable, service toggles, OAuth/API-key auth actions |
| 🧩 **Middleware** | Registered middleware list, parameter editing/reset, per-workspace config |
| 🖼 **UI plugins** | Embedded context-usage, file-tree, quota, and tool-results plugins; user plugins via `[runtime.ui_plugins]` |
| 🛡 **Permissions** | `Read only`, `Workspace Write`, and `Full Access` profiles with Linux kernel confinement |
| 🔌 **Providers** | Sakana API or any OpenAI **Responses API** compatible endpoint (`/v1/responses` + `/v1/models`), including local gateways such as Magpie |
| 📎 **Attachments** | Drag/drop, file picker, pasted files, previews, per-session attachment storage |
| 🌗 **Appearance** | Dark/light/system theme, custom CSS (`~/.sakana/custom.css`), localized UI, keyboard shortcuts |

## Supported distributions & packages

| Format | Target | Notes |
| --- | --- | --- |
| `.tar.gz` | **Arch Linux** / generic Linux | Primary target; extract to `/` or use `pacman -U` after wrapping in a PKGBUILD. Built on Ubuntu 22.04 (glibc 2.35) x86_64. |
| `.deb` | Debian 12+, Ubuntu 22.04+ | Installs `/usr/bin/sakanacode`, desktop entry, icons, and docs. |
| `.rpm` | Fedora 36+, RHEL 9+ | Installs the same layout; dependency names target Fedora/openSUSE style packages. |

**Architecture:** `x86_64` only at the moment.

**Runtime dependencies**

- `webkit2gtk-4.1` (`libwebkit2gtk-4.1-0` on Debian/Ubuntu)
- `gtk3` (`libgtk-3-0`)
- `libsoup3` (`libsoup-3.0-0`)
- OpenSSL 3 runtime (`libssl3` / `openssl-libs`)
- `bubblewrap` (optional for most workspaces, used when protected paths are present)
- A kernel with **Landlock** (Linux 6.2+ recommended) for confined permission modes

## Installation

### Arch Linux / generic tarball

```bash
tar -xzf sakana-code-0.2.1-linux-x86_64.tar.gz
sudo cp -a sakana-code-0.2.1-linux-x86_64/usr/. /usr/
```

Then launch **Sakana Code** from your application launcher, or run:

```bash
sakanacode
```

### Debian / Ubuntu

```bash
sudo apt install ./sakana-code_0.2.1_amd64.deb
```

### Fedora / RHEL

```bash
sudo dnf install ./sakana-code-0.2.1-1.x86_64.rpm
```

### First launch

- **With a Sakana API key**: open the app, use *Sign in* or *Use an API key*, and
  follow the browser/paste flow.
- **With a local OpenAI-compatible gateway** (for example
  [Magpie](https://github.com/yetone/magpie)): point `~/.sakana/providers.json` at the
  gateway; loopback providers do not require a key.

## Providers & configuration

The backend reads the active provider from `~/.sakana/providers.json` (falling back
to the bundled provider when the file is absent). Environment overrides:
`SAKANA_HOME`, `SAKANA_BASE_URL`, `SAKANA_API_KEY`, `SAKANA_MODEL`.

### Example: local Magpie gateway

```json
{
  "providers": [
    {
      "id": "magpie",
      "display_name": "Magpie",
      "base_url": "http://127.0.0.1:3425/v1",
      "reasoning_efforts": ["high", "max", "low"],
      "env_keys": {
        "base_url": "MAGPIE_BASE_URL",
        "api_key": "MAGPIE_API_KEY"
      },
      "model_list": {
        "method": "models_api",
        "extra_headers": []
      },
      "quota": { "method": "unknown" }
    }
  ]
}
```

On startup the app refreshes the model list from `GET /v1/models` and uses the
first/default model advertised by the gateway. Loopback (`127.0.0.1` / `localhost`)
providers automatically use a placeholder API key and skip the sign-in welcome
screen; stale `fugu-max` selections from an old app state are automatically mapped
to the first model in the current provider's list.

### Useful paths

| Path | Purpose |
| --- | --- |
| `~/.sakana/config.toml` | Global config (`[runtime.*]` sections: tools, middleware, UI plugins, context) |
| `~/.sakana/providers.json` | Active model provider definition |
| `~/.sakana/credentials.json` | Stored API key (file credential store) |
| `~/.sakana/models.json` | Provider model-list cache |
| `~/.sakana/sessions.db` | Session index (SQLite) |
| `~/.sakana/application-log.log` | Application log |
| `~/.local/share/ai.sakana.sakanacode/` | App data: state, UI-plugin config, per-chat workspaces |
| `<project>/.sakana/sessions/*.jsonl` | Project session transcripts |
| `~/.sakana/custom.css` | Optional custom UI stylesheet |

## UI plugins

The desktop UI renders plugins as sandboxed iframes with a `postMessage` JSON-RPC
bridge. Four plugins are embedded from the official release (with their complete
HTML/JS bundles):

| Plugin | Slot | Purpose |
| --- | --- | --- |
| `@std/context-usage` | `chat.composer.toolbar` | Context-window usage ring |
| `@std/file-tree` | `app.panel.right` | Workspace file browser and file preview tabs |
| `@std/quota` | `app.titlebar.actions` | Account credit/usage popover |
| `@std/tool-results` | `chat.tool-result` | Rich tool-result rendering |

Manifests are validated (kind, API version, surface paths, capability grants,
workspace-file policy, URL regex allow-list) and exposed as normalized JSON. The
host enforces:

- `workspace.file.read` with extension, MIME-type, size limit, and symlink-escape
  protection inside the session workspace
- `workspace.dir.list`, `workspace.path.copy`, `workspace.dir.open`,
  `workspace.file.open`, `workspace.file.export`
- `url.open` restricted to the manifest's `open_url_patterns`
- enable/disable state persisted under `[runtime.ui_plugins]` in
  `~/.sakana/config.toml` (embedded plugins can be disabled but not removed)

Enabled plugins can also contribute `llm_instruction` text, injected into the
system prompt at `model.before_call` by the registered
`@builtin/ui-plugin-instructions` middleware.

User plugins are listed in `~/.sakana/config.toml`:

```toml
[runtime.ui_plugins]
plugins = [
  { manifest = "/path/to/plugin/manifest.toml", enabled = true }
]
```

## Linux sandbox

Confined permission profiles (`Read only`, `Workspace Write`) use the core's Linux
backend:

- **Landlock** filesystem rules for the policy roots (home is readable except the
  secret floor; writes are limited to the workspace/git roots)
- **seccomp** network filter when network access is disabled
- **bubblewrap** read-only mounts for protected files inside writable roots, so
  `.git/hooks` and similar trap files cannot be rewritten
- The process is re-executed as the sandbox inner step via
  `sakanacode_core::sandbox::enter()` at the very start of `main()`
- `Full Access` bypasses confinement entirely

Workspaces without protected files run under Landlock + seccomp directly.

## Manually reconstructed / added functionality

The Linux desktop backend is not derived from public desktop source; the following
parts were implemented specifically for this repack against the frontend's IPC
contract and the open-source core:

- **Tauri command layer**: all 71 commands the recovered frontend invokes (chat,
  sessions, history, attachments, provider/models, tool modules, middleware
  parameters, local files, UI plugin host, app state, auth)
- **Session runtime**: conversation lifecycle, per-session workspace mapping,
  `sakanacode-event` streaming bridge, transcript-backed history, fork/delete/rename
- **Auth**: browser loopback login via `sakanacode-core::login::BrowserLogin`,
  stored credentials, cancellation
- **Local provider support**: loopback provider placeholder key, startup model-list
  preload, stale default-model sanitization (enables Magpie out of the box)
- **UI plugin host**: embedded manifests/assets, validation, capability
  enforcement, workspace-file confinement, user plugin config, `llm_instruction`
  middleware
- **Linux desktop integration**: desktop entry, hicolor icons, tarball/deb/rpm
  packaging script, GitHub Actions workflow, XDG file/folder opening
- **Sandbox startup integration**: `sandbox::enter()` invocation required by
  bubblewrap's inner-step re-exec

## Differences from the macOS build

| Feature | macOS official build | This Linux repack |
| --- | --- | --- |
| UI / frontend | Official bundle | Same recovered frontend assets |
| Agent core | In-process Rust core | `sakanacode-core 0.2.1` in-process |
| Window chrome | macOS overlay title bar | Native Linux window decorations + in-app title bar |
| Auto-update | Tauri updater against macOS feed | **Disabled** (`check_update` returns no update; no Linux feed) |
| Telemetry | Feature/error telemetry to upstream endpoints | **No-op**; preference stored locally only; nothing is sent |
| Feedback & contact form | Upstream API | **No-op** (returns success without network) |
| Clipboard file paths | NSPasteboard file URLs | **Empty list**; paste falls back to browser file staging |
| Sidecar helpers / macOS permissions | App bundles + System Settings privacy panes | **Not available** (`sidecar_app` stub) |
| Keychain storage | Optional OS keychain feature | File credentials at `~/.sakana/credentials.json` |
| Quota widget (`@std/quota`) | Sakana quota API | Works when provider reports Sakana quota; **unknown** for Magpie/local providers |
| UI plugins | Full host | Full host for the 4 embedded plugins + user plugins; manifest validation is a compatible reimplementation, not byte-identical |
| Browser login | `console` OAuth callback | Implemented via core loopback login; not usable with keyless local gateways (they skip welcome) |
| Code signing | Signed/notarized app | Unsigned; no Gatekeeper equivalent |
| Shell sandbox | macOS Seatbelt (`sandbox-exec`) | Landlock + seccomp + bubblewrap |

## Limitations

- **x86_64 Linux only** in CI artifacts; no ARM64 package yet.
- **Unofficial**: upstream API behavior, UI plugin validation rules, and future
  frontend changes may diverge from this backend.
- **No auto-updates**: install new packages manually.
- **No telemetry / feedback / contact network calls**.
- **No macOS sidecar permissions integration**.
- **Provider model display names** use the provider's model IDs; per-model
  reasoning-level metadata is normalized to a provider-wide list.
- **Magpie quota** is not integrated; the quota plugin shows no account limits.
- **Workspaces with no project**: chats without a project use an isolated workspace
  under `~/.local/share/ai.sakana.sakanacode/workspaces/<session-id>`.
- **Sandbox support** depends on the kernel: Landlock requires Linux kernels with
  Landlock enabled; without it, confined modes refuse to run shell commands rather
  than running unsandboxed.

## Building from source

### Arch Linux

```bash
sudo pacman -S --needed base-devel rust pkgconf webkit2gtk-4.1 gtk3 libsoup3 openssl \
  librsvg bubblewrap
cd src-tauri
cargo build --release
```

### Debian / Ubuntu

```bash
sudo apt install build-essential pkg-config libwebkit2gtk-4.1-dev libgtk-3-dev \
  libsoup-3.0-dev librsvg2-dev libssl-dev libxdo-dev libayatana-appindicator3-dev \
  bubblewrap
cd src-tauri
cargo build --release
```

The frontend is checked in under `frontend-dist/`, so no Node.js build step is
required.

### Local packages

```bash
./scripts/package-linux.sh
```

Artifacts are written to `dist/`:

- `sakana-code_0.2.1_amd64.deb`
- `sakana-code-0.2.1-1.x86_64.rpm`
- `sakana-code-0.2.1-linux-x86_64.tar.gz`

`dpkg-deb` is required for the `.deb` and `rpmbuild` for the `.rpm`; formats whose
tool is missing are skipped with a warning.

### Tests

```bash
cd src-tauri
cargo test ui_plugin::tests -- --test-threads=1
```

## Packaging with GitHub Actions

The workflow at [`.github/workflows/release.yml`](.github/workflows/release.yml)
builds all three artifacts on `ubuntu-22.04`:

- triggers on **manual dispatch** or a **`v*` tag**
- installs WebKitGTK/GTK/Rust and `dpkg-deb`/`rpmbuild`
- runs `scripts/package-linux.sh`
- uploads the `deb`, `rpm`, and Arch `tar.gz` as the
  `sakana-code-linux-x86_64` workflow artifact
- on tag pushes, attaches the same files to the GitHub Release

## Privacy

- No personal configuration, credentials, API keys, or local paths are committed
  to this repository.
- The app writes settings, credentials, logs, and workspaces to standard
  per-user XDG / `~/.sakana` locations at runtime.
- This build does **not** transmit usage telemetry, feedback, or crash reports.
- The only outbound requests are to the model provider you configure and the
  URLs you explicitly open.

## Repository layout

```text
.
├── .github/workflows/release.yml   # CI packaging workflow (deb, rpm, tar.gz)
├── frontend-dist/                  # Recovered web UI (HTML/CSS/JS/fonts)
├── packaging/sakanacode.desktop    # Linux desktop entry
├── scripts/package-linux.sh        # Local / CI packaging script
├── src-tauri/
│   ├── Cargo.toml / Cargo.lock
│   ├── build.rs
│   ├── capabilities/               # Tauri capability permissions
│   ├── embedded-ui-plugins/        # 4 embedded UI plugin manifests + HTML
│   ├── icons/                      # Application icons
│   ├── src/
│   │   ├── main.rs                 # Tauri bootstrap, sandbox entry, middleware
│   │   ├── commands.rs             # IPC command implementations
│   │   ├── state.rs                # Session runtime + event bridge
│   │   ├── ui_plugin.rs            # UI plugin host + workspace confinement
│   │   └── helpers.rs              # Paths, providers, models, policy helpers
│   └── tauri.conf.json
├── LICENSE
├── THIRD_PARTY_NOTICES.md
├── README.md
├── README.zh-TW.md
└── README.ja.md
```

## License

First-party source in this repository is licensed under the **Apache License 2.0**
(see [LICENSE](LICENSE)). Frontend assets, fonts, icons, and embedded UI plugin
files recovered from the upstream release retain their original licenses; see
[THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md) for selected third-party notices.

<div align="center">
<sub>Built with Rust, Tauri 2, and the open-source <code>sakanacode-core</code> · Unofficial Linux repack</sub>
</div>
