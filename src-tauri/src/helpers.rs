use std::borrow::Cow;
use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sakanacode_core::project_config::global_config_dir;
use sakanacode_core::{credentials, providers, CodedError};

pub const APP_IDENTIFIER: &str = "ai.sakana.sakanacode";
pub const VERSION: &str = "0.2.1";

/// Error shape the frontend understands: `{ message, error_code, params }`.
#[derive(Debug, Clone, Serialize)]
pub struct SakanaCodeError {
    pub message: String,
    pub error_code: String,
    pub params: Value,
}

impl SakanaCodeError {
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            error_code: "desktop.error".to_owned(),
            params: json!({}),
        }
    }

    pub fn coded(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            error_code: code.into(),
            params: json!({}),
        }
    }

    pub fn with_params(mut self, params: Value) -> Self {
        self.params = params;
        self
    }
}

impl std::fmt::Display for SakanaCodeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.message)
    }
}

impl std::error::Error for SakanaCodeError {}

impl From<anyhow::Error> for SakanaCodeError {
    fn from(error: anyhow::Error) -> Self {
        Self::new(format!("{error:#}"))
    }
}

impl From<std::io::Error> for SakanaCodeError {
    fn from(error: std::io::Error) -> Self {
        Self::new(error.to_string())
    }
}

impl From<serde_json::Error> for SakanaCodeError {
    fn from(error: serde_json::Error) -> Self {
        Self::new(error.to_string())
    }
}

impl From<tauri::Error> for SakanaCodeError {
    fn from(error: tauri::Error) -> Self {
        Self::new(error.to_string())
    }
}

impl From<String> for SakanaCodeError {
    fn from(message: String) -> Self {
        Self::new(message)
    }
}

impl From<&str> for SakanaCodeError {
    fn from(message: &str) -> Self {
        Self::new(message)
    }
}

impl From<sakanacode_core::session::OpenSessionError> for SakanaCodeError {
    fn from(error: sakanacode_core::session::OpenSessionError) -> Self {
        let code = error.code().into_owned();
        let params = Value::Object(error.params().into_owned());
        Self {
            message: error.to_string(),
            error_code: code,
            params,
        }
    }
}

impl From<sakanacode_core::project_config::ConfigError> for SakanaCodeError {
    fn from(error: sakanacode_core::project_config::ConfigError) -> Self {
        Self::new(error.to_string())
    }
}

/// Application data directory (`$XDG_DATA_HOME/ai.sakana.sakanode`, falling
/// back to `~/.local/share/ai.sakana.sakanode`).
pub fn app_data_dir() -> Result<PathBuf, SakanaCodeError> {
    let base = dirs::data_dir().ok_or_else(|| SakanaCodeError::new("no user data directory"))?;
    Ok(base.join(APP_IDENTIFIER))
}

pub fn ensure_data_dir() -> Result<PathBuf, SakanaCodeError> {
    let dir = app_data_dir()?;
    std::fs::create_dir_all(&dir)?;
    Ok(dir)
}

pub fn app_state_path() -> Result<PathBuf, SakanaCodeError> {
    Ok(ensure_data_dir()?.join("app_state.json"))
}

pub fn session_index_path() -> Result<PathBuf, SakanaCodeError> {
    Ok(ensure_data_dir()?.join("session_index.json"))
}

pub fn prefs_path() -> Result<PathBuf, SakanaCodeError> {
    Ok(ensure_data_dir()?.join("preferences.json"))
}

pub fn staging_dir() -> Result<PathBuf, SakanaCodeError> {
    let dir = ensure_data_dir()?.join("staging");
    std::fs::create_dir_all(&dir)?;
    Ok(dir)
}

pub fn sakana_home() -> PathBuf {
    global_config_dir().unwrap_or_else(|| {
        dirs::home_dir()
            .unwrap_or_else(|| PathBuf::from("."))
            .join(".sakana")
    })
}

pub fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), SakanaCodeError> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let tmp = path.with_extension(format!(
        "tmp-{}-{:x}",
        std::process::id(),
        unique_counter()
    ));
    std::fs::write(&tmp, bytes)?;
    std::fs::rename(&tmp, path)?;
    Ok(())
}

pub fn unique_counter() -> u64 {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    COUNTER.fetch_add(1, Ordering::Relaxed)
}

