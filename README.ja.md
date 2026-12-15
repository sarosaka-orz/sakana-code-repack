<div align="center">

# Sakana Code · Linux（日本語）

**Sakana Code デスクトップアプリの非公式 Linux リパック — Tauri 2、Rust、オープンソースの `sakanacode-core` で再構築。**

[![Platform](https://img.shields.io/badge/platform-Linux%20x86__64-1f6feb?style=flat-square&logo=linux&logoColor=white)](#対応ディストリビューションとパッケージ)
[![UI](https://img.shields.io/badge/UI-Tauri%202-24c8db?style=flat-square)](https://tauri.app/)
[![Core](https://img.shields.io/badge/core-sakanacode--core%200.2.1-dea584?style=flat-square&logo=rust&logoColor=white)](https://crates.io/crates/sakanacode-core)
[![License](https://img.shields.io/badge/license-Apache--2.0-3fb950?style=flat-square)](LICENSE)
[![Build](https://img.shields.io/badge/packages-deb%20%C2%B7%20rpm%20%C2%B7%20tar.gz-8957e5?style=flat-square)](#パッケージ)

**言語：** [English](README.md) · [繁體中文](README.zh-TW.md) · **日本語**

</div>

> [!NOTE]
> 本プロジェクトはコミュニティ製の**非公式** Linux ビルドであり、元の配布元とは提携・スポンサー・推奨関係はありません。本書では上流のロゴやブランドアートワークを使用していません。

---

## 目次

- [背景](#背景)
- [仕組み](#仕組み)
- [機能](#機能)
- [対応ディストリビューションとパッケージ](#対応ディストリビューションとパッケージ)
- [インストール](#インストール)
- [プロバイダーと設定](#プロバイダーと設定)
- [UI プラグイン](#ui-プラグイン)
- [Linux サンドボックス](#linux-サンドボックス)
- [手動で再実装／追加した機能](#手動で再実装追加した機能)
- [macOS 版との違い](#macos-版との違い)
- [既知の制限](#既知の制限)
- [ソースからビルド](#ソースからビルド)
- [GitHub Actions でパッケージング](#github-actions-でパッケージング)
- [プライバシー](#プライバシー)
- [リポジトリ構成](#リポジトリ構成)
- [ライセンス](#ライセンス)

---

## 背景

デスクトップアプリは **Tauri 2**（Rust バックエンド + WebKit webview）として macOS 向けに配布されていますが、Linux デスクトップ版は公開されていません。上流の公開リポジトリには `sakanacode-core` と `sakana` CLI がありますが、デスクトップのラッパー自体は公開されていません。

本プロジェクトは公式 macOS 0.2.1 バンドルに内蔵された Web UI を取り出し、公開されている `sakanacode-core 0.2.1` クレートを使って Linux 向け Tauri バックエンドを再実装し、Arch Linux、Debian/Ubuntu、Fedora/RHEL 向けにパッケージ化します。

## 仕組み

```mermaid
flowchart LR
    subgraph UI["WebView（frontend-dist）"]
        A[復元された React UI]
        B[UI プラグイン iframe]
    end

    subgraph BACKEND["src-tauri（Rust）"]
        C[Tauri コマンド層<br/>71 個の IPC コマンド]
        D[セッション管理<br/>イベントブリッジ]
        E[UI プラグインホスト]
        F[ローカルファイル／プロバイダー補助]
    end

    CORE[sakanacode-core 0.2.1<br/>agent loop · ツール · セッション · middleware · ログイン · 認証情報]
    LLM[OpenAI Responses API<br/>Sakana API / Magpie / 互換ゲートウェイ]
    DISK[(~/.sakana とセッションワークスペース)]
    SBX[Linux サンドボックス<br/>Landlock + seccomp + bubblewrap]

    A <-->|Tauri IPC + sakanacode-event| C
    C --> D --> CORE
    C --> E --> B
    C --> F
    CORE --> LLM
    CORE --> DISK
    CORE --> SBX
```

### 概要

1. **フロントエンド** — macOS Mach-O バイナリ内の埋め込みアセットテーブルからコンパイル済み React/Vite UI と 1,129 個のアセットを復元し、静的 `frontendDist` として配信します。
2. **バックエンド** — フロントエンドが呼び出す IPC サーフェス（`send_chat_message`、`session_history`、`refresh_models`、ツールモジュール、middleware パラメータ、ローカルファイル操作、UI プラグイン、認証など）を Rust Tauri 2 で実装します。
3. **エージェントコア** — セッションは `sakanacode-core` によってプロセス内で駆動されます。`Conversation::resume` がトランスクリプトを開いて `Op` を送信し、`Event` を `sakanacode-event` チャンネルで UI にストリームします。モデルクライアント、内蔵/Wasm ツール、権限、サンドボックス、添付ファイル、トランスクリプト、middleware はコアが担当します。
4. **隔離** — Linux ではシェルツールを Landlock + seccomp で制限し、ワークスペースに保護対象ファイル（`.git` hooks など）がある場合は `bubblewrap` のマウント名前空間を追加します。サンドボックスの inner re-exec step が動くよう、プロセス開始時に必ず `sandbox::enter()` を呼びます。
5. **UI プラグイン** — 公式内蔵の 4 つの UI プラグインをローカルアセットから配信し、サンドボックス iframe に読み込みます。バックエンドは manifest の権限とワークスペースファイルポリシーを強制します。

## 機能

| 分野 | 対応内容 |
| --- | --- |
| 💬 **チャット** | ストリーミング応答、ツール呼び出しカード、推論／使用量イベント、コンパクション、キュー／ステアリングメッセージ、セッション履歴と再開 |
| 🗂 **プロジェクトとチャット** | 複数プロジェクトのワークスペース、セッション別トランスクリプト、名前変更、フォーク、削除、ピン留め、検索 |
| 🧰 **ツールモジュール** | 内蔵ツール、埋め込み Wasm ツール、モジュール有効化／無効化、サービス切替、OAuth／API キー認証アクション |
| 🧩 **Middleware** | 登録済み middleware 一覧、パラメータ編集／リセット、ワークスペース別設定 |
| 🖼 **UI プラグイン** | 内蔵の context-usage、file-tree、quota、tool-results プラグイン。`[runtime.ui_plugins]` でユーザープラグインも追加可能 |
| 🛡 **権限** | `Read only`、`Workspace Write`、`Full Access` プロファイルと Linux カーネルによる隔離 |
| 🔌 **プロバイダー** | Sakana API または OpenAI **Responses API** 互換の任意のエンドポイント（`/v1/responses` + `/v1/models`）。Magpie などのローカルゲートウェイにも対応 |
| 📎 **添付ファイル** | ドラッグ＆ドロップ、ファイルピッカー、貼り付け、プレビュー、セッション別の添付ストレージ |
| 🌗 **外観** | ダーク／ライト／システムテーマ、カスタム CSS（`~/.sakana/custom.css`）、多言語 UI、キーボードショートカット |

## 対応ディストリビューションとパッケージ

| 形式 | 対象 | 備考 |
| --- | --- | --- |
| `.tar.gz` | **Arch Linux**／汎用 Linux | 主対象。`/` に展開するか、PKGBUILD に包んで `pacman -U` で導入。Ubuntu 22.04（glibc 2.35）x86_64 でビルド。 |
| `.deb` | Debian 12+、Ubuntu 22.04+ | `/usr/bin/sakanacode`、desktop entry、アイコン、ドキュメントを導入。 |
| `.rpm` | Fedora 36+、RHEL 9+ | 同じレイアウトを導入。依存パッケージ名は Fedora／openSUSE 系に合わせています。 |

**アーキテクチャ：** 現時点では `x86_64` のみです。

**実行時依存**

- `webkit2gtk-4.1`（Debian/Ubuntu：`libwebkit2gtk-4.1-0`）
- `gtk3`（`libgtk-3-0`）
- `libsoup3`（`libsoup-3.0-0`）
- OpenSSL 3 ランタイム（`libssl3`／`openssl-libs`）
- `bubblewrap`（多くのワークスペースでは任意、保護パスがある場合に使用）
- **Landlock** 対応カーネル（Linux 6.2+ 推奨）。制限付き権限モードで必要です

## インストール

### Arch Linux／汎用 tarball

```bash
tar -xzf sakana-code-0.2.1-linux-x86_64.tar.gz
sudo cp -a sakana-code-0.2.1-linux-x86_64/usr/. /usr/
```

アプリケーションランチャーから **Sakana Code** を起動するか、次を実行します：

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

### 初回起動

- **Sakana API キーを使う場合**：アプリを開き、*Sign in* または *Use an API key* からブラウザ／貼り付けフローを完了します。
- **ローカルの OpenAI 互換ゲートウェイを使う場合**（例：[Magpie](https://github.com/yetone/magpie)）：`~/.sakana/providers.json` をゲートウェイに向けます。loopback プロバイダーには API キーは不要です。

## プロバイダーと設定

バックエンドは `~/.sakana/providers.json` の最初のプロバイダーを読み込みます（ファイルがなければ内蔵設定を使用）。環境変数で上書き可能：`SAKANA_HOME`、`SAKANA_BASE_URL`、`SAKANA_API_KEY`、`SAKANA_MODEL`。

### 例：ローカル Magpie ゲートウェイ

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

起動時に `GET /v1/models` からモデル一覧を更新し、ゲートウェイが返す先頭／既定モデルを使用します。loopback（`127.0.0.1`／`localhost`）プロバイダーではプレースホルダー API キーを自動使用してサインインのウェルカム画面をスキップします。古い app state に残った `fugu-max` も、現在のプロバイダーの最初のモデルへ自動的に置き換えられます。

### 主なパス

| パス | 用途 |
| --- | --- |
| `~/.sakana/config.toml` | グローバル設定（`[runtime.*]`：ツール、middleware、UI プラグイン、context） |
| `~/.sakana/providers.json` | 使用するモデルプロバイダー定義 |
| `~/.sakana/credentials.json` | 保存された API キー（ファイル認証情報ストア） |
| `~/.sakana/models.json` | プロバイダーのモデル一覧キャッシュ |
| `~/.sakana/sessions.db` | セッションインデックス（SQLite） |
| `~/.sakana/application-log.log` | アプリログ |
| `~/.local/share/ai.sakana.sakanacode/` | アプリデータ：state、UI plugin 設定、チャット別ワークスペース |
| `<project>/.sakana/sessions/*.jsonl` | プロジェクトのセッショントランスクリプト |
| `~/.sakana/custom.css` | 任意のカスタム UI CSS |

## UI プラグイン

デスクトップ UI はプラグインをサンドボックス iframe と `postMessage` JSON-RPC ブリッジで描画します。公式リリースの 4 プラグインを完全な HTML/JS バンドルごと内蔵しています：

| プラグイン | スロット | 用途 |
| --- | --- | --- |
| `@std/context-usage` | `chat.composer.toolbar` | Context 使用量リング |
| `@std/file-tree` | `app.panel.right` | ワークスペースのファイルツリーとプレビュータブ |
| `@std/quota` | `app.titlebar.actions` | アカウントの残高／使用量ポップオーバー |
| `@std/tool-results` | `chat.tool-result` | リッチなツール結果表示 |

Manifest は検証され（kind、API バージョン、surface パス、権限 grant、ワークスペースファイルポリシー、URL regex 許可リスト）、正規化 JSON として公開されます。ホストは次を強制します：

- `workspace.file.read`：セッションワークスペース内に限定し、拡張子・MIME・サイズ上限・シンボリックリンク脱出を検証
- `workspace.dir.list`、`workspace.path.copy`、`workspace.dir.open`、`workspace.file.open`、`workspace.file.export`
- `url.open`：manifest の `open_url_patterns` に一致する URL のみ
- 有効／無効状態は `~/.sakana/config.toml` の `[runtime.ui_plugins]` に保存（内蔵プラグインは無効化可能、削除不可）

有効なプラグインは `llm_instruction` を提供でき、`model.before_call` に登録された `@builtin/ui-plugin-instructions` middleware がシステムプロンプトへ注入します。

ユーザープラグインは `~/.sakana/config.toml` に記述します：

```toml
[runtime.ui_plugins]
plugins = [
  { manifest = "/path/to/plugin/manifest.toml", enabled = true }
]
```

## Linux サンドボックス

制限付き権限プロファイル（`Read only`、`Workspace Write`）はコアの Linux バックエンドを使用します：

- **Landlock**：ポリシールートへのファイルシステム規則（ホームは機密領域を除いて読み取り可、書き込みはワークスペース／git ルートのみ）
- **seccomp**：ネットワーク無効時にネットワークフィルタを適用
- **bubblewrap**：書き込み可能ルート内の保護ファイル（`.git/hooks` など）を読み取り専用マウントで保護
- `main()` の最初で `sakanacode_core::sandbox::enter()` を呼び、必要に応じて自身をサンドボックスの inner step として再実行
- `Full Access` は隔離を完全にバイパス

保護ファイルのないワークスペースは Landlock + seccomp のみで実行されます。

## 手動で再実装／追加した機能

Linux デスクトップバックエンドは公開されたデスクトップソース由来ではなく、フロントエンドの IPC 契約とオープンソースコアに基づいて実装されています：

- **Tauri コマンド層**：フロントエンドが呼ぶ全 71 コマンド（チャット、セッション、履歴、添付、プロバイダー／モデル、ツールモジュール、middleware パラメータ、ローカルファイル、UI プラグインホスト、app state、認証）
- **セッションランタイム**：会話のライフサイクル、セッション別ワークスペース対応、`sakanacode-event` ストリーミングブリッジ、トランスクリプト履歴、フォーク／削除／名前変更
- **認証**：`sakanacode-core::login::BrowserLogin` によるブラウザ loopback ログイン、認証情報保存、キャンセル
- **ローカルプロバイダー対応**：loopback プロバイダーのプレースホルダーキー、起動時のモデル一覧プリロード、古い既定モデルのサニタイズ（Magpie を設定だけで利用可能）
- **UI プラグインホスト**：内蔵 manifest／アセット、検証、権限強制、ワークスペースファイル隔離、ユーザープラグイン設定、`llm_instruction` middleware
- **Linux デスクトップ統合**：desktop entry、hicolor アイコン、tarball／deb／rpm パッケージスクリプト、GitHub Actions workflow、XDG ファイル／フォルダーオープン
- **サンドボックス起動統合**：bubblewrap inner-step re-exec に必要な `sandbox::enter()` 呼び出し

## macOS 版との違い

| 機能 | macOS 公式版 | 本 Linux リパック版 |
| --- | --- | --- |
| UI／フロントエンド | 公式バンドル | 同じ復元済みフロントエンドアセット |
| エージェントコア | プロセス内 Rust コア | `sakanacode-core 0.2.1` をプロセス内実行 |
| ウィンドウ装飾 | macOS オーバーレイタイトルバー | Linux ネイティブ装飾 + アプリ内タイトルバー |
| 自動更新 | macOS フィード向け Tauri updater | **無効**（`check_update` は更新なしを返す。Linux フィードなし） |
| テレメトリ | 上流エンドポイントへ機能／エラーテレメトリ送信 | **No-op**；設定はローカル保存のみで送信なし |
| フィードバック／問い合わせ | 上流 API | **No-op**（ネットワークなしで成功を返す） |
| クリップボードのファイルパス | NSPasteboard のファイル URL | **空リスト**；貼り付けはブラウザのファイル staging にフォールバック |
| Sidecar ヘルパー／macOS 権限 | App bundle + システム設定プライバシー | **利用不可**（`sidecar_app` は stub） |
| キー保存 | 任意で OS キーチェーン | ファイル認証情報 `~/.sakana/credentials.json` |
| クォータウィジェット（`@std/quota`） | Sakana quota API | プロバイダーが Sakana quota を返す場合のみ表示；Magpie／ローカルでは **unknown** |
| UI プラグイン | フルホスト | 4 内蔵プラグイン + ユーザープラグインのフルホスト。manifest 検証は互換実装でバイト単位一致ではない |
| ブラウザログイン | `console` OAuth callback | コアの loopback ログインで実装。キー不要のローカルゲートウェイでは不要（ウェルカム画面をスキップ） |
| コード署名 | 署名／公証済み | 未署名。Gatekeeper 相当なし |
| シェルサンドボックス | macOS Seatbelt（`sandbox-exec`） | Landlock + seccomp + bubblewrap |

## 既知の制限

- CI 成果物は **x86_64 Linux のみ**。ARM64 パッケージは未対応です。
- **非公式**：上流 API の挙動、UI plugin 検証ルール、将来のフロントエンド変更は本バックエンドと乖離する可能性があります。
- **自動更新なし**：新しいパッケージは手動で入れてください。
- **テレメトリ／フィードバック／問い合わせは送信しません**。
- **macOS sidecar 権限統合は未対応**です。
- **モデル表示名**はプロバイダーの model ID を使用します。モデル別 reasoning-level metadata はプロバイダー共通一覧に正規化されます。
- **Magpie のクォータ**は未統合のため、クォータプラグインにアカウント制限は表示されません。
- **プロジェクトなしのワークスペース**：プロジェクト未設定のチャットは `~/.local/share/ai.sakana.sakanacode/workspaces/<session-id>` の独立ワークスペースを使用します。
- **サンドボックス**はカーネル依存です。Landlock がない場合、制限モードはサンドボックス外で実行せずシェルコマンドを拒否します。

## ソースからビルド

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

フロントエンドは `frontend-dist/` にチェックイン済みのため、Node.js のビルド手順は不要です。

### ローカルでパッケージ作成

```bash
./scripts/package-linux.sh
```

成果物は `dist/` に出力されます：

- `sakana-code_0.2.1_amd64.deb`
- `sakana-code-0.2.1-1.x86_64.rpm`
- `sakana-code-0.2.1-linux-x86_64.tar.gz`

`.deb` には `dpkg-deb`、`.rpm` には `rpmbuild` が必要です。対応ツールがない形式は警告を出してスキップします。

### テスト

```bash
cd src-tauri
cargo test ui_plugin::tests -- --test-threads=1
```

## GitHub Actions でパッケージング

[`.github/workflows/release.yml`](.github/workflows/release.yml) が `ubuntu-22.04` 上で 3 種類の成果物をビルドします：

- **手動 dispatch** または **`v*` タグ**の push で起動
- WebKitGTK/GTK/Rust と `dpkg-deb`/`rpmbuild` をインストール
- `scripts/package-linux.sh` を実行
- `deb`、`rpm`、Arch `tar.gz` を `sakana-code-linux-x86_64` ワークフロー artifact としてアップロード
- タグ push 時は同じファイルを GitHub Release にも添付

## プライバシー

- リポジトリに個人設定、認証情報、API キー、ローカルパスは含まれていません。
- アプリは実行時に設定、認証情報、ログ、ワークスペースを標準の per-user XDG／`~/.sakana` の場所へ書き込みます。
- 本ビルドは利用テレメトリ、フィードバック、クラッシュレポートを**送信しません**。
- 外部通信は、設定したモデルプロバイダーと、明示的に開いた URL のみです。

## リポジトリ構成

```text
.
├── .github/workflows/release.yml   # CI パッケージング（deb、rpm、tar.gz）
├── frontend-dist/                  # 復元された Web UI（HTML/CSS/JS/フォント）
├── packaging/sakanacode.desktop    # Linux desktop entry
├── scripts/package-linux.sh        # ローカル／CI 用パッケージスクリプト
├── src-tauri/
│   ├── Cargo.toml / Cargo.lock
│   ├── build.rs
│   ├── capabilities/               # Tauri capability 権限
│   ├── embedded-ui-plugins/        # 4 つの内蔵 UI プラグイン manifest + HTML
│   ├── icons/                      # アプリアイコン
│   ├── src/
│   │   ├── main.rs                 # Tauri bootstrap、sandbox entry、middleware
│   │   ├── commands.rs             # IPC コマンド実装
│   │   ├── state.rs                # セッションランタイム + イベントブリッジ
│   │   ├── ui_plugin.rs            # UI プラグインホスト + ワークスペース隔離
│   │   └── helpers.rs              # パス、プロバイダー、モデル、ポリシー補助
│   └── tauri.conf.json
├── LICENSE
├── THIRD_PARTY_NOTICES.md
├── README.md
├── README.zh-TW.md
└── README.ja.md
```

## ライセンス

本リポジトリのファーストパーティソースは **Apache License 2.0**（[LICENSE](LICENSE)）です。上流リリースから復元したフロントエンドアセット、フォント、アイコン、内蔵 UI プラグインファイルはそれぞれの元ライセンスを維持します。第三者通知の一部は [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md) を参照してください。

<div align="center">
<sub>Rust、Tauri 2、オープンソースの <code>sakanacode-core</code> で構築 · 非公式 Linux リパック</sub>
</div>
