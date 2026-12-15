//! Embedded and user-provided UI plugin support (`kind = "ui.plugin"`).
//!
//! The desktop frontend renders UI plugins in sandboxed iframes and talks to
//! them over a postMessage bridge. This module is the backend half of that
//! bridge: manifest discovery/validation, normalized manifests for the
//! frontend, asset serving, enable/disable configuration, and the confined
//! workspace commands a plugin may call.

use std::future::Future;
use std::path::{Component, Path, PathBuf};
use std::pin::Pin;

use base64::Engine as _;
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sakanacode_core::middleware::audit::MiddlewarePointAudit;
use sakanacode_core::middleware::{
    Middleware, MiddlewareAction, MiddlewareEventPayload, MiddlewareState,
    MiddlewareTurnContext, POINT_MODEL_BEFORE_CALL,
};
use sakanacode_core::project_config::{
    global_config_path, load_runtime_section, resolve_manifest_path, save_runtime_section,
};

use crate::helpers::{resolve_session_workspace, SakanaCodeError};

const UI_PLUGIN_KIND: &str = "ui.plugin";
const SUPPORTED_API_VERSION: &str = "1.0.0";
const DEFAULT_BOOT_TIMEOUT_MS: u64 = 2000;
const MIN_BOOT_TIMEOUT_MS: u64 = 100;
const MAX_BOOT_TIMEOUT_MS: u64 = 10_000;
const MAX_ASSET_BYTES: u64 = 16 * 1024 * 1024;
const MAX_DIR_ENTRIES: usize = 2000;

// ── Embedded plugins ──────────────────────────────────────────────────────

pub struct EmbeddedUiPlugin {
    pub manifest_key: &'static str,
    pub manifest_toml: &'static str,
    pub assets: &'static [(&'static str, &'static str)],
}

pub static EMBEDDED_UI_PLUGINS: &[EmbeddedUiPlugin] = &[
    EmbeddedUiPlugin {
        manifest_key: "@std/ui/context_usage/manifest.toml",
        manifest_toml: include_str!(
            "../embedded-ui-plugins/context-usage/manifest.toml"
        ),
        assets: &[(
            "ui/usage.html",
            include_str!("../embedded-ui-plugins/context-usage/ui/usage.html"),
        )],
    },
    EmbeddedUiPlugin {
        manifest_key: "@std/ui/file_tree/manifest.toml",
        manifest_toml: include_str!("../embedded-ui-plugins/file-tree/manifest.toml"),
        assets: &[(
            "ui/tree.html",
            include_str!("../embedded-ui-plugins/file-tree/ui/tree.html"),
        )],
    },
    EmbeddedUiPlugin {
        manifest_key: "@std/ui/quota/manifest.toml",
        manifest_toml: include_str!("../embedded-ui-plugins/quota/manifest.toml"),
        assets: &[(
            "ui/quota.html",
            include_str!("../embedded-ui-plugins/quota/ui/quota.html"),
        )],
    },
    EmbeddedUiPlugin {
        manifest_key: "@std/ui/tool_results/manifest.toml",
        manifest_toml: include_str!("../embedded-ui-plugins/tool-results/manifest.toml"),
        assets: &[(
            "ui/result.html",
            include_str!("../embedded-ui-plugins/tool-results/ui/result.html"),
        )],
    },
];

fn embedded_plugin(manifest_key: &str) -> Option<&'static EmbeddedUiPlugin> {
    EMBEDDED_UI_PLUGINS
        .iter()
        .find(|plugin| plugin.manifest_key == manifest_key)
}

// ── Raw manifest (TOML on disk) ───────────────────────────────────────────

#[derive(Debug, Clone, Deserialize, Default)]
#[serde(default)]
struct RawManifest {
    name: String,
    version: Option<String>,
    description: Option<String>,
    kind: Option<String>,
    api_version: Option<String>,
    llm_instruction: Option<String>,
    contributes: RawContributes,
    permissions: RawPermissions,
    limits: RawLimits,
}

#[derive(Debug, Clone, Deserialize, Default)]
#[serde(default)]
struct RawContributes {
    surfaces: Vec<RawSurface>,
}

#[derive(Debug, Clone, Deserialize, Default)]
#[serde(default)]
struct RawSurface {
    slot: String,
    entry: String,
    title: Option<String>,
    target: Option<String>,
    popover: Option<bool>,
    width: Option<u32>,
    #[serde(rename = "match")]
    match_rules: Option<Value>,
}

#[derive(Debug, Clone, Deserialize, Default)]
#[serde(default)]
struct RawPermissions {
    host_api: Vec<String>,
    open_url_patterns: Vec<String>,
    workspace_files: Vec<RawWorkspaceFilePermission>,
}

#[derive(Debug, Clone, Deserialize, Default)]
#[serde(default)]
struct RawWorkspaceFilePermission {
    operations: Vec<String>,
    extensions: Vec<String>,
    mime_types: Vec<String>,
    max_bytes: Option<u64>,
}

#[derive(Debug, Clone, Deserialize, Default)]
#[serde(default)]
struct RawLimits {
    boot_timeout_ms: Option<u64>,
}

