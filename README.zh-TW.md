<div align="center">

# Sakana Code · Linux（繁體中文）

**非官方的 Sakana Code 桌面版 Linux 重打包 —— 以 Tauri 2、Rust 與開源 `sakanacode-core` 重新建構。**

[![Platform](https://img.shields.io/badge/platform-Linux%20x86__64-1f6feb?style=flat-square&logo=linux&logoColor=white)](#支援的發行版與套件)
[![UI](https://img.shields.io/badge/UI-Tauri%202-24c8db?style=flat-square)](https://tauri.app/)
[![Core](https://img.shields.io/badge/core-sakanacode--core%200.2.1-dea584?style=flat-square&logo=rust&logoColor=white)](https://crates.io/crates/sakanacode-core)
[![License](https://img.shields.io/badge/license-Apache--2.0-3fb950?style=flat-square)](LICENSE)
[![Build](https://img.shields.io/badge/packages-deb%20%C2%B7%20rpm%20%C2%B7%20tar.gz-8957e5?style=flat-square)](#套件)

**語言：** [English](README.md) · **繁體中文** · [日本語](README.ja.md)

</div>

> [!NOTE]
> 本專案為社群製作，屬於**非官方** Linux 版本，與原發佈方無隸屬關係，亦未受其贊助或背書。本文件不使用任何上游標誌或品牌圖像。

---

## 目錄

- [專案緣起](#專案緣起)
- [工作原理](#工作原理)
- [功能特色](#功能特色)
- [支援的發行版與套件](#支援的發行版與套件)
- [安裝方式](#安裝方式)
- [模型供應商與設定](#模型供應商與設定)
- [UI 外掛](#ui-外掛)
- [Linux 沙盒](#linux-沙盒)
- [手動重建／新增的功能](#手動重建新增的功能)
- [與 macOS 版本的差異](#與-macos-版本的差異)
- [已知侷限](#已知侷限)
- [從原始碼建置](#從原始碼建置)
- [使用 GitHub Actions 打包](#使用-github-actions-打包)
- [隱私](#隱私)
- [專案結構](#專案結構)
- [授權](#授權)

---

## 專案緣起

桌面應用程式目前以 **Tauri 2**（Rust 後端 + WebKit webview）形式在 macOS 上發佈，但沒有公開的 Linux 桌面版。上游公開倉庫提供了 `sakanacode-core` 與 `sakana` CLI，而桌面外殼本身並未開源。

本專案取出官方 macOS 0.2.1 套件內嵌的 Web UI，搭配以已發佈 `sakanacode-core 0.2.1` crate 重建的 Linux Tauri 後端，並打包成適合 Arch Linux、Debian/Ubuntu 與 Fedora/RHEL 的套件。

## 工作原理

```mermaid
flowchart LR
    subgraph UI["WebView（frontend-dist）"]
        A[還原的 React UI]
        B[UI 外掛 iframe]
    end

    subgraph BACKEND["src-tauri（Rust）"]
        C[Tauri 指令層<br/>71 個 IPC 指令]
        D[工作階段管理<br/>事件橋接]
        E[UI 外掛主機]
        F[本機檔案／供應商輔助]
    end

    CORE[sakanacode-core 0.2.1<br/>agent loop · 工具 · 工作階段 · middleware · 登入 · 憑證]
    LLM[OpenAI Responses API<br/>Sakana API / Magpie / 相容閘道]
    DISK[(~/.sakana 與工作階段工作區)]
    SBX[Linux 沙盒<br/>Landlock + seccomp + bubblewrap]

    A <-->|Tauri IPC + sakanacode-event| C
    C --> D --> CORE
    C --> E --> B
    C --> F
    CORE --> LLM
    CORE --> DISK
    CORE --> SBX
```

### 簡要流程

1. **前端** — 從 macOS Mach-O 執行檔的內嵌資源表還原編譯後的 React/Vite UI 及其 1,129 個資源，作為靜態 `frontendDist` 提供。
2. **後端** — 以 Rust Tauri 2 實作前端預期的 IPC 介面（`send_chat_message`、`session_history`、`refresh_models`、工具模組指令、middleware 參數指令、本機檔案輔助、UI 外掛指令等）。
3. **代理核心** — 工作階段在程序內由 `sakanacode-core` 驅動：`Conversation::resume` 開啟 transcript、送出 `Op`，並透過 `sakanacode-event` 通道把 `Event` 串流回 UI。核心負責模型客戶端、內建/Wasm 工具、權限、沙盒、附件、transcripts 與 middleware。
4. **隔離機制** — 在 Linux 上，shell 工具受 Landlock + seccomp 約束；當工作區含有受保護檔案（如 `.git` hooks）時，會加上 `bubblewrap` mount namespace。程式在啟動最前面呼叫 `sandbox::enter()`，確保沙盒的 inner re-exec step 正常運作。
5. **UI 外掛** — 四個官方內嵌 UI 外掛由本機資源提供並載入沙盒 iframe；後端依 manifest 強制執行能力權限與工作區檔案政策。

## 功能特色

| 區域 | 已支援功能 |
| --- | --- |
| 💬 **對話** | 串流回覆、工具呼叫卡片、推理／用量事件、壓縮、排隊／steering 訊息、工作階段歷史與續聊 |
| 🗂 **專案與對話** | 多專案工作區、每個工作階段的 transcript、重新命名、分叉、刪除、釘選、搜尋 |
| 🧰 **工具模組** | 內建工具、內嵌 Wasm 工具、模組開關、服務切換、OAuth／API key 授權動作 |
| 🧩 **Middleware** | 已註冊 middleware 清單、參數編輯／重設、各工作區設定 |
| 🖼 **UI 外掛** | 內嵌 context-usage、file-tree、quota、tool-results 外掛；透過 `[runtime.ui_plugins]` 載入使用者外掛 |
| 🛡 **權限** | `Read only`、`Workspace Write`、`Full Access` 權限設定檔與 Linux 核心隔離 |
| 🔌 **供應商** | Sakana API 或任何相容 OpenAI **Responses API** 的端點（`/v1/responses` + `/v1/models`），包含 Magpie 等本機閘道 |
| 📎 **附件** | 拖放、檔案選擇器、貼上檔案、預覽、每個工作階段的附件儲存 |
| 🌗 **外觀** | 深色／淺色／跟隨系統主題、自訂 CSS（`~/.sakana/custom.css`）、多語言介面、鍵盤快捷鍵 |

## 支援的發行版與套件

| 格式 | 目標發行版 | 說明 |
| --- | --- | --- |
| `.tar.gz` | **Arch Linux**／一般 Linux | 主要目標；可解壓至 `/`，或包成 PKGBUILD 後以 `pacman -U` 安裝。建置環境為 Ubuntu 22.04（glibc 2.35）x86_64。 |
| `.deb` | Debian 12+、Ubuntu 22.04+ | 安裝 `/usr/bin/sakanacode`、desktop entry、圖示與文件。 |
| `.rpm` | Fedora 36+、RHEL 9+ | 相同檔案配置；依賴套件名稱以 Fedora／openSUSE 風格為主。 |

**架構：** 目前僅提供 `x86_64`。

**執行期依賴**

- `webkit2gtk-4.1`（Debian/Ubuntu：`libwebkit2gtk-4.1-0`）
- `gtk3`（`libgtk-3-0`）
- `libsoup3`（`libsoup-3.0-0`）
- OpenSSL 3 執行期（`libssl3`／`openssl-libs`）
- `bubblewrap`（多數工作區可選，受保護路徑存在時使用）
- 具備 **Landlock** 的核心（建議 Linux 6.2+），受限制的權限模式需要它

## 安裝方式

### Arch Linux／一般 tarball

```bash
tar -xzf sakana-code-0.2.1-linux-x86_64.tar.gz
sudo cp -a sakana-code-0.2.1-linux-x86_64/usr/. /usr/
```

從應用程式選單啟動 **Sakana Code**，或執行：

```bash
sakanacode
```

### Debian／Ubuntu

```bash
sudo apt install ./sakana-code_0.2.1_amd64.deb
```

### Fedora／RHEL

```bash
sudo dnf install ./sakana-code-0.2.1-1.x86_64.rpm
```

### 首次啟動

- **使用 Sakana API key**：開啟 App 後選擇 *Sign in* 或 *Use an API key*，依瀏覽器／貼上流程完成。
- **使用本機 OpenAI 相容閘道**（例如 [Magpie](https://github.com/yetone/magpie)）：在 `~/.sakana/providers.json` 指向該閘道即可；loopback 供應商不需要 API key。

## 模型供應商與設定

後端會從 `~/.sakana/providers.json` 讀取第一個供應商（檔案不存在時使用內建設定）。環境變數覆寫：`SAKANA_HOME`、`SAKANA_BASE_URL`、`SAKANA_API_KEY`、`SAKANA_MODEL`。

### 範例：本機 Magpie 閘道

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

啟動時 App 會從 `GET /v1/models` 更新模型清單，並採用閘道提供的第一個／預設模型。Loopback（`127.0.0.1`／`localhost`）供應商會自動使用 placeholder API key 並跳過登入歡迎畫面；舊 app state 中的過期 `fugu-max` 也會自動對應到目前供應商清單中的第一個模型。

### 常用路徑

| 路徑 | 用途 |
| --- | --- |
| `~/.sakana/config.toml` | 全域設定（`[runtime.*]`：工具、middleware、UI 外掛、context） |
| `~/.sakana/providers.json` | 使用中的模型供應商定義 |
| `~/.sakana/credentials.json` | 儲存的 API key（檔案憑證存放區） |
| `~/.sakana/models.json` | 供應商模型清單快取 |
| `~/.sakana/sessions.db` | 工作階段索引（SQLite） |
| `~/.sakana/application-log.log` | 應用程式日誌 |
| `~/.local/share/ai.sakana.sakanacode/` | App 資料：state、UI plugin 設定、各對話工作區 |
| `<project>/.sakana/sessions/*.jsonl` | 專案工作階段 transcripts |
| `~/.sakana/custom.css` | 可選的自訂 UI 樣式表 |

## UI 外掛

桌面 UI 以沙盒 iframe 與 `postMessage` JSON-RPC 橋接渲染外掛。官方版本中的四個外掛已完整內嵌（含完整 HTML/JS 套件）：

| 外掛 | Slot | 用途 |
| --- | --- | --- |
| `@std/context-usage` | `chat.composer.toolbar` | Context 視窗使用量圓環 |
| `@std/file-tree` | `app.panel.right` | 工作區檔案瀏覽與檔案預覽分頁 |
| `@std/quota` | `app.titlebar.actions` | 帳戶額度／餘額 popover |
| `@std/tool-results` | `chat.tool-result` | 豐富的工具結果顯示 |

Manifest 會經過驗證（kind、API 版本、surface 路徑、能力授權、工作區檔案政策、URL regex 白名單），並以正規化 JSON 提供給前端。主機強制執行：

- `workspace.file.read`：位於工作階段工作區內，並檢查副檔名、MIME、大小限制與 symlink 逃逸
- `workspace.dir.list`、`workspace.path.copy`、`workspace.dir.open`、`workspace.file.open`、`workspace.file.export`
- `url.open`：限制在 manifest 的 `open_url_patterns` 內
- 啟用／停用狀態儲存在 `~/.sakana/config.toml` 的 `[runtime.ui_plugins]`（內嵌外掛可停用但不可移除）

已啟用的外掛也可提供 `llm_instruction`，由註冊於 `model.before_call` 的 `@builtin/ui-plugin-instructions` middleware 注入系統提示詞。

使用者外掛列於 `~/.sakana/config.toml`：

```toml
[runtime.ui_plugins]
plugins = [
  { manifest = "/path/to/plugin/manifest.toml", enabled = true }
]
```

## Linux 沙盒

受限制的權限設定檔（`Read only`、`Workspace Write`）使用核心的 Linux 後端：

- **Landlock**：對政策根目錄施加檔案系統規則（家目錄可讀但避開敏感區；寫入僅限工作區／git 根目錄）
- **seccomp**：關閉網路時套用網路過濾器
- **bubblewrap**：對可寫根目錄內的受保護檔案掛載唯讀層，避免 `.git/hooks` 等陷阱檔案被改寫
- 程式在 `main()` 最開頭呼叫 `sakanacode_core::sandbox::enter()`，在需要時重新執行自身作為沙盒 inner step
- `Full Access` 完全繞過隔離

不含受保護檔案的工作區會直接在 Landlock + seccomp 下執行。

## 手動重建／新增的功能

Linux 桌面後端並非源自公開的桌面原始碼；以下部分都是依前端 IPC 介面與開源核心另行實作：

- **Tauri 指令層**：前端呼叫的全部 71 個指令（對話、工作階段、歷史、附件、供應商／模型、工具模組、middleware 參數、本機檔案、UI 外掛主機、app state、登入）
- **工作階段執行期**：對話生命週期、每個工作階段的工作區對應、`sakanacode-event` 串流橋接、以 transcript 為本的歷史、分叉／刪除／重新命名
- **登入**：透過 `sakanacode-core::login::BrowserLogin` 的瀏覽器 loopback 登入、憑證儲存、取消
- **本機供應商支援**：loopback 供應商 placeholder key、啟動時預先載入模型清單、過期預設模型清理（讓 Magpie 開箱即用）
- **UI 外掛主機**：內嵌 manifest／資源、驗證、能力強制執行、工作區檔案隔離、使用者外掛設定、`llm_instruction` middleware
- **Linux 桌面整合**：desktop entry、hicolor 圖示、tarball／deb／rpm 打包腳本、GitHub Actions workflow、XDG 檔案／資料夾開啟
- **沙盒啟動整合**：補上 bubblewrap inner-step re-exec 所需的 `sandbox::enter()` 呼叫

## 與 macOS 版本的差異

| 功能 | macOS 官方版 | 本 Linux 重打包版 |
| --- | --- | --- |
| UI／前端 | 官方 bundle | 相同的還原前端資產 |
| 代理核心 | 程序內 Rust core | `sakanacode-core 0.2.1` 程序內執行 |
| 視窗外框 | macOS overlay 標題列 | 原生 Linux 視窗裝飾 + App 內標題列 |
| 自動更新 | 對 macOS feed 的 Tauri updater | **停用**（`check_update` 回傳無更新；沒有 Linux feed） |
| 遙測 | 上傳功能／錯誤遙測到上游端點 | **No-op**；偏好僅儲存在本機，不傳送任何資料 |
| 意見回饋與聯絡表單 | 上游 API | **No-op**（不連網直接回傳成功） |
| 剪貼簿檔案路徑 | NSPasteboard 檔案 URL | **空清單**；貼上時改用瀏覽器檔案 staging |
| Sidecar 輔助程式／macOS 權限 | App bundle + 系統設定隱私面板 | **不可用**（`sidecar_app` stub） |
| 金鑰儲存 | 可選 OS keychain | 檔案憑證：`~/.sakana/credentials.json` |
| 額度小工具（`@std/quota`） | Sakana quota API | 供應商有回報 Sakana quota 時可用；Magpie／本機供應商為 **unknown** |
| UI 外掛 | 完整 host | 四個內嵌外掛 + 使用者外掛完整 host；manifest 驗證為相容重實作，非逐位元相同 |
| 瀏覽器登入 | `console` OAuth callback | 以核心 loopback 登入實作；免 key 本機閘道不需要（直接跳過歡迎畫面） |
| 程式簽章 | 已簽章／公證 | 未簽章；無 Gatekeeper 對應機制 |
| Shell 沙盒 | macOS Seatbelt（`sandbox-exec`） | Landlock + seccomp + bubblewrap |

## 已知侷限

- CI 產物目前僅支援 **x86_64 Linux**；尚無 ARM64 套件。
- **非官方版本**：上游 API 行為、UI plugin 驗證規則與未來前端變更可能與此後端產生差異。
- **沒有自動更新**：需手動安裝新套件。
- **不傳送遙測／意見回饋／聯絡表單**。
- **不支援 macOS sidecar 權限整合**。
- **模型顯示名稱**使用供應商提供的 model ID；各模型 reasoning level metadata 正規化為供應商層級清單。
- **Magpie 額度**尚未整合；額度外掛不會顯示帳戶限制。
- **無專案的工作區**：沒有專案的對話會使用 `~/.local/share/ai.sakana.sakanacode/workspaces/<session-id>` 下的獨立工作區。
- **沙盒支援**取決於核心：Landlock 需要已啟用的核心支援；缺少時，受限制模式會拒絕執行 shell 指令，而不是在無沙盒下執行。

## 從原始碼建置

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

前端已放在 `frontend-dist/`，不需要 Node.js 建置步驟。

### 本機打包

```bash
./scripts/package-linux.sh
```

產物會輸出到 `dist/`：

- `sakana-code_0.2.1_amd64.deb`
- `sakana-code-0.2.1-1.x86_64.rpm`
- `sakana-code-0.2.1-linux-x86_64.tar.gz`

`.deb` 需要 `dpkg-deb`，`.rpm` 需要 `rpmbuild`；缺少對應工具時會顯示警告並略過該格式。

### 測試

```bash
cd src-tauri
cargo test ui_plugin::tests -- --test-threads=1
```

## 使用 GitHub Actions 打包

[`.github/workflows/release.yml`](.github/workflows/release.yml) 會在 `ubuntu-22.04` 上建置三種產物：

- 可由**手動 dispatch** 或推送 **`v*` tag** 觸發
- 安裝 WebKitGTK/GTK/Rust 與 `dpkg-deb`/`rpmbuild`
- 執行 `scripts/package-linux.sh`
- 上傳 `deb`、`rpm` 與 Arch `tar.gz` 為 `sakana-code-linux-x86_64` workflow artifact
- 推送 tag 時，同一批檔案會附加到 GitHub Release

## 隱私

- 倉庫不包含任何個人設定、憑證、API key 或本機路徑。
- App 執行時會將設定、憑證、日誌與工作區寫入標準 per-user XDG／`~/.sakana` 位置。
- 本版本**不會**傳送使用遙測、意見回饋或崩潰報告。
- 唯一對外連線是你設定的模型供應商與你主動開啟的 URL。

## 專案結構

```text
.
├── .github/workflows/release.yml   # CI 打包（deb、rpm、tar.gz）
├── frontend-dist/                  # 還原的 Web UI（HTML/CSS/JS/字型）
├── packaging/sakanacode.desktop    # Linux desktop entry
├── scripts/package-linux.sh        # 本機／CI 打包腳本
├── src-tauri/
│   ├── Cargo.toml / Cargo.lock
│   ├── build.rs
│   ├── capabilities/               # Tauri capability 權限
│   ├── embedded-ui-plugins/        # 4 個內嵌 UI 外掛 manifest + HTML
│   ├── icons/                      # 應用程式圖示
│   ├── src/
│   │   ├── main.rs                 # Tauri bootstrap、sandbox entry、middleware
│   │   ├── commands.rs             # IPC 指令實作
│   │   ├── state.rs                # 工作階段執行期 + 事件橋接
│   │   ├── ui_plugin.rs            # UI 外掛主機 + 工作區隔離
│   │   └── helpers.rs              # 路徑、供應商、模型、政策輔助
│   └── tauri.conf.json
├── LICENSE
├── THIRD_PARTY_NOTICES.md
├── README.md
├── README.zh-TW.md
└── README.ja.md
```

## 授權

本倉庫自身原始碼採用 **Apache License 2.0**（見 [LICENSE](LICENSE)）。從上游版本還原的前端資產、字型、圖示與內嵌 UI 外掛檔案維持其原有授權；部分第三方聲明請見 [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md)。

<div align="center">
<sub>以 Rust、Tauri 2 與開源 <code>sakanacode-core</code> 建構 · 非官方 Linux 重打包版</sub>
</div>