pub fn read_json<T: for<'de> Deserialize<'de>>(path: &Path) -> Option<T> {
    let text = std::fs::read_to_string(path).ok()?;
    serde_json::from_str(&text).ok()
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
pub struct Preferences {
    #[serde(default, rename = "usageTelemetryEnabled")]
    pub usage_telemetry_enabled: Option<bool>,
}

pub fn load_prefs() -> Preferences {
    prefs_path()
        .ok()
        .and_then(|path| read_json(&path))
        .unwrap_or_default()
}

pub fn save_prefs(prefs: &Preferences) -> Result<(), SakanaCodeError> {
    let path = prefs_path()?;
    write_atomic(&path, &serde_json::to_vec_pretty(prefs)?)
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
pub struct SessionIndex {
    #[serde(flatten)]
    pub workspaces: BTreeMap<String, String>,
}

pub fn load_session_index() -> SessionIndex {
    session_index_path()
        .ok()
        .and_then(|path| read_json(&path))
        .unwrap_or_default()
}

pub fn record_session_workspace(
    session_id: &str,
    cwd: &Path,
) -> Result<(), SakanaCodeError> {
    let mut index = load_session_index();
    let value = cwd.to_string_lossy().into_owned();
    if index.workspaces.get(session_id) == Some(&value) {
        return Ok(());
    }
    index.workspaces.insert(session_id.to_owned(), value);
    let path = session_index_path()?;
    write_atomic(&path, &serde_json::to_vec_pretty(&index)?)
}

pub fn forget_session_workspace(session_id: &str) {
    if let Ok(path) = session_index_path() {
        let mut index = load_session_index();
        if index.workspaces.remove(session_id).is_some() {
            if let Ok(bytes) = serde_json::to_vec_pretty(&index) {
                let _ = write_atomic(&path, &bytes);
            }
        }
    }
}

pub fn indexed_workspace(session_id: &str) -> Option<PathBuf> {
    load_session_index()
        .workspaces
        .get(session_id)
        .map(PathBuf::from)
}

pub fn load_app_state_value() -> Option<Value> {
    app_state_path().ok().and_then(|path| read_json(&path))
}

pub fn save_app_state_value(state: &Value) -> Result<(), SakanaCodeError> {
    let path = app_state_path()?;
    write_atomic(&path, &serde_json::to_vec_pretty(state)?)
}

pub fn project_path_for_id(project_id: &str) -> Option<PathBuf> {
    let state = load_app_state_value()?;
    let id = project_id.trim();
    if id.is_empty() {
        return None;
    }
    state
        .get("projects")?
        .as_array()?
        .iter()
        .find(|p| p.get("id").and_then(Value::as_str) == Some(id))
        .and_then(|p| p.get("path").and_then(Value::as_str))
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .map(PathBuf::from)
}

pub fn project_path_for_session(session_id: &str) -> Option<PathBuf> {
    let state = load_app_state_value()?;
    let sessions = state.get("sessions")?.as_array()?;
    let session = sessions
        .iter()
        .find(|s| s.get("id").and_then(Value::as_str) == Some(session_id))?;
    let project_id = session
        .get("projectId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|id| !id.is_empty())?;
    let projects = state.get("projects")?.as_array()?;
    projects
        .iter()
        .find(|p| p.get("id").and_then(Value::as_str) == Some(project_id))
        .and_then(|p| p.get("path").and_then(Value::as_str))
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .map(PathBuf::from)
}

pub fn sanitize_file_component(value: &str) -> String {
    let cleaned: String = value
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.') {
                c
            } else {
                '_'
            }
        })
        .collect();
    let trimmed = cleaned.trim_matches('.').to_owned();
    if trimmed.is_empty() {
        "session".to_owned()
    } else {
        trimmed
    }
}

/// Resolve (and create) the workspace for a session.
pub fn resolve_session_workspace(
    session_id: &str,
    project_path: Option<&str>,
) -> Result<PathBuf, SakanaCodeError> {
    if let Some(raw) = project_path.map(str::trim).filter(|p| !p.is_empty()) {
        let path = PathBuf::from(raw);
        let path = if path.is_absolute() {
            path
        } else {
            std::env::current_dir()?.join(path)
        };
        let path = std::path::absolute(&path).unwrap_or(path);
        if !path.is_dir() {
            return Err(SakanaCodeError::new(format!(
                "project directory does not exist: {}",
                path.display()
            )));
        }
        record_session_workspace(session_id, &path)?;
        return Ok(path);
    }
    if let Some(path) = indexed_workspace(session_id) {
        if path.is_dir() {
            return Ok(path);
        }
        let _ = std::fs::create_dir_all(&path);
        return Ok(path);
    }
    if let Some(path) = project_path_for_session(session_id) {
        if path.is_dir() {
            record_session_workspace(session_id, &path)?;
            return Ok(path);
        }
    }
    let path = ensure_data_dir()?
        .join("workspaces")
        .join(sanitize_file_component(session_id));
    std::fs::create_dir_all(&path)?;
    record_session_workspace(session_id, &path)?;
    Ok(path)
}