// ── Normalized manifest (frontend JSON + backend enforcement) ─────────────

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UiPluginManifest {
    pub name: String,
    pub version: String,
    pub description: Option<String>,
    pub kind: String,
    pub api_version: String,
    /// Capability grants the frontend bridge checks (`events.subscribe:*`,
    /// `workspace.dir.list`, `url.open`, …).
    pub permissions: Vec<String>,
    pub surfaces: Vec<UiPluginSurface>,
    pub workspace_files: Vec<UiPluginWorkspaceFilePermission>,
    pub open_url_patterns: Vec<String>,
    pub limits: UiPluginLimits,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub llm_instruction: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UiPluginSurface {
    pub slot: String,
    pub entry: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    #[serde(rename = "match", skip_serializing_if = "Option::is_none")]
    pub match_rules: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub popover: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub width: Option<u32>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UiPluginLimits {
    pub boot_timeout_ms: u64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UiPluginWorkspaceFilePermission {
    pub operations: Vec<String>,
    pub extensions: Vec<String>,
    pub mime_types: Vec<String>,
    pub max_bytes: u64,
}

impl UiPluginManifest {
    fn from_toml(text: &str) -> Result<Self, String> {
        let raw: RawManifest = toml::from_str(text).map_err(|e| e.to_string())?;
        let name = raw.name.trim().to_owned();
        if name.is_empty() {
            return Err("name is required".to_owned());
        }
        let kind = raw.kind.unwrap_or_default().trim().to_owned();
        if kind != UI_PLUGIN_KIND {
            return Err(format!("kind must be \"{UI_PLUGIN_KIND}\", got {kind:?}"));
        }
        let version = raw
            .version
            .map(|v| v.trim().to_owned())
            .filter(|v| !v.is_empty())
            .ok_or_else(|| "version is required".to_owned())?;
        let api_version = raw
            .api_version
            .map(|v| v.trim().to_owned())
            .filter(|v| !v.is_empty())
            .unwrap_or_else(|| SUPPORTED_API_VERSION.to_owned());
        if api_version != SUPPORTED_API_VERSION {
            return Err(format!(
                "api_version {api_version:?} is not supported by this host (expected {SUPPORTED_API_VERSION:?})"
            ));
        }

        if raw.contributes.surfaces.is_empty() {
            return Err("contributes.surfaces must contain at least one surface".to_owned());
        }
        let mut surfaces = Vec::with_capacity(raw.contributes.surfaces.len());
        for surface in raw.contributes.surfaces {
            let slot = surface.slot.trim().to_owned();
            if slot.is_empty() {
                return Err("surface slot is required".to_owned());
            }
            let entry = safe_relative_path(&surface.entry)
                .map_err(|e| format!("surface entry path: {}", e.message))?;
            if entry.is_empty() || entry == "manifest.toml" {
                return Err("surface entry is required".to_owned());
            }
            if let Some(target) = surface.target.as_deref() {
                let target = target.trim();
                if target.is_empty() {
                    return Err("surface configuration target must not be empty".to_owned());
                }
            }
            if let Some(width) = surface.width {
                if width == 0 || width > 2000 {
                    return Err("surface width is out of range".to_owned());
                }
            }
            surfaces.push(UiPluginSurface {
                slot,
                entry,
                title: surface.title,
                target: surface.target,
                match_rules: surface.match_rules,
                popover: surface.popover,
                width: surface.width,
            });
        }

        // Capability grants declared through host_api, validated against the
        // set the frontend bridge understands.
        let mut grants = Vec::new();
        for capability in &raw.permissions.host_api {
            let capability = capability.trim();
            if !known_host_api(capability) {
                return Err(format!("unknown host_api capability {capability:?}"));
            }
            if !grants.iter().any(|g: &String| g == capability) {
                grants.push(capability.to_owned());
            }
        }

        let mut workspace_files = Vec::new();
        for policy in &raw.permissions.workspace_files {
            if policy.operations.is_empty() {
                return Err("workspace_files operations must not be empty".to_owned());
            }
            let mut operations = Vec::new();
            for operation in &policy.operations {
                let operation = operation.trim();
                if !matches!(operation, "read" | "export" | "write") {
                    return Err(format!("unknown workspace file operation {operation:?}"));
                }
                if !operations.iter().any(|o: &String| o == operation) {
                    operations.push(operation.to_owned());
                }
            }
            let mut extensions = Vec::new();
            for extension in &policy.extensions {
                let extension = extension.trim().trim_start_matches('.').to_ascii_lowercase();
                if extension.is_empty()
                    || !(extension == "*"
                        || extension
                            .chars()
                            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '+' | '-')))
                {
                    return Err(format!("invalid workspace file extension {extension:?}"));
                }
                extensions.push(extension);
            }
            if extensions.is_empty() {
                return Err("workspace_files extensions must not be empty".to_owned());
            }
            let mut mime_types = Vec::new();
            for mime in &policy.mime_types {
                let mime = mime.trim().to_ascii_lowercase();
                if mime.is_empty()
                    || !(mime == "*"
                        || mime == "*/*"
                        || (mime.contains('/')
                            && mime
                                .chars()
                                .all(|c| c.is_ascii_alphanumeric()
                                    || matches!(c, '/' | '*' | '+' | '-' | '.' | '_'))))
                {
                    return Err(format!("invalid workspace file MIME type {mime:?}"));
                }
                mime_types.push(mime);
            }
            if mime_types.is_empty() {
                return Err("workspace_files mime_types must not be empty".to_owned());
            }
            let max_bytes = policy.max_bytes.unwrap_or(8 * 1024 * 1024);
            if max_bytes == 0 || max_bytes > 64 * 1024 * 1024 {
                return Err("workspace file max_bytes must be between 1 and 67108864".to_owned());
            }
            workspace_files.push(UiPluginWorkspaceFilePermission {
                operations,
                extensions,
                mime_types,
                max_bytes,
            });
        }

        if grants
            .iter()
            .any(|g| g == "workspace.file.read" || g == "workspace.file.export")
            && workspace_files.is_empty()
        {
            return Err(
                "host_api capability \"workspace.file.read\"/\"workspace.file.export\" requires a workspace_files policy"
                    .to_owned(),
            );
        }
        if workspace_files
            .iter()
            .any(|p| p.operations.iter().any(|o| o == "read"))
            && !grants.iter().any(|g| g == "workspace.file.read")
        {
            grants.push("workspace.file.read".to_owned());
        }
        if workspace_files
            .iter()
            .any(|p| p.operations.iter().any(|o| o == "export"))
            && !grants.iter().any(|g| g == "workspace.file.export")
        {
            grants.push("workspace.file.export".to_owned());
        }

        if raw.permissions.open_url_patterns.len() > 32 {
            return Err("open_url_patterns may contain at most 32 entries".to_owned());
        }
        let mut open_url_patterns = Vec::new();
        for pattern in &raw.permissions.open_url_patterns {
            if pattern.is_empty() || pattern.len() > 4096 {
                return Err("each open_url_pattern must be between 1 and 4096 bytes".to_owned());
            }
            Regex::new(pattern)
                .map_err(|e| format!("invalid open_url_pattern {pattern:?}: {e}"))?;
            open_url_patterns.push(pattern.clone());
        }
        if !open_url_patterns.is_empty() && !grants.iter().any(|g| g == "url.open") {
            grants.push("url.open".to_owned());
        }
        if grants.iter().any(|g| g == "url.open") && open_url_patterns.is_empty() {
            return Err("host_api capability \"url.open\" requires open_url_patterns".to_owned());
        }

        let boot_timeout_ms = raw
            .limits
            .boot_timeout_ms
            .unwrap_or(DEFAULT_BOOT_TIMEOUT_MS)
            .clamp(MIN_BOOT_TIMEOUT_MS, MAX_BOOT_TIMEOUT_MS);

        Ok(Self {
            name,
            version,
            description: raw.description,
            kind,
            api_version,
            permissions: grants,
            surfaces,
            workspace_files,
            open_url_patterns,
            limits: UiPluginLimits { boot_timeout_ms },
            llm_instruction: raw
                .llm_instruction
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty()),
        })
    }

    pub fn has_grant(&self, grant: &str) -> bool {
        self.permissions.iter().any(|g| g == grant)
    }

    pub fn permits_external_url(&self, url: &str) -> bool {
        let url = url.trim();
        let scheme_ok = url.starts_with("https://") || url.starts_with("http://");
        if !scheme_ok {
            return false;
        }
        self.open_url_patterns.iter().any(|pattern| {
            Regex::new(pattern)
                .map(|re| re.is_match(url))
                .unwrap_or(false)
        })
    }

    fn permits_workspace_file(
        &self,
        operation: &str,
        extension: &str,
        mime: &str,
    ) -> Option<u64> {
        let extension = extension.trim_start_matches('.').to_ascii_lowercase();
        let mime = mime.to_ascii_lowercase();
        self.workspace_files
            .iter()
            .filter(|policy| policy.operations.iter().any(|o| o == operation))
            .filter(|policy| {
                policy
                    .extensions
                    .iter()
                    .any(|e| e == "*" || e.eq_ignore_ascii_case(&extension))
            })
            .filter(|policy| policy.mime_types.iter().any(|m| mime_matches(m, &mime)))
            .map(|policy| policy.max_bytes)
            .max()
    }

    fn workspace_file_size_limit(&self, operation: &str) -> u64 {
        self.workspace_files
            .iter()
            .filter(|policy| policy.operations.iter().any(|o| o == operation))
            .map(|policy| policy.max_bytes)
            .max()
            .unwrap_or(0)
    }
}

fn known_host_api(capability: &str) -> bool {
    if let Some(event) = capability.strip_prefix("events.subscribe:") {
        return !event.trim().is_empty();
    }
    matches!(
        capability,
        "session.read"
            | "message.read"
            | "quota.read"
            | "url.open"
            | "storage"
            | "menu.popup"
            | "composer.write"
            | "config.read"
            | "config.write"
            | "tool-result.read"
            | "workspace.dir.list"
            | "workspace.dir.open"
            | "workspace.file.open"
            | "workspace.path.copy"
            | "workspace.file.read"
            | "workspace.file.export"
    )
}

fn mime_matches(pattern: &str, mime: &str) -> bool {
    let pattern = pattern.to_ascii_lowercase();
    let mime = mime.to_ascii_lowercase();
    if pattern == "*" || pattern == "*/*" || pattern == mime {
        return true;
    }
    if let Some(prefix) = pattern.strip_suffix("/*") {
        return mime
            .split_once('/')
            .is_some_and(|(kind, _)| kind == prefix);
    }
    false
}

// ── Plugin configuration (`[runtime.ui_plugins]` in config.toml) ──────────

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct UiPluginsConfig {
    #[serde(default)]
    pub plugins: Vec<UiPluginEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UiPluginEntry {
    /// Embedded manifest key (`@std/ui/…/manifest.toml`) or a path to a
    /// user plugin's `manifest.toml`.
    pub manifest: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
}

fn config_file_path() -> Option<PathBuf> {
    global_config_path()
}

fn config_base_dir() -> PathBuf {
    config_file_path()
        .and_then(|path| path.parent().map(Path::to_path_buf))
        .unwrap_or_else(crate::helpers::sakana_home)
}

fn load_config() -> UiPluginsConfig {
    let Some(path) = config_file_path() else {
        return UiPluginsConfig::default();
    };
    match load_runtime_section::<UiPluginsConfig>(&path, "ui_plugins") {
        Ok(Some(config)) => config,
        Ok(None) => UiPluginsConfig::default(),
        Err(error) => {
            log::warn!("ui_plugins config: {error}");
            UiPluginsConfig::default()
        }
    }
}

fn save_config(config: &UiPluginsConfig) -> Result<(), SakanaCodeError> {
    let path = config_file_path().ok_or_else(|| {
        SakanaCodeError::new("no home directory for the sakanacode config")
    })?;
    save_runtime_section(&path, "ui_plugins", config)
        .map_err(|e| SakanaCodeError::new(format!("save ui_plugins config: {e}")))
}

// ── Resolved plugin records ───────────────────────────────────────────────

#[derive(Debug, Clone)]
pub struct PluginRecord {
    /// Stable id the frontend passes back as `manifest` (`manifestPath`).
    pub manifest_key: String,
    pub embedded: bool,
    pub manifest_dir: Option<PathBuf>,
    pub manifest: Option<UiPluginManifest>,
    pub error: Option<String>,
    pub enabled: bool,
}

impl PluginRecord {
    pub fn display_name(&self) -> String {
        self.manifest
            .as_ref()
            .map(|m| m.name.clone())
            .unwrap_or_else(|| self.manifest_key.clone())
    }
}

pub fn load_plugins() -> Vec<PluginRecord> {
    let config = load_config();
    let base_dir = config_base_dir();
    let mut records: Vec<PluginRecord> = Vec::new();

    for embedded in EMBEDDED_UI_PLUGINS {
        let enabled = config
            .plugins
            .iter()
            .rev()
            .find(|entry| entry.manifest == embedded.manifest_key)
            .map_or(true, |entry| entry.enabled);
        let (manifest, error) = match UiPluginManifest::from_toml(embedded.manifest_toml) {
            Ok(manifest) => (Some(manifest), None),
            Err(error) => (None, Some(error)),
        };
        records.push(PluginRecord {
            manifest_key: embedded.manifest_key.to_owned(),
            embedded: true,
            manifest_dir: None,
            manifest,
            error,
            enabled,
        });
    }

    for entry in &config.plugins {
        if embedded_plugin(&entry.manifest).is_some() {
            continue;
        }
        let manifest_path = resolve_manifest_path(&base_dir, Path::new(&entry.manifest));
        let manifest_key = manifest_path.to_string_lossy().into_owned();
        if records.iter().any(|record| record.manifest_key == manifest_key) {
            continue;
        }
        let (manifest, error) = match std::fs::read_to_string(&manifest_path) {
            Ok(text) => match UiPluginManifest::from_toml(&text) {
                Ok(manifest) => (Some(manifest), None),
                Err(error) => (None, Some(error)),
            },
            Err(error) => (
                None,
                Some(format!("read manifest {}: {error}", manifest_path.display())),
            ),
        };
        records.push(PluginRecord {
            manifest_key,
            embedded: false,
            manifest_dir: manifest_path.parent().map(Path::to_path_buf),
            manifest,
            error,
            enabled: entry.enabled,
        });
    }

    records
}

fn find_entry_index(config: &UiPluginsConfig, key: &str) -> Option<usize> {
    let base = config_base_dir();
    let key_path = Path::new(key);
    config.plugins.iter().position(|entry| {
        entry.manifest == key
            || resolve_manifest_path(&base, Path::new(&entry.manifest)) == key_path
    })
}

pub fn set_enabled(manifest_key: &str, enabled: bool) -> Result<(), SakanaCodeError> {
    let plugins = load_plugins();
    if !plugins.iter().any(|p| p.manifest_key == manifest_key) {
        return Err(SakanaCodeError::new(format!(
            "unknown UI plugin: {manifest_key}"
        )));
    }
    let mut config = load_config();
    if let Some(index) = find_entry_index(&config, manifest_key) {
        config.plugins[index].enabled = enabled;
    } else {
        config.plugins.push(UiPluginEntry {
            manifest: manifest_key.to_owned(),
            enabled,
        });
    }
    save_config(&config)
}

pub fn remove(manifest_key: &str) -> Result<(), SakanaCodeError> {
    let plugins = load_plugins();
    let Some(plugin) = plugins.iter().find(|p| p.manifest_key == manifest_key) else {
        return Err(SakanaCodeError::new(format!(
            "unknown UI plugin: {manifest_key}"
        )));
    };
    if plugin.embedded {
        return Err(SakanaCodeError::new(
            "embedded UI plugins cannot be removed; disable them instead",
        ));
    }
    let mut config = load_config();
    let Some(index) = find_entry_index(&config, manifest_key) else {
        return Err(SakanaCodeError::new("UI plugin is not listed in config"));
    };
    config.plugins.remove(index);
    save_config(&config)
}

fn enabled_plugin(manifest_key: &str) -> Result<PluginRecord, SakanaCodeError> {
    let plugins = load_plugins();
    let Some(plugin) = plugins.into_iter().find(|p| p.manifest_key == manifest_key) else {
        return Err(SakanaCodeError::new(format!(
            "unknown UI plugin: {manifest_key}"
        )));
    };
    if !plugin.enabled {
        return Err(SakanaCodeError::new(format!(
            "UI plugin {manifest_key} is not enabled"
        )));
    }
    if plugin.manifest.is_none() {
        let error = plugin.error.unwrap_or_else(|| "invalid manifest".to_owned());
        return Err(SakanaCodeError::new(format!(
            "invalid UI plugin manifest: {error}"
        )));
    }
    Ok(plugin)
}

// ── Frontend views ────────────────────────────────────────────────────────

pub fn frontend_config() -> Value {
    let plugins: Vec<Value> = load_plugins()
        .into_iter()
        .map(|plugin| {
            json!({
                "manifestPath": plugin.manifest_key,
                "enabled": plugin.enabled,
                "manifest": plugin.manifest,
                "error": plugin.error,
            })
        })
        .collect();
    json!({ "plugins": plugins })
}

pub fn package_rows() -> Vec<Value> {
    load_plugins()
        .into_iter()
        .map(|plugin| {
            let manifest = plugin.manifest.as_ref();
            json!({
                "kind": "ui",
                "name": manifest.map(|m| m.name.clone()).unwrap_or_else(|| plugin.display_name()),
                "version": manifest.map(|m| m.version.clone()),
                "description": manifest.and_then(|m| m.description.clone()),
                "manifest": plugin.manifest_key,
                "embedded": plugin.embedded,
                "enabled": plugin.enabled,
                "error": plugin.error,
            })
        })
        .collect()
}

// ── Asset serving ─────────────────────────────────────────────────────────

pub fn read_asset(manifest_key: &str, path: &str) -> Result<Value, SakanaCodeError> {
    let plugin = enabled_plugin(manifest_key)?;
    let rel = safe_relative_path(path).map_err(|e| {
        SakanaCodeError::new(format!("asset path {}: {}", path, e.message))
    })?;
    if rel.is_empty() {
        return Err(SakanaCodeError::new("asset path is required"));
    }

    let bytes: Vec<u8> = if let Some(embedded) = embedded_plugin(&plugin.manifest_key) {
        if rel == "manifest.toml" {
            embedded.manifest_toml.as_bytes().to_vec()
        } else {
            let Some((_, content)) = embedded.assets.iter().find(|(p, _)| *p == rel) else {
                return Err(SakanaCodeError::new(format!(
                    "asset {rel:?} is not bundled with this standard UI plugin"
                )));
            };
            content.as_bytes().to_vec()
        }
    } else {
        let Some(dir) = plugin.manifest_dir.as_ref() else {
            return Err(SakanaCodeError::new("plugin manifest has no parent directory"));
        };
        let dir = std::fs::canonicalize(dir)
            .map_err(|e| SakanaCodeError::new(format!("resolve plugin directory: {e}")))?;
        let candidate = dir.join(&rel);
        let candidate = std::fs::canonicalize(&candidate)
            .map_err(|e| SakanaCodeError::new(format!("read asset {rel:?}: {e}")))?;
        if !candidate.starts_with(&dir) {
            return Err(SakanaCodeError::new("asset path escapes the plugin directory"));
        }
        let meta = std::fs::metadata(&candidate)
            .map_err(|e| SakanaCodeError::new(format!("stat asset: {e}")))?;
        if !meta.is_file() {
            return Err(SakanaCodeError::new("asset is not a regular file"));
        }
        if meta.len() > MAX_ASSET_BYTES {
            return Err(SakanaCodeError::new("asset exceeds size limit"));
        }
        std::fs::read(&candidate)
            .map_err(|e| SakanaCodeError::new(format!("read asset: {e}")))?
    };

    let content = base64::engine::general_purpose::STANDARD.encode(&bytes);
    Ok(json!({
        "mimeType": mime_for(&rel),
        "base64": content,
    }))
}

pub fn safe_relative_path(input: &str) -> Result<String, SakanaCodeError> {
    if input.contains('\0') {
        return Err(SakanaCodeError::new("path contains NUL"));
    }
    let path = Path::new(input.trim());
    if path.is_absolute() {
        return Err(SakanaCodeError::new("path must be relative"));
    }
    let mut parts = Vec::new();
    for component in path.components() {
        match component {
            Component::Normal(part) => {
                let Some(part) = part.to_str() else {
                    return Err(SakanaCodeError::new("path contains non-UTF8 components"));
                };
                parts.push(part.to_owned());
            }
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(SakanaCodeError::new("path escapes the allowed directory"));
            }
        }
    }
    Ok(parts.join("/"))
}