pub fn resolve_existing_session_workspace(session_id: &str) -> Option<PathBuf> {
    if let Some(path) = indexed_workspace(session_id) {
        if path.is_dir() {
            return Some(path);
        }
    }
    if let Some(path) = project_path_for_session(session_id) {
        if path.is_dir() {
            return Some(path);
        }
    }
    // Scan the workspaces directory for a transcript with this id.
    let data_dir = app_data_dir().ok()?;
    let workspaces = data_dir.join("workspaces");
    if let Ok(entries) = std::fs::read_dir(&workspaces) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.join(".sakana/sessions").join(format!("{session_id}.jsonl")).is_file() {
                return Some(path);
            }
        }
    }
    let default = workspaces.join(sanitize_file_component(session_id));
    if default
        .join(".sakana/sessions")
        .join(format!("{session_id}.jsonl"))
        .is_file()
    {
        return Some(default);
    }
    None
}

pub fn session_workspace_or_default(session_id: &str) -> Result<PathBuf, SakanaCodeError> {
    if let Some(path) = resolve_existing_session_workspace(session_id) {
        return Ok(path);
    }
    resolve_session_workspace(session_id, None)
}

/// Confinement policy for a permission profile id from the frontend.
pub fn policy_for_profile(profile: &str, cwd: &Path) -> sakanacode_core::policy::Policy {
    use sakanacode_core::policy::Policy;
    match profile.trim() {
        "read-only" => Policy::read_only(workspace_roots(cwd)).allow_network(true),
        "danger-full-access" | "full-access" | "full_access" => Policy::full_access(),
        _ => Policy::workspace_write(workspace_roots(cwd)).allow_network(true),
    }
}

/// Write roots: the cwd widened to its enclosing project (git repo top and,
/// for a linked worktree, the real gitdir and its commondir).
pub fn workspace_roots(cwd: &Path) -> Vec<PathBuf> {
    let mut roots = vec![cwd.to_path_buf()];
    for ancestor in cwd.ancestors() {
        let dotgit = ancestor.join(".git");
        if dotgit.is_dir() {
            roots.push(ancestor.to_path_buf());
            break;
        }
        if dotgit.is_file() {
            roots.push(ancestor.to_path_buf());
            if let Ok(pointer) = std::fs::read_to_string(&dotgit) {
                if let Some(raw) = pointer.strip_prefix("gitdir:") {
                    let gitdir = ancestor.join(raw.trim()).canonicalize().ok();
                    if let Some(gitdir) = gitdir {
                        if let Some(common) = gitdir
                            .join("commondir")
                            .is_file()
                            .then(|| std::fs::read_to_string(gitdir.join("commondir")).ok())
                            .flatten()
                            .and_then(|text| gitdir.join(text.trim()).canonicalize().ok())
                        {
                            roots.push(common);
                        }
                        roots.push(gitdir);
                    }
                }
            }
            break;
        }
    }
    roots
}

pub fn resolve_local_href(href: &str, project_id: Option<&str>) -> (PathBuf, Option<PathBuf>) {
    let raw = href.trim();
    let decoded = if let Some(rest) = raw.strip_prefix("file://") {
        let rest = rest.strip_prefix("localhost").unwrap_or(rest);
        percent_decode(rest)
    } else {
        raw.to_owned()
    };
    // Drop query/fragment for local filesystem access.
    let clean = decoded
        .split(['?', '#'])
        .next()
        .unwrap_or(&decoded)
        .to_owned();
    let project_root = project_id.and_then(project_path_for_id);
    let path = Path::new(&clean);
    let resolved = if path.is_absolute() {
        path.to_path_buf()
    } else if let Some(root) = &project_root {
        root.join(path)
    } else {
        std::env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("."))
            .join(path)
    };
    let resolved = std::path::absolute(&resolved).unwrap_or(resolved);
    (resolved, project_root)
}