fn mime_for(path: &str) -> &'static str {
    let ext = Path::new(path)
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    match ext.as_str() {
        "html" | "htm" => "text/html",
        "js" | "mjs" => "text/javascript",
        "css" => "text/css",
        "json" => "application/json",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "woff" => "font/woff",
        "woff2" => "font/woff2",
        "ttf" => "font/ttf",
        "otf" => "font/otf",
        "txt" | "md" => "text/plain",
        "wasm" => "application/wasm",
        _ => "application/octet-stream",
    }
}

// ── Workspace-confined commands ───────────────────────────────────────────

fn resolve_workspace(
    session_id: &str,
    project_path: Option<&str>,
) -> Result<PathBuf, SakanaCodeError> {
    let workspace = resolve_session_workspace(session_id, project_path)?;
    std::fs::canonicalize(&workspace)
        .map_err(|e| SakanaCodeError::new(format!("resolve workspace: {e}")))
}

fn resolve_confined_path(
    workspace: &Path,
    rel: &str,
    allow_root: bool,
) -> Result<(PathBuf, String), SakanaCodeError> {
    let normalized = safe_relative_path(rel)?;
    if normalized.is_empty() {
        if allow_root {
            return Ok((workspace.to_path_buf(), normalized));
        }
        return Err(SakanaCodeError::new("path is required"));
    }
    let candidate = workspace.join(&normalized);
    let canonical = std::fs::canonicalize(&candidate)
        .map_err(|e| SakanaCodeError::new(format!("resolve {}: {e}", normalized)))?;
    if !canonical.starts_with(workspace) {
        return Err(SakanaCodeError::new("path escapes the session workspace"));
    }
    Ok((canonical, normalized))
}

pub fn read_session_file(
    manifest_key: &str,
    path: &str,
    session_id: &str,
    project_path: Option<&str>,
) -> Result<Value, SakanaCodeError> {
    let plugin = enabled_plugin(manifest_key)?;
    let manifest = plugin
        .manifest
        .as_ref()
        .ok_or_else(|| SakanaCodeError::new("invalid UI plugin manifest"))?;
    if !manifest.has_grant("workspace.file.read") {
        return Err(SakanaCodeError::new(
            "workspace.file.read is not granted to this plugin",
        ));
    }
    let workspace = resolve_workspace(session_id, project_path)?;
    let (file, _) = resolve_confined_path(&workspace, path, false)?;
    let meta = std::fs::metadata(&file)
        .map_err(|e| SakanaCodeError::new(format!("stat file: {e}")))?;
    if !meta.is_file() {
        return Err(SakanaCodeError::new("path is not a file"));
    }
    let extension = file
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let size = meta.len();
    let limit = manifest
        .workspace_file_size_limit("read")
        .max(1);
    if size > limit {
        return Err(SakanaCodeError::new(format!(
            "workspace file exceeds the plugin's {limit}-byte limit"
        )));
    }
    let bytes = std::fs::read(&file)
        .map_err(|e| SakanaCodeError::new(format!("read file: {e}")))?;
    let sniffed = file_format::FileFormat::from_bytes(&bytes).media_type().to_owned();
    let mime = sniffed.to_ascii_lowercase();
    if manifest
        .permits_workspace_file("read", &extension, &mime)
        .is_none()
    {
        return Err(SakanaCodeError::new(format!(
            "workspace file {path:?} is not granted for content type {mime:?}"
        )));
    }
    let name = file
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("file")
        .to_owned();
    let base64 = base64::engine::general_purpose::STANDARD.encode(&bytes);
    Ok(json!({
        "name": name,
        "mimeType": mime,
        "size": size,
        "base64": base64,
    }))
}

pub fn list_session_dir(
    manifest_key: &str,
    path: &str,
    session_id: &str,
    project_path: Option<&str>,
) -> Result<Value, SakanaCodeError> {
    let plugin = enabled_plugin(manifest_key)?;
    let manifest = plugin
        .manifest
        .as_ref()
        .ok_or_else(|| SakanaCodeError::new("invalid UI plugin manifest"))?;
    if !manifest.has_grant("workspace.dir.list") {
        return Err(SakanaCodeError::new(
            "workspace.dir.list is not granted to this plugin",
        ));
    }
    let workspace = resolve_workspace(session_id, project_path)?;
    let (dir, normalized) = resolve_confined_path(&workspace, path, true)?;
    let meta = std::fs::metadata(&dir)
        .map_err(|e| SakanaCodeError::new(format!("stat directory: {e}")))?;
    if !meta.is_dir() {
        return Err(SakanaCodeError::new("path is not a directory"));
    }
    let mut entries: Vec<(bool, String, String)> = Vec::new();
    let mut truncated = false;
    let reader = std::fs::read_dir(&dir)
        .map_err(|e| SakanaCodeError::new(format!("list directory: {e}")))?;
    for entry in reader.flatten() {
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        if entries.len() >= MAX_DIR_ENTRIES {
            truncated = true;
            break;
        }
        let is_dir = entry
            .file_type()
            .map(|t| t.is_dir())
            .unwrap_or(false);
        let entry_path = if normalized.is_empty() {
            name.clone()
        } else {
            format!("{normalized}/{name}")
        };
        entries.push((is_dir, name, entry_path));
    }
    entries.sort_by(|a, b| {
        b.0.cmp(&a.0)
            .then_with(|| a.1.to_lowercase().cmp(&b.1.to_lowercase()))
    });
    let entries: Vec<Value> = entries
        .into_iter()
        .map(|(is_dir, name, path)| {
            json!({ "name": name, "path": path, "isDir": is_dir })
        })
        .collect();
    Ok(json!({
        "path": normalized,
        "entries": entries,
        "truncated": truncated,
    }))
}