pub fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hi = (bytes[i + 1] as char).to_digit(16);
            let lo = (bytes[i + 2] as char).to_digit(16);
            if let (Some(hi), Some(lo)) = (hi, lo) {
                out.push(((hi << 4) | lo) as u8);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

pub fn risky_open_extension(ext: &str) -> bool {
    matches!(
        ext.to_ascii_lowercase().as_str(),
        "app"
            | "appimage"
            | "bash"
            | "bat"
            | "cmd"
            | "com"
            | "command"
            | "desktop"
            | "exe"
            | "fish"
            | "msi"
            | "pl"
            | "ps1"
            | "py"
            | "rb"
            | "scr"
            | "sh"
            | "shar"
            | "terminal"
            | "vbs"
            | "zsh"
    )
}

pub fn open_with_default(path: &Path) -> Result<(), SakanaCodeError> {
    open::that_detached(path).map_err(|e| SakanaCodeError::new(format!("open {}: {e}", path.display())))
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelOption {
    pub id: String,
    pub model: String,
    pub display_name: String,
    pub description: String,
    pub is_default: bool,
    pub is_representative: bool,
    pub is_preferred: bool,
    pub context_window: u64,
    pub reasoning_efforts: Vec<String>,
}

pub fn model_options() -> Vec<ModelOption> {
    let ids = sakanacode_core::model_catalog::model_ids();
    let default_id = sakanacode_core::client::DEFAULT_MODEL;
    let has_default = ids.iter().any(|id| id == default_id);
    ids.iter()
        .enumerate()
        .map(|(index, id)| {
            let meta = sakanacode_core::model_catalog::lookup(id);
            ModelOption {
                id: id.clone(),
                model: id.clone(),
                display_name: id.clone(),
                description: String::new(),
                is_default: if has_default {
                    id == default_id
                } else {
                    index == 0
                },
                is_representative: sakanacode_core::model_catalog::is_representative(id),
                is_preferred: sakanacode_core::model_catalog::is_preferred(id),
                context_window: meta
                    .and_then(|m| m.context_window)
                    .unwrap_or(0),
                reasoning_efforts: sakanacode_core::model_catalog::reasoning_efforts(id),
            }
        })
        .collect()
}

pub fn json_to_toml_map(
    value: &Value,
) -> Result<BTreeMap<String, toml::Value>, SakanaCodeError> {
    let object = value
        .as_object()
        .ok_or_else(|| SakanaCodeError::new("parameters must be a JSON object"))?;
    let mut map = BTreeMap::new();
    for (key, val) in object {
        let toml_value = toml::Value::try_from(val.clone())
            .map_err(|e| SakanaCodeError::new(format!("invalid parameter {key}: {e}")))?;
        map.insert(key.clone(), toml_value);
    }
    Ok(map)
}

pub fn toml_map_to_json(map: &BTreeMap<String, toml::Value>) -> Value {
    let mut object = serde_json::Map::new();
    for (key, val) in map {
        if let Ok(json) = serde_json::to_value(val) {
            object.insert(key.clone(), json);
        }
    }
    Value::Object(object)
}

pub fn component_parameters_key(manifest: &str, target: &Option<Value>) -> String {
    match target {
        Some(Value::String(s)) if s.trim() == "self" => manifest.trim().to_owned(),
        Some(Value::String(s)) if !s.trim().is_empty() => s.trim().to_owned(),
        Some(Value::Object(map)) => map
            .get("id")
            .or_else(|| map.get("moduleId"))
            .or_else(|| map.get("target"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| manifest.trim().to_owned()),
        _ => manifest.trim().to_owned(),
    }
}

pub fn config_error(message: impl Into<String>) -> SakanaCodeError {
    SakanaCodeError::new(message)
}

pub fn os_str(s: &OsStr) -> Cow<'_, str> {
    s.to_string_lossy()
}

/// Shared handle to the core session index (SQLite).
pub type SharedSessionStore = Arc<sakanacode_core::session::store::SessionStore>;

pub fn open_session_store() -> SharedSessionStore {
    Arc::new(sakanacode_core::session::store::SessionStore::open_default())
}

pub fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

pub type SharedDataDir = Arc<Mutex<Option<PathBuf>>>;

/// Whether `url` points at a loopback HTTP endpoint (for example a local
/// model gateway such as Magpie). Local gateways generally accept requests
/// without an API key, so the desktop app supplies a placeholder key instead
/// of forcing the Sakana sign-in screen.
pub fn is_local_base_url(url: &str) -> bool {
    let url = url.trim().to_ascii_lowercase();
    const PREFIXES: &[&str] = &[
        "http://127.0.0.1",
        "http://localhost",
        "http://[::1]",
        "https://127.0.0.1",
        "https://localhost",
        "https://[::1]",
    ];
    PREFIXES.iter().any(|prefix| {
        url.strip_prefix(prefix)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with('/') || rest.starts_with(':'))
    })
}

pub fn provider_is_local() -> bool {
    is_local_base_url(&providers::active().resolved_base_url())
}

/// The API key requests use: environment override, else the stored
/// credential, else a placeholder for a local loopback provider.
pub fn effective_api_key() -> String {
    let provider = providers::active();
    if let Some(key) = provider.api_key_from_env() {
        return key;
    }
    if let Some(key) = credentials::load_api_key() {
        if !key.trim().is_empty() {
            return key.trim().to_owned();
        }
    }
    if is_local_base_url(&provider.resolved_base_url()) {
        "local".to_owned()
    } else {
        String::new()
    }
}

pub fn active_default_model() -> Option<String> {
    let ids = sakanacode_core::model_catalog::model_ids();
    if ids.is_empty() {
        return None;
    }
    model_options()
        .into_iter()
        .find(|model| model.is_default)
        .map(|model| model.model)
        .or_else(|| ids.first().cloned())
}