pub fn session_path(
    manifest_key: &str,
    path: &str,
    session_id: &str,
    project_path: Option<&str>,
    relative: bool,
) -> Result<String, SakanaCodeError> {
    let plugin = enabled_plugin(manifest_key)?;
    let manifest = plugin
        .manifest
        .as_ref()
        .ok_or_else(|| SakanaCodeError::new("invalid UI plugin manifest"))?;
    if !manifest.has_grant("workspace.path.copy") {
        return Err(SakanaCodeError::new(
            "workspace.path.copy is not granted to this plugin",
        ));
    }
    let workspace = resolve_workspace(session_id, project_path)?;
    let (resolved, normalized) = resolve_confined_path(&workspace, path, true)?;
    if relative {
        if normalized.is_empty() {
            Ok(".".to_owned())
        } else {
            Ok(normalized)
        }
    } else {
        Ok(resolved.to_string_lossy().into_owned())
    }
}

pub fn open_session_dir(
    manifest_key: &str,
    path: &str,
    session_id: &str,
    project_path: Option<&str>,
) -> Result<(), SakanaCodeError> {
    let plugin = enabled_plugin(manifest_key)?;
    let manifest = plugin
        .manifest
        .as_ref()
        .ok_or_else(|| SakanaCodeError::new("invalid UI plugin manifest"))?;
    if !manifest.has_grant("workspace.dir.open") {
        return Err(SakanaCodeError::new(
            "workspace.dir.open is not granted to this plugin",
        ));
    }
    let workspace = resolve_workspace(session_id, project_path)?;
    let (dir, _) = resolve_confined_path(&workspace, path, true)?;
    if !dir.is_dir() {
        return Err(SakanaCodeError::new("path is not a directory"));
    }
    crate::helpers::open_with_default(&dir)
}

pub fn open_session_file(
    manifest_key: &str,
    path: &str,
    session_id: &str,
    project_path: Option<&str>,
) -> Result<(), SakanaCodeError> {
    let plugin = enabled_plugin(manifest_key)?;
    let manifest = plugin
        .manifest
        .as_ref()
        .ok_or_else(|| SakanaCodeError::new("invalid UI plugin manifest"))?;
    if !manifest.has_grant("workspace.file.open") {
        return Err(SakanaCodeError::new(
            "workspace.file.open is not granted to this plugin",
        ));
    }
    let workspace = resolve_workspace(session_id, project_path)?;
    let (file, _) = resolve_confined_path(&workspace, path, false)?;
    if !file.is_file() {
        return Err(SakanaCodeError::new("path is not a file"));
    }
    crate::helpers::open_with_default(&file)
}

pub fn open_url(manifest_key: &str, url: &str) -> Result<(), SakanaCodeError> {
    let plugin = enabled_plugin(manifest_key)?;
    let manifest = plugin
        .manifest
        .as_ref()
        .ok_or_else(|| SakanaCodeError::new("invalid UI plugin manifest"))?;
    if !manifest.has_grant("url.open") {
        return Err(SakanaCodeError::new("url.open is not granted to this plugin"));
    }
    let url = url.trim();
    if url.is_empty() || url.len() > 4096 {
        return Err(SakanaCodeError::new("url is empty or too long"));
    }
    if !manifest.permits_external_url(url) {
        return Err(SakanaCodeError::new(
            "external URL is not allowed by this plugin's manifest",
        ));
    }
    open::that_detached(url)
        .map_err(|e| SakanaCodeError::new(format!("open url: {e}")))
}

/// Resolve the file a plugin wants to export, using the same confinement as
/// returns `(source, suggested_name)`.
pub fn export_source(
    manifest_key: &str,
    path: &str,
    session_id: &str,
    project_path: Option<&str>,
) -> Result<(PathBuf, String), SakanaCodeError> {
    let plugin = enabled_plugin(manifest_key)?;
    let manifest = plugin
        .manifest
        .as_ref()
        .ok_or_else(|| SakanaCodeError::new("invalid UI plugin manifest"))?;
    if !manifest.has_grant("workspace.file.export") {
        return Err(SakanaCodeError::new(
            "workspace.file.export is not granted to this plugin",
        ));
    }
    let workspace = resolve_workspace(session_id, project_path)?;
    let (file, _) = resolve_confined_path(&workspace, path, false)?;
    if !file.is_file() {
        return Err(SakanaCodeError::new("path is not a file"));
    }
    let extension = file
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let bytes = std::fs::read(&file)
        .map_err(|e| SakanaCodeError::new(format!("read file: {e}")))?;
    let mime = file_format::FileFormat::from_bytes(&bytes)
        .media_type()
        .to_ascii_lowercase();
    if manifest
        .permits_workspace_file("export", &extension, &mime)
        .is_none()
    {
        return Err(SakanaCodeError::new(format!(
            "workspace file {path:?} is not granted for content type {mime:?}"
        )));
    }
    let name = file
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("file")
        .to_owned();
    Ok((file, name))
}

// ── LLM instructions from active plugins ──────────────────────────────────

pub fn active_instructions() -> Vec<(String, String)> {
    load_plugins()
        .into_iter()
        .filter(|plugin| plugin.enabled)
        .filter_map(|plugin| {
            let manifest = plugin.manifest?;
            let instruction = manifest.llm_instruction?;
            (!instruction.trim().is_empty()).then(|| (manifest.name, instruction))
        })
        .collect()
}

pub struct UiPluginPromptMiddleware;

impl Middleware for UiPluginPromptMiddleware {
    fn id(&self) -> &str {
        "@builtin/ui-plugin-instructions"
    }

    fn handles(&self, point: &str) -> bool {
        point == POINT_MODEL_BEFORE_CALL
    }

    fn priority(&self) -> i64 {
        100
    }

    fn description(&self) -> &str {
        "append instructions for active GUI plugins"
    }

    fn invoke_one(
        &self,
        _point: &str,
        _context: &MiddlewareTurnContext<'_>,
        _payload: MiddlewareEventPayload,
        _state: &mut MiddlewareState,
        _audit: &mut MiddlewarePointAudit,
    ) -> Pin<Box<dyn Future<Output = Vec<MiddlewareAction>> + Send>> {
        Box::pin(async move {
            let instructions = active_instructions();
            if instructions.is_empty() {
                return Vec::new();
            }
            let mut content = String::from(
                "This paragraph is injected by a front-end component of this agent. \
                 The UI is equipped with the following plugins. You may follow the \
                 instructions below to leverage the UI plugins' features, or choose \
                 not to:",
            );
            for (name, instruction) in instructions {
                content.push_str(&format!("\n\n### {name}\n{}", instruction.trim()));
            }
            let mut actions = Vec::new();
            if let Ok(action) = serde_json::from_value::<MiddlewareAction>(json!({
                "type": "model.system.append",
                "content": content,
            })) {
                actions.push(action);
            }
            actions
        })
    }
}


#[cfg(test)]
mod tests {
    use super::*;

    const FILE_TREE_KEY: &str = "@std/ui/file_tree/manifest.toml";
    const CONTEXT_USAGE_KEY: &str = "@std/ui/context_usage/manifest.toml";
    const QUOTA_KEY: &str = "@std/ui/quota/manifest.toml";
    const TOOL_RESULTS_KEY: &str = "@std/ui/tool_results/manifest.toml";

    #[allow(unused_unsafe)]
    fn set_env(key: &str, value: &str) {
        unsafe {
            std::env::set_var(key, value);
        }
    }

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "sakanacode-ui-plugin-{tag}-{}-{}",
            std::process::id(),
            crate::helpers::now_ms()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn embedded_manifests_parse_with_expected_grants_and_surfaces() {
        let context = UiPluginManifest::from_toml(EMBEDDED_UI_PLUGINS[0].manifest_toml).unwrap();
        assert_eq!(context.name, "@std/context-usage");
        assert_eq!(context.permissions, vec!["events.subscribe:token_usage"]);
        assert_eq!(context.surfaces[0].slot, "chat.composer.toolbar");
        assert_eq!(context.surfaces[0].entry, "ui/usage.html");
        assert_eq!(context.limits.boot_timeout_ms, 2000);

        let tree = UiPluginManifest::from_toml(EMBEDDED_UI_PLUGINS[1].manifest_toml).unwrap();
        assert_eq!(tree.name, "@std/file-tree");
        assert!(tree.has_grant("workspace.file.read"));
        assert!(tree.has_grant("workspace.dir.list"));
        assert!(tree.has_grant("workspace.path.copy"));
        assert!(tree.has_grant("session.read"));
        assert!(tree.llm_instruction.is_some());
        assert_eq!(tree.surfaces[0].slot, "app.panel.right");

        let quota = UiPluginManifest::from_toml(EMBEDDED_UI_PLUGINS[2].manifest_toml).unwrap();
        assert_eq!(quota.name, "@std/quota");
        assert!(quota.has_grant("url.open"));
        assert!(quota.permits_external_url("https://console.sakana.ai/billing?tab=payAsYouGo"));
        assert!(!quota.permits_external_url("https://example.com/"));
        assert!(!quota.permits_external_url("javascript:alert(1)"));

        let results = UiPluginManifest::from_toml(EMBEDDED_UI_PLUGINS[3].manifest_toml).unwrap();
        assert_eq!(results.name, "@std/tool-results");
        assert!(results.has_grant("tool-result.read"));
        assert_eq!(results.surfaces.len(), 8);
        assert_eq!(results.surfaces[0].entry, "ui/result.html");
    }

    #[test]
    fn safe_relative_path_rejects_escapes_and_absolute_paths() {
        assert_eq!(safe_relative_path("ui/usage.html").unwrap(), "ui/usage.html");
        assert_eq!(safe_relative_path("./a/./b").unwrap(), "a/b");
        assert_eq!(safe_relative_path("").unwrap(), "");
        assert!(safe_relative_path("/etc/passwd").is_err());
        assert!(safe_relative_path("../secret").is_err());
        assert!(safe_relative_path("a/../../secret").is_err());
        assert!(safe_relative_path("a\0b").is_err());
    }

    #[test]
    fn rejected_manifests_fail_closed() {
        assert!(UiPluginManifest::from_toml("name = \"x\"\nversion = \"1\"\nkind = \"ui.plugin\"\napi_version = \"1.0.0\"\n[[contributes.surfaces]]\nslot = \"s\"\nentry = \"../escape.html\"\n").is_err());
        assert!(UiPluginManifest::from_toml("name = \"x\"\nversion = \"1\"\nkind = \"ui.plugin\"\napi_version = \"1.0.0\"\n[[contributes.surfaces]]\nslot = \"s\"\nentry = \"a.html\"\n[permissions]\nhost_api = [\"workspace.file.read\"]\n").is_err());
        assert!(UiPluginManifest::from_toml("name = \"x\"\nversion = \"1\"\nkind = \"middleware\"\napi_version = \"1.0.0\"\n[[contributes.surfaces]]\nslot = \"s\"\nentry = \"a.html\"\n").is_err());
        assert!(UiPluginManifest::from_toml("name = \"x\"\nversion = \"1\"\nkind = \"ui.plugin\"\napi_version = \"9.9.9\"\n[[contributes.surfaces]]\nslot = \"s\"\nentry = \"a.html\"\n").is_err());
        assert!(UiPluginManifest::from_toml("name = \"x\"\nversion = \"1\"\nkind = \"ui.plugin\"\napi_version = \"1.0.0\"\n[[contributes.surfaces]]\nslot = \"s\"\nentry = \"a.html\"\n[permissions]\nhost_api = [\"url.open\"]\n").is_err());
    }

    #[test]
    fn ui_plugin_host_roundtrip() {
        let root = temp_dir("roundtrip");
        let sakana_home = root.join("sakana");
        let data_home = root.join("data");
        std::fs::create_dir_all(&sakana_home).unwrap();
        std::fs::create_dir_all(&data_home).unwrap();
        set_env("SAKANA_HOME", sakana_home.to_str().unwrap());
        set_env("XDG_DATA_HOME", data_home.to_str().unwrap());

        // All four embedded plugins are discovered and enabled by default.
        let plugins = load_plugins();
        assert_eq!(plugins.len(), 4);
        assert!(plugins.iter().all(|p| p.enabled && p.manifest.is_some()));
        assert_eq!(plugins[0].manifest_key, CONTEXT_USAGE_KEY);
        assert_eq!(plugins[1].manifest_key, FILE_TREE_KEY);
        assert_eq!(plugins[2].manifest_key, QUOTA_KEY);
        assert_eq!(plugins[3].manifest_key, TOOL_RESULTS_KEY);

        // Frontend config shape.
        let config = frontend_config();
        let entries = config["plugins"].as_array().unwrap();
        assert_eq!(entries.len(), 4);
        assert_eq!(entries[0]["manifestPath"], CONTEXT_USAGE_KEY);
        assert_eq!(entries[0]["enabled"], true);
        assert_eq!(entries[0]["manifest"]["limits"]["bootTimeoutMs"], 2000);
        assert_eq!(
            entries[0]["manifest"]["surfaces"][0]["slot"],
            "chat.composer.toolbar"
        );

        // Embedded assets are served with their MIME type.
        let asset = read_asset(CONTEXT_USAGE_KEY, "ui/usage.html").unwrap();
        assert_eq!(asset["mimeType"], "text/html");
        let html = base64::engine::general_purpose::STANDARD
            .decode(asset["base64"].as_str().unwrap())
            .unwrap();
        let html = String::from_utf8(html).unwrap();
        assert!(html.starts_with("<!doctype html>"));
        let tree_asset = read_asset(FILE_TREE_KEY, "ui/tree.html").unwrap();
        let tree_html = base64::engine::general_purpose::STANDARD
            .decode(tree_asset["base64"].as_str().unwrap())
            .unwrap();
        assert!(String::from_utf8(tree_html).unwrap().contains("</html>"));
        assert!(read_asset(FILE_TREE_KEY, "../manifest.toml").is_err());

        // Workspace commands are confined and gated by manifest grants.
        let workspace = root.join("workspace");
        std::fs::create_dir_all(workspace.join("sub")).unwrap();
        std::fs::write(workspace.join("hello.txt"), b"hello world").unwrap();
        std::fs::write(workspace.join("sub").join("inner.txt"), b"inner").unwrap();
        let outside = root.join("secret.txt");
        std::fs::write(&outside, b"top secret").unwrap();

        let listed = list_session_dir(
            FILE_TREE_KEY,
            "",
            "s1",
            Some(workspace.to_str().unwrap()),
        )
        .unwrap();
        let entries = listed["entries"].as_array().unwrap();
        assert!(entries.iter().any(|e| e["name"] == "hello.txt" && e["path"] == "hello.txt" && e["isDir"] == false));
        assert!(entries.iter().any(|e| e["name"] == "sub" && e["path"] == "sub" && e["isDir"] == true));
        let nested = list_session_dir(
            FILE_TREE_KEY,
            "sub",
            "s1",
            Some(workspace.to_str().unwrap()),
        )
        .unwrap();
        let nested_entries = nested["entries"].as_array().unwrap();
        assert!(nested_entries
            .iter()
            .any(|e| e["name"] == "inner.txt" && e["path"] == "sub/inner.txt"));
        assert_eq!(listed["truncated"], false);

        let file = read_session_file(
            FILE_TREE_KEY,
            "hello.txt",
            "s1",
            Some(workspace.to_str().unwrap()),
        )
        .unwrap();
        assert_eq!(file["name"], "hello.txt");
        assert_eq!(file["mimeType"], "text/plain");
        assert_eq!(file["size"], 11);
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(file["base64"].as_str().unwrap())
            .unwrap();
        assert_eq!(bytes, b"hello world");

        assert!(read_session_file(
            FILE_TREE_KEY,
            "../secret.txt",
            "s1",
            Some(workspace.to_str().unwrap())
        )
        .is_err());
        assert!(read_session_file(
            CONTEXT_USAGE_KEY,
            "hello.txt",
            "s1",
            Some(workspace.to_str().unwrap())
        )
        .is_err());

        let path = session_path(
            FILE_TREE_KEY,
            "sub/inner.txt",
            "s1",
            Some(workspace.to_str().unwrap()),
            true,
        )
        .unwrap();
        assert_eq!(path, "sub/inner.txt");
        let path_abs = session_path(
            FILE_TREE_KEY,
            "hello.txt",
            "s1",
            Some(workspace.to_str().unwrap()),
            false,
        )
        .unwrap();
        assert!(Path::new(&path_abs).is_absolute());

        // Disallowed URL fails before trying to launch a browser.
        assert!(open_url(QUOTA_KEY, "https://example.com/").is_err());
        assert!(open_url(CONTEXT_USAGE_KEY, "https://console.sakana.ai/billing").is_err());

        // User plugins are listed under [runtime.ui_plugins].
        let user_dir = root.join("user-plugin");
        std::fs::create_dir_all(user_dir.join("ui")).unwrap();
        std::fs::write(
            user_dir.join("manifest.toml"),
            r#"name = "@test/hello"
version = "0.1.0"
description = "Test UI plugin"
kind = "ui.plugin"
api_version = "1.0.0"

[[contributes.surfaces]]
slot = "chat.composer.toolbar"
entry = "ui/hello.html"
title = "Hello"

[permissions]
host_api = ["storage"]

[limits]
boot_timeout_ms = 1500
"#,
        )
        .unwrap();
        std::fs::write(user_dir.join("ui").join("hello.html"), "<!doctype html><html><body>hi</body></html>").unwrap();
        let user_manifest = user_dir.join("manifest.toml");
        let user_key = user_manifest.to_string_lossy().into_owned();
        save_config(&UiPluginsConfig {
            plugins: vec![UiPluginEntry {
                manifest: user_key.clone(),
                enabled: true,
            }],
        })
        .unwrap();
        let with_user = load_plugins();
        assert_eq!(with_user.len(), 5);
        let user = with_user.iter().find(|p| p.manifest_key == user_key).unwrap();
        assert!(user.enabled && !user.embedded);
        assert_eq!(user.manifest.as_ref().unwrap().name, "@test/hello");
        let user_asset = read_asset(&user_key, "ui/hello.html").unwrap();
        assert_eq!(user_asset["mimeType"], "text/html");

        // Creating a package view lists both middleware and UI plugins.
        let rows = package_rows();
        assert_eq!(rows.len(), 4 + 1);
        assert!(rows.iter().all(|row| row["kind"] == "ui"));

        // Enable/disable persisted to [runtime.ui_plugins].
        set_enabled(FILE_TREE_KEY, false).unwrap();
        let after_disable = load_plugins();
        assert!(!after_disable
            .iter()
            .find(|p| p.manifest_key == FILE_TREE_KEY)
            .unwrap()
            .enabled);
        assert!(active_instructions().is_empty());
        set_enabled(FILE_TREE_KEY, true).unwrap();
        assert_eq!(active_instructions().len(), 1);
        assert!(remove(CONTEXT_USAGE_KEY).is_err());
        remove(&user_key).unwrap();
        let after_remove = load_plugins();
        assert_eq!(after_remove.len(), 4);
        assert!(!after_remove.iter().any(|p| p.manifest_key == user_key));

        // The middleware action used for llm_instruction injection parses.
        let action: Result<MiddlewareAction, _> = serde_json::from_value(json!({
            "type": "model.system.append",
            "content": "plugin instructions",
        }));
        assert!(action.is_ok());

        let _ = std::fs::remove_dir_all(&root);
    }
}
