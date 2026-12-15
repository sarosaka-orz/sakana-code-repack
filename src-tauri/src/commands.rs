use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;

use base64::Engine as _;
use serde::Deserialize;
use serde_json::{json, Value};
use sakanacode_core::middleware;
use sakanacode_core::project_config::{
    global_config_path, ComponentParametersConfig, ToolActivation, ToolServiceActivation,
};
use sakanacode_core::protocol::Attachment;
use sakanacode_core::session::client::UserInputOptions;
use sakanacode_core::tools::catalog::tool_modules as catalog_tool_modules;
use sakanacode_core::tools::wasm::{AuthAction, run_auth_action};
use sakanacode_core::transcript::{self, Record};
use sakanacode_core::{attachments, credentials, model_catalog, providers};
use tauri::{AppHandle, Manager, State};
use tokio_util::sync::CancellationToken;

use crate::helpers::{
    active_default_model, app_data_dir, component_parameters_key, json_to_toml_map,
    load_app_state_value, load_prefs, model_options, open_with_default, project_path_for_id,
    record_session_workspace,
    resolve_existing_session_workspace, resolve_local_href, resolve_session_workspace,
    risky_open_extension, sakana_home, sanitize_file_component, save_app_state_value, save_prefs,
    staging_dir, toml_map_to_json, unique_counter, write_atomic, SakanaCodeError,
};
use crate::state::{close_entry, AppState, SessionRequest};

#[derive(Debug, Clone, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct RefreshModelsRequest {
    #[serde(default)]
    pub api_key: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectArg {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub path: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SendChatRequest {
    #[serde(flatten)]
    pub session: SessionRequest,
    #[serde(default)]
    pub client_message_id: String,
    #[serde(default)]
    pub try_steering: bool,
    #[serde(default)]
    pub prompt: String,
    #[serde(default)]
    pub is_cmd: bool,
    #[serde(default)]
    pub attachments: Vec<Attachment>,
}

fn current_api_key() -> String {
    crate::helpers::effective_api_key()
}

fn config_path_or_err() -> Result<PathBuf, SakanaCodeError> {
    let path = global_config_path()
        .ok_or_else(|| SakanaCodeError::new("no home directory for the sakanacode config"))?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    Ok(path)
}

// ── App / account ─────────────────────────────────────────────────────────

#[tauri::command]
pub async fn app_defaults() -> Result<Value, SakanaCodeError> {
    let provider = providers::active();
    let console_url = provider.sakana_console_url().map(|url| url.into_owned());
    Ok(json!({
        "endpoint": provider.resolved_base_url(),
        "apiKey": current_api_key(),
        "consoleUrl": console_url,
    }))
}

#[tauri::command]
pub async fn auth_login(state: State<'_, AppState>) -> Result<Value, SakanaCodeError> {
    let console = providers::active()
        .sakana_console_url()
        .map(|url| url.into_owned())
        .ok_or_else(|| {
            SakanaCodeError::coded(
                "login.not_supported",
                "current provider does not support browser login",
            )
        })?;
    let token = CancellationToken::new();
    {
        *state.login_cancel.lock().expect("login lock poisoned") = Some(token.clone());
    }
    let login = sakanacode_core::login::BrowserLogin::start(&console)
        .await
        .map_err(|e| SakanaCodeError::coded("login.start_session", format!("{e:#}")))?;
    sakanacode_core::login::open_browser(&login.url);
    let result = tokio::select! {
        callback = login.finish() => callback
            .map_err(|e| SakanaCodeError::coded("login.timeout", format!("{e:#}"))),
        _ = token.cancelled() => Err(SakanaCodeError::coded("login.cancelled", "Login was cancelled")),
    };
    {
        *state.login_cancel.lock().expect("login lock poisoned") = None;
    }
    let callback = result?;
    credentials::store_api_key(&callback.api_key)
        .map_err(|e| SakanaCodeError::coded("login.store_key", format!("{e:#}")))?;
    let promotion_credit = callback
        .extra
        .get("promotion_credit")
        .cloned()
        .unwrap_or(Value::Null);
    Ok(json!({
        "apiKey": callback.api_key,
        "promotionCredit": promotion_credit,
    }))
}

#[tauri::command]
pub async fn auth_cancel_login(state: State<'_, AppState>) -> Result<Value, SakanaCodeError> {
    if let Some(token) = state
        .login_cancel
        .lock()
        .expect("login lock poisoned")
        .take()
    {
        token.cancel();
    }
    Ok(Value::Null)
}

#[tauri::command]
pub async fn auth_logout() -> Result<Value, SakanaCodeError> {
    credentials::delete_api_key()
        .map_err(|e| SakanaCodeError::coded("login.logout", format!("{e:#}")))?;
    Ok(Value::Null)
}

#[tauri::command]
pub async fn set_api_key(api_key: String) -> Result<Value, SakanaCodeError> {
    let key = api_key.trim();
    if key.is_empty() {
        credentials::delete_api_key()
            .map_err(|e| SakanaCodeError::coded("login.store_key", format!("{e:#}")))?;
    } else {
        credentials::store_api_key(key)
            .map_err(|e| SakanaCodeError::coded("login.store_key", format!("{e:#}")))?;
    }
    Ok(Value::Null)
}

// ── Models / quota / runtime options ──────────────────────────────────────

#[tauri::command]
pub async fn refresh_models(request: RefreshModelsRequest) -> Result<Value, SakanaCodeError> {
    let key = if request.api_key.trim().is_empty() {
        current_api_key()
    } else {
        request.api_key.trim().to_owned()
    };
    model_catalog::refresh(&key)
        .await
        .map_err(|e| SakanaCodeError::new(format!("{e}")))?;
    Ok(serde_json::to_value(model_options())?)
}

#[tauri::command]
pub async fn provider_quota() -> Result<Value, SakanaCodeError> {
    let provider = providers::active();
    let quota = provider.quota(&current_api_key()).await;
    Ok(serde_json::to_value(quota)?)
}

async fn ensure_models_loaded() -> Vec<crate::helpers::ModelOption> {
    let mut models = model_options();
    if models.is_empty() {
        let key = current_api_key();
        if !key.is_empty()
            && tokio::time::timeout(
                std::time::Duration::from_secs(3),
                model_catalog::refresh(&key),
            )
            .await
            .is_ok_and(|result| result.is_ok())
        {
            models = model_options();
        }
    }
    models
}

#[tauri::command]
pub async fn runtime_options() -> Result<Value, SakanaCodeError> {
    let models = ensure_models_loaded().await;
    Ok(json!({
        "models": models,
        "permissionProfiles": [],
        "engineOptions": [],
        "reasoningEffortOptions": [],
    }))
}

// ── Persisted app state & sessions ────────────────────────────────────────

fn sanitize_saved_models(state: &mut Value) {
    let models = model_options();
    if models.is_empty() {
        return;
    }
    let Some(default_model) = active_default_model() else {
        return;
    };
    let known: Vec<&str> = models.iter().map(|model| model.model.as_str()).collect();
    if let Some(sessions) = state.get_mut("sessions").and_then(Value::as_array_mut) {
        for session in sessions {
            let Some(object) = session.as_object_mut() else {
                continue;
            };
            let stale = object
                .get("model")
                .and_then(Value::as_str)
                .is_some_and(|model| !model.is_empty() && !known.contains(&model));
            if stale {
                object.insert("model".to_owned(), json!(default_model));
            }
        }
    }
    if let Some(settings) = state.get_mut("settings").and_then(Value::as_object_mut) {
        let stale = settings
            .get("model")
            .and_then(Value::as_str)
            .is_some_and(|model| !model.is_empty() && !known.contains(&model));
        if stale {
            settings.insert("model".to_owned(), json!(default_model));
        }
    }
}

#[tauri::command]
pub async fn load_app_state() -> Result<Value, SakanaCodeError> {
    let mut state = load_app_state_value().unwrap_or(Value::Null);
    if !state.is_null() {
        let models = ensure_models_loaded().await;
        if !models.is_empty() {
            sanitize_saved_models(&mut state);
        }
    }
    Ok(state)
}

#[tauri::command]
pub async fn save_app_state(state: Value) -> Result<Value, SakanaCodeError> {
    save_app_state_value(&state)?;
    Ok(Value::Null)
}

#[tauri::command]
pub async fn open_chat_session(
    app: AppHandle,
    state: State<'_, AppState>,
    request: SessionRequest,
) -> Result<Value, SakanaCodeError> {
    state.ensure_session(&app, &request).await?;
    Ok(Value::Null)
}

#[tauri::command]
pub async fn send_chat_message(
    app: AppHandle,
    state: State<'_, AppState>,
    request: SendChatRequest,
) -> Result<Value, SakanaCodeError> {
    let handle = state.ensure_session(&app, &request.session).await?;
    let kept = attachments::keep(
        &handle.cwd,
        &request.session.session_id,
        request.attachments,
    )
    .map_err(|e| SakanaCodeError::new(format!("{e:#}")))?;
    let options = UserInputOptions {
        attachments: kept.clone(),
        client_message_id: request.client_message_id,
        try_steering: request.try_steering,
        is_cmd: request.is_cmd,
    };
    handle
        .submitter
        .user_input_with_options(request.prompt, options);
    Ok(serde_json::to_value(kept)?)
}

#[tauri::command]
pub async fn trust_project_prompts(signature: String) -> Result<Value, SakanaCodeError> {
    sakanacode_core::session::trust_signature(&signature)
        .map_err(|e| SakanaCodeError::coded("session.trust_failed", e.to_string()))?;
    Ok(Value::Null)
}

#[tauri::command]
pub async fn session_history(
    session_id: String,
) -> Result<Value, SakanaCodeError> {
    let Some(cwd) = resolve_existing_session_workspace(&session_id) else {
        return Ok(json!([]));
    };
    let path = transcript::session_file_path(&cwd, &session_id);
    if !path.is_file() {
        return Ok(json!([]));
    }
    let events = transcript::history_events(&path)
        .map_err(|e| SakanaCodeError::new(format!("{e:#}")))?;
    Ok(serde_json::to_value(events)?)
}

#[tauri::command]
pub async fn interrupt_chat(
    state: State<'_, AppState>,
    session_id: String,
) -> Result<Value, SakanaCodeError> {
    if let Some(handle) = state.handle(&session_id) {
        handle.submitter.interrupt();
    }
    Ok(Value::Null)
}

#[tauri::command]
pub async fn start_steering_message(
    state: State<'_, AppState>,
    session_id: String,
    client_message_id: String,
) -> Result<Value, SakanaCodeError> {
    if let Some(handle) = state.handle(&session_id) {
        handle.submitter.start_steering(client_message_id);
    }
    Ok(Value::Null)
}

#[tauri::command]
pub async fn stop_steering_message(
    state: State<'_, AppState>,
    session_id: String,
    client_message_id: String,
) -> Result<Value, SakanaCodeError> {
    if let Some(handle) = state.handle(&session_id) {
        handle.submitter.stop_steering(client_message_id);
    }
    Ok(Value::Null)
}

#[tauri::command]
pub async fn rename_session(
    state: State<'_, AppState>,
    session_id: String,
    name: String,
) -> Result<Value, SakanaCodeError> {
    state
        .store
        .rename(&session_id, &name)
        .map_err(|e| SakanaCodeError::new(format!("{e:#}")))?;
    Ok(json!(name.trim()))
}

#[tauri::command]
pub async fn delete_session(
    state: State<'_, AppState>,
    session_id: String,
) -> Result<Value, SakanaCodeError> {
    if let Some(entry) = state.remove_session(&session_id) {
        close_entry(entry).await;
    }
    if let Some(cwd) = resolve_existing_session_workspace(&session_id) {
        let _ = transcript::remove_session_files(&cwd, &session_id);
    }
    let _ = state.store.delete(&session_id);
    crate::helpers::forget_session_workspace(&session_id);
    Ok(Value::Null)
}

#[tauri::command]
pub async fn fork_session(
    state: State<'_, AppState>,
    source_id: String,
    new_id: String,
    prior_user_count: usize,
) -> Result<Value, SakanaCodeError> {
    let source_cwd = resolve_existing_session_workspace(&source_id)
        .ok_or_else(|| SakanaCodeError::new(format!("source session {source_id} was not found")))?;
    let data_dir = app_data_dir()?;
    let source_default = data_dir
        .join("workspaces")
        .join(sanitize_file_component(&source_id));
    let target_cwd = if source_cwd == source_default {
        let path = data_dir
            .join("workspaces")
            .join(sanitize_file_component(&new_id));
        std::fs::create_dir_all(&path)?;
        path
    } else {
        source_cwd.clone()
    };
    record_session_workspace(&new_id, &target_cwd)?;

    let source_path = transcript::session_file_path(&source_cwd, &source_id);
    let records = transcript::read_records(&source_path)
        .map_err(|e| SakanaCodeError::new(format!("{e:#}")))?;

    let mut history = Vec::new();
    let mut users = 0usize;
    for record in records {
        let is_user = matches!(
            &record,
            Record::Message { message, .. } if message.is_user_input()
        );
        if is_user && users >= prior_user_count {
            break;
        }
        if matches!(&record, Record::Queue { .. } | Record::Accepted { .. }) {
            continue;
        }
        if is_user {
            users += 1;
        }
        history.push(record);
    }

    for record in &mut history {
        let messages = match record {
            Record::Message { message, .. } => std::slice::from_mut(message),
            Record::Compaction { replacement, .. } => replacement.as_mut_slice(),
            _ => &mut [],
        };
        for message in messages {
            if let Err(error) =
                attachments::fork(&source_cwd, &source_id, &target_cwd, &new_id, message)
            {
                log::warn!("fork attachment copy failed: {error:#}");
            }
        }
    }

    let target_path = transcript::session_file_path(&target_cwd, &new_id);
    let mut bytes = Vec::new();
    for record in &history {
        serde_json::to_writer(&mut bytes, record)?;
        bytes.push(b'\n');
    }
    write_atomic(&target_path, &bytes)?;
    let _ = state.store.backfill(&target_cwd);
    if let Ok(Some(source)) = state.store.get(&source_id) {
        if let Some(name) = source.name {
            let _ = state.store.rename(&new_id, &name);
        }
    }
    Ok(Value::Null)
}

#[tauri::command]
pub async fn project_sessions(
    state: State<'_, AppState>,
    project: ProjectArg,
) -> Result<Value, SakanaCodeError> {
    let trimmed = project.path.trim();
    if trimmed.is_empty() {
        return Ok(json!([]));
    }
    let cwd = PathBuf::from(trimmed);
    if !cwd.is_dir() {
        return Ok(json!([]));
    }
    let cwd = std::path::absolute(&cwd).unwrap_or(cwd);
    let _ = state.store.backfill(&cwd);
    let rows = state.store.list(Some(&cwd)).unwrap_or_default();
    let mut sessions = Vec::new();
    for row in rows {
        if row.turns == 0 && !row.name_is_manual {
            continue;
        }
        let _ = record_session_workspace(&row.id, &cwd);
        let summary = transcript::summarize(&transcript::session_file_path(&cwd, &row.id));
        let (created_at, updated_at) = summary
            .as_ref()
            .map(|s| (s.created_ms, s.updated_ms))
            .unwrap_or((row.created_ms, row.updated_ms));
        let title = row.name.clone().unwrap_or_else(|| {
            if row.title.trim().is_empty() {
                "New chat".to_owned()
            } else {
                row.title.clone()
            }
        });
        sessions.push(json!({
            "id": row.id,
            "title": title,
            "titleIsManual": row.name_is_manual,
            "projectId": project.id,
            "model": row.model,
            "reasoningEffort": row.reasoning_effort,
            "permissionProfileId": "workspace-write",
            "pinned": false,
            "createdAt": created_at,
            "updatedAt": updated_at,
        }));
    }
    Ok(serde_json::to_value(sessions)?)
}

// ── Slash commands ────────────────────────────────────────────────────────

fn gui_commands() -> Vec<Value> {
    vec![
        json!({
            "name": "rename",
            "module_id": "@app/gui",
            "descriptions": {
                "": "Name this session",
                "ja": "このセッションに名前を付ける",
            },
        }),
        json!({
            "name": "compact",
            "module_id": "@app/gui",
            "descriptions": {
                "": "Compact the conversation to free up context",
                "ja": "会話を圧縮してコンテキストを空ける",
            },
        }),
    ]
}

#[tauri::command]
pub async fn ext_cmds(
    state: State<'_, AppState>,
    session_id: String,
) -> Result<Value, SakanaCodeError> {
    let mut commands = gui_commands();
    if let Some(handle) = state.handle(&session_id) {
        if let Ok(list) = handle.ext_cmds.lock() {
            for cmd in list.iter() {
                commands.push(serde_json::to_value(cmd)?);
            }
        }
    }
    Ok(Value::Array(commands))
}

#[tauri::command]
pub async fn run_gui_command(
    app: AppHandle,
    state: State<'_, AppState>,
    request: SessionRequest,
    name: String,
    args: Option<String>,
) -> Result<Value, SakanaCodeError> {
    let args = args.unwrap_or_default();
    match name.as_str() {
        "rename" => {
            let row = state
                .store
                .get(&request.session_id)
                .map_err(|e| SakanaCodeError::new(format!("{e:#}")))?;
            let Some(row) = row else {
                return Ok(json!({"type": "not_indexed"}));
            };
            let new_name = args.trim();
            if new_name.is_empty() && row.name.is_none() {
                return Ok(json!({"type": "name", "name": Value::Null}));
            }
            if args.is_empty() {
                return Ok(json!({"type": "name", "name": row.name}));
            }
            match state.store.rename(&request.session_id, new_name) {
                Ok(()) => {
                    let title = if new_name.is_empty() {
                        row.title.clone()
                    } else {
                        new_name.to_owned()
                    };
                    Ok(json!({
                        "type": "renamed",
                        "name": if new_name.is_empty() { Value::Null } else { json!(new_name) },
                        "title": title,
                    }))
                }
                Err(error) => Ok(json!({
                    "type": "rename_failed",
                    "error": error.to_string(),
                })),
            }
        }
        "compact" => {
            let handle = state.ensure_session(&app, &request).await?;
            if handle.running.load(Ordering::SeqCst) {
                return Ok(json!({"type": "busy"}));
            }
            let path = transcript::session_file_path(&handle.cwd, &request.session_id);
            let has_user = transcript::read_records(&path)
                .map(|records| {
                    records.iter().any(|record| {
                        matches!(
                            record,
                            Record::Message { message, .. } if message.is_user_input()
                        )
                    })
                })
                .unwrap_or(false);
            if !has_user {
                return Ok(json!({"type": "nothing_to_compact"}));
            }
            handle.submitter.compact();
            Ok(json!({"type": "compaction_started"}))
        }
        other => Err(SakanaCodeError::new(format!(
            "unknown GUI command: {other}"
        ))),
    }
}

// ── Attachments ───────────────────────────────────────────────────────────

#[tauri::command]
pub async fn attachment_data_url(
    session_id: String,
    project_path: Option<String>,
    attachment: Attachment,
) -> Result<Value, SakanaCodeError> {
    let cwd = resolve_session_workspace(&session_id, project_path.as_deref())?;
    let url = attachments::data_url(&cwd, &session_id, &attachment)
        .map_err(|e| SakanaCodeError::new(format!("{e:#}")))?;
    Ok(json!(url))
}

#[tauri::command]
pub async fn inspect_attachment(path: String) -> Result<Value, SakanaCodeError> {
    let attachment = attachments::inspect(Path::new(&path))
        .map_err(|e| SakanaCodeError::new(format!("{e:#}")))?;
    Ok(serde_json::to_value(attachment)?)
}

#[tauri::command]
pub async fn stage_pasted_attachment(
    name: String,
    data: String,
) -> Result<Value, SakanaCodeError> {
    let bytes = decode_base64(&data)?;
    let safe_name = Path::new(&name)
        .file_name()
        .and_then(|n| n.to_str())
        .map(sanitize_file_component)
        .unwrap_or_else(|| "attachment".to_owned());
    let path = staging_dir()?.join(format!(
        "{}-{}-{}",
        crate::helpers::now_ms(),
        unique_counter(),
        safe_name
    ));
    std::fs::write(&path, bytes)?;
    let attachment =
        attachments::inspect(&path).map_err(|e| SakanaCodeError::new(format!("{e:#}")))?;
    Ok(serde_json::to_value(attachment)?)
}

#[tauri::command]
pub async fn stage_existing_attachment(
    attachment: Attachment,
) -> Result<Value, SakanaCodeError> {
    Ok(serde_json::to_value(attachment)?)
}

#[tauri::command]
pub async fn stage_module_attachment() -> Result<Value, SakanaCodeError> {
    Err(SakanaCodeError::new(
        "module attachments are not available in this build",
    ))
}

#[tauri::command]
pub async fn list_module_attachments() -> Result<Value, SakanaCodeError> {
    Ok(json!({"items": []}))
}

#[tauri::command]
pub async fn clipboard_file_paths() -> Result<Value, SakanaCodeError> {
    Ok(json!([]))
}

fn decode_base64(data: &str) -> Result<Vec<u8>, SakanaCodeError> {
    let trimmed = data.trim();
    let payload = trimmed
        .split_once("base64,")
        .map_or(trimmed, |(_, rest)| rest);
    base64::engine::general_purpose::STANDARD
        .decode(payload.as_bytes())
        .or_else(|_| base64::engine::general_purpose::STANDARD_NO_PAD.decode(payload.as_bytes()))
        .map_err(|e| SakanaCodeError::new(format!("invalid base64 attachment data: {e}")))
}

// ── Local files & project directory ───────────────────────────────────────

#[tauri::command]
pub async fn local_file_info(
    href: String,
    project_id: Option<String>,
) -> Result<Value, SakanaCodeError> {
    let (path, project_root) = resolve_local_href(&href, project_id.as_deref());
    let exists = path.exists();
    let extension = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let relative_path = project_root
        .as_deref()
        .and_then(|root| path.strip_prefix(root).ok())
        .map(|p| p.to_string_lossy().into_owned())
        .filter(|s| !s.is_empty());
    Ok(json!({
        "exists": exists,
        "isMacos": false,
        "applications": [],
        "path": path.to_string_lossy(),
        "relativePath": relative_path,
        "extension": extension,
    }))
}

#[tauri::command]
pub async fn open_local_file(
    href: String,
    project_id: Option<String>,
    application: Option<String>,
    confirmed_path: Option<String>,
) -> Result<Value, SakanaCodeError> {
    let (path, _) = resolve_local_href(&href, project_id.as_deref());
    if !path.exists() {
        return Ok(json!({
            "status": "missing",
            "path": path.to_string_lossy(),
        }));
    }
    let extension = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let display_path = path.to_string_lossy().into_owned();
    if application.is_none()
        && risky_open_extension(&extension)
        && confirmed_path.as_deref() != Some(display_path.as_str())
    {
        return Ok(json!({
            "status": "confirm",
            "path": display_path,
            "extension": extension,
        }));
    }
    if let Some(app) = application.filter(|a| !a.trim().is_empty()) {
        std::process::Command::new(app)
            .arg(&path)
            .spawn()
            .map_err(|e| SakanaCodeError::new(format!("launch application: {e}")))?;
    } else {
        open_with_default(&path)?;
    }
    Ok(json!({
        "status": "opened",
        "path": display_path,
    }))
}

#[tauri::command]
pub async fn reveal_local_file(
    href: String,
    project_id: Option<String>,
) -> Result<Value, SakanaCodeError> {
    let (path, _) = resolve_local_href(&href, project_id.as_deref());
    let target = path.parent().unwrap_or(&path);
    open_with_default(target)?;
    Ok(Value::Null)
}

#[tauri::command]
pub async fn open_project_directory(project_id: String) -> Result<Value, SakanaCodeError> {
    let path = project_path_for_id(&project_id)
        .ok_or_else(|| SakanaCodeError::new("project not found"))?;
    if !path.is_dir() {
        return Err(SakanaCodeError::new(format!(
            "project directory does not exist: {}",
            path.display()
        )));
    }
    open_with_default(&path)?;
    Ok(Value::Null)
}

// ── Tool modules & middleware ─────────────────────────────────────────────

#[tauri::command]
pub async fn tool_modules() -> Result<Value, SakanaCodeError> {
    let activation = ToolActivation::load_global();
    Ok(serde_json::to_value(catalog_tool_modules(&activation))?)
}

#[tauri::command]
pub async fn set_tool_module_enabled(
    module_id: String,
    enabled: bool,
) -> Result<Value, SakanaCodeError> {
    let path = config_path_or_err()?;
    let mut activation = ToolActivation::load_global();
    activation.set_module_enabled(module_id, enabled);
    activation.save(&path)?;
    Ok(serde_json::to_value(catalog_tool_modules(&activation))?)
}

#[tauri::command]
pub async fn set_tool_module_service(
    module_id: String,
    service: String,
    enabled: bool,
) -> Result<Value, SakanaCodeError> {
    let path = config_path_or_err()?;
    let mut activation = ToolServiceActivation::load_global();
    activation.set(&module_id, &service, enabled);
    activation.save(&path)?;
    let tools = ToolActivation::load_global();
    Ok(serde_json::to_value(catalog_tool_modules(&tools))?)
}

#[tauri::command]
pub async fn run_tool_module_auth_action(
    module_id: String,
    action: String,
) -> Result<Value, SakanaCodeError> {
    let action = AuthAction::parse(&action)
        .map_err(|e| SakanaCodeError::new(format!("{e:#}")))?;
    let report = tokio::task::spawn_blocking(move || run_auth_action(&module_id, action))
        .await
        .map_err(|e| SakanaCodeError::new(format!("auth action task failed: {e}")))?
        .map_err(|e| SakanaCodeError::new(format!("{e:#}")))?;
    Ok(json!({
        "connected": report.connected,
        "grantedScopes": report.granted_scopes,
        "detail": report.detail.unwrap_or_default(),
        "data": report.data,
    }))
}

fn middleware_configuration_list() -> Vec<Value> {
    let mut items = Vec::new();
    for info in middleware::registered_middlewares() {
        let Some(schema) = middleware::middleware_configuration_schema(&info.id) else {
            continue;
        };
        let defaults = schema.defaults;
        let parameters =
            middleware::middleware_parameters(&info.id).unwrap_or_else(|| defaults.clone());
        items.push(json!({
            "id": info.id,
            "description": info.description,
            "defaults": defaults,
            "parameters": parameters,
        }));
    }
    items
}

#[tauri::command]
pub async fn middleware_parameter_configurations() -> Result<Value, SakanaCodeError> {
    Ok(Value::Array(middleware_configuration_list()))
}

#[tauri::command]
pub async fn middleware_parameters_set(
    target: String,
    parameters: Option<Value>,
) -> Result<Value, SakanaCodeError> {
    let path = config_path_or_err()?;
    let mut config = ComponentParametersConfig::load(&path).unwrap_or_default();
    let map = match &parameters {
        Some(value) => json_to_toml_map(value)?,
        None => BTreeMap::new(),
    };
    config.set(target.clone(), map);
    config.save(&path)?;
    middleware::reload_middleware_parameters();
    let effective = middleware::middleware_parameters(&target)
        .or(parameters)
        .unwrap_or_else(|| json!({}));
    Ok(effective)
}

#[tauri::command]
pub async fn middleware_parameters_reset(target: String) -> Result<Value, SakanaCodeError> {
    let path = config_path_or_err()?;
    let mut config = ComponentParametersConfig::load(&path).unwrap_or_default();
    config.reset(&target);
    config.save(&path)?;
    middleware::reload_middleware_parameters();
    let effective = middleware::middleware_parameters(&target)
        .or_else(|| {
            middleware::middleware_configuration_schema(&target).map(|schema| schema.defaults)
        })
        .unwrap_or_else(|| json!({}));
    Ok(effective)
}

#[tauri::command]
pub async fn component_parameters_get(
    manifest: String,
    target: Option<Value>,
) -> Result<Value, SakanaCodeError> {
    let key = component_parameters_key(&manifest, &target);
    if let Some(path) = global_config_path() {
        if let Ok(config) = ComponentParametersConfig::load(&path) {
            if let Some(map) = config.get(&key) {
                return Ok(toml_map_to_json(map));
            }
        }
    }
    Ok(json!({}))
}

#[tauri::command]
pub async fn component_parameters_set(
    manifest: String,
    target: Option<Value>,
    parameters: Value,
) -> Result<Value, SakanaCodeError> {
    let key = component_parameters_key(&manifest, &target);
    let map = json_to_toml_map(&parameters)?;
    let path = config_path_or_err()?;
    let mut config = ComponentParametersConfig::load(&path).unwrap_or_default();
    config.set(key, map);
    config.save(&path)?;
    middleware::reload_middleware_parameters();
    Ok(parameters)
}

#[tauri::command]
pub async fn component_parameters_reset(
    manifest: String,
    target: Option<Value>,
) -> Result<Value, SakanaCodeError> {
    let key = component_parameters_key(&manifest, &target);
    let path = config_path_or_err()?;
    let mut config = ComponentParametersConfig::load(&path).unwrap_or_default();
    config.reset(&key);
    config.save(&path)?;
    middleware::reload_middleware_parameters();
    Ok(json!({}))
}

// ── Packages / UI plugins (stubs: the UI plugin host is not implemented) ──

#[tauri::command]
pub async fn ui_plugins_config() -> Result<Value, SakanaCodeError> {
    Ok(crate::ui_plugin::frontend_config())
}

#[tauri::command]
pub async fn set_ui_plugin(manifest: String, enabled: bool) -> Result<Value, SakanaCodeError> {
    crate::ui_plugin::set_enabled(&manifest, enabled)?;
    Ok(crate::ui_plugin::frontend_config())
}

#[tauri::command]
pub async fn remove_ui_plugin(manifest: String) -> Result<Value, SakanaCodeError> {
    crate::ui_plugin::remove(&manifest)?;
    Ok(crate::ui_plugin::frontend_config())
}

#[tauri::command]
pub async fn packages_view() -> Result<Value, SakanaCodeError> {
    let mut rows = Vec::new();
    for info in middleware::registered_middlewares() {
        let embedded = info.source == "<builtin>";
        rows.push(json!({
            "kind": "middleware",
            "name": info.id,
            "description": info.description,
            "manifest": if embedded { Value::Null } else { json!(info.source) },
            "embedded": embedded,
            "enabled": true,
            "error": Value::Null,
        }));
    }
    rows.extend(crate::ui_plugin::package_rows());
    Ok(json!({ "rows": rows }))
}

#[tauri::command]
pub async fn ui_plugin_read_asset(
    manifest: String,
    path: String,
) -> Result<Value, SakanaCodeError> {
    tokio::task::spawn_blocking(move || crate::ui_plugin::read_asset(&manifest, &path))
        .await
        .map_err(|e| SakanaCodeError::new(format!("asset task failed: {e}")))?
}

#[tauri::command]
pub async fn ui_plugin_read_session_file(
    manifest: String,
    path: String,
    session_id: String,
    project_path: Option<String>,
) -> Result<Value, SakanaCodeError> {
    tokio::task::spawn_blocking(move || {
        crate::ui_plugin::read_session_file(
            &manifest,
            &path,
            &session_id,
            project_path.as_deref(),
        )
    })
    .await
    .map_err(|e| SakanaCodeError::new(format!("workspace task failed: {e}")))?
}

#[tauri::command]
pub async fn ui_plugin_list_session_dir(
    manifest: String,
    path: String,
    session_id: String,
    project_path: Option<String>,
) -> Result<Value, SakanaCodeError> {
    tokio::task::spawn_blocking(move || {
        crate::ui_plugin::list_session_dir(
            &manifest,
            &path,
            &session_id,
            project_path.as_deref(),
        )
    })
    .await
    .map_err(|e| SakanaCodeError::new(format!("workspace task failed: {e}")))?
}

#[tauri::command]
pub async fn ui_plugin_session_path(
    manifest: String,
    path: String,
    session_id: String,
    project_path: Option<String>,
    relative: bool,
) -> Result<Value, SakanaCodeError> {
    let resolved = tokio::task::spawn_blocking(move || {
        crate::ui_plugin::session_path(
            &manifest,
            &path,
            &session_id,
            project_path.as_deref(),
            relative,
        )
    })
    .await
    .map_err(|e| SakanaCodeError::new(format!("workspace task failed: {e}")))??;
    Ok(json!(resolved))
}

#[tauri::command]
pub async fn ui_plugin_open_session_dir(
    manifest: String,
    path: String,
    session_id: String,
    project_path: Option<String>,
) -> Result<Value, SakanaCodeError> {
    tokio::task::spawn_blocking(move || {
        crate::ui_plugin::open_session_dir(
            &manifest,
            &path,
            &session_id,
            project_path.as_deref(),
        )
    })
    .await
    .map_err(|e| SakanaCodeError::new(format!("workspace task failed: {e}")))??;
    Ok(Value::Null)
}

#[tauri::command]
pub async fn ui_plugin_open_session_file(
    manifest: String,
    path: String,
    session_id: String,
    project_path: Option<String>,
) -> Result<Value, SakanaCodeError> {
    tokio::task::spawn_blocking(move || {
        crate::ui_plugin::open_session_file(
            &manifest,
            &path,
            &session_id,
            project_path.as_deref(),
        )
    })
    .await
    .map_err(|e| SakanaCodeError::new(format!("workspace task failed: {e}")))??;
    Ok(Value::Null)
}

#[tauri::command]
pub async fn ui_plugin_export_session_file(
    app: AppHandle,
    manifest: String,
    path: String,
    session_id: String,
    project_path: Option<String>,
) -> Result<Value, SakanaCodeError> {
    let (source, suggested_name) = tokio::task::spawn_blocking(move || {
        crate::ui_plugin::export_source(
            &manifest,
            &path,
            &session_id,
            project_path.as_deref(),
        )
    })
    .await
    .map_err(|e| SakanaCodeError::new(format!("workspace task failed: {e}")))??;

    use tauri_plugin_dialog::DialogExt;
    let (tx, rx) = tokio::sync::oneshot::channel();
    app.dialog()
        .file()
        .set_file_name(suggested_name)
        .save_file(move |file| {
            let _ = tx.send(file);
        });
    let Some(chosen) = rx
        .await
        .map_err(|e| SakanaCodeError::new(format!("save dialog: {e}")))?
    else {
        return Ok(Value::Null);
    };
    let destination = chosen
        .into_path()
        .map_err(|e| SakanaCodeError::new(format!("export destination: {e}")))?;
    let destination_display = destination.to_string_lossy().into_owned();
    tokio::task::spawn_blocking(move || {
        std::fs::copy(&source, &destination)
            .map(|_| ())
            .map_err(|e| SakanaCodeError::new(format!("export file: {e}")))
    })
    .await
    .map_err(|e| SakanaCodeError::new(format!("workspace task failed: {e}")))??;
    Ok(json!(destination_display))
}

#[tauri::command]
pub async fn ui_plugin_open_url(
    manifest: String,
    url: String,
) -> Result<Value, SakanaCodeError> {
    tokio::task::spawn_blocking(move || crate::ui_plugin::open_url(&manifest, &url))
        .await
        .map_err(|e| SakanaCodeError::new(format!("url task failed: {e}")))??;
    Ok(Value::Null)
}

// ── Telemetry / feedback / contact (local no-ops) ─────────────────────────

#[tauri::command]
pub async fn usage_telemetry_choice() -> Result<Value, SakanaCodeError> {
    Ok(json!(load_prefs().usage_telemetry_enabled))
}

#[tauri::command]
pub async fn set_usage_telemetry_enabled(enabled: bool) -> Result<Value, SakanaCodeError> {
    let mut prefs = load_prefs();
    prefs.usage_telemetry_enabled = Some(enabled);
    save_prefs(&prefs)?;
    Ok(Value::Null)
}

#[tauri::command]
pub async fn send_feedback() -> Result<Value, SakanaCodeError> {
    Ok(Value::Null)
}

#[tauri::command]
pub async fn submit_contact() -> Result<Value, SakanaCodeError> {
    Ok(Value::Null)
}

// ── Misc UI / app lifecycle ───────────────────────────────────────────────

#[tauri::command]
pub async fn custom_css() -> Result<Value, SakanaCodeError> {
    let path = sakana_home().join("custom.css");
    match std::fs::read_to_string(path) {
        Ok(text) => Ok(json!(text)),
        Err(_) => Ok(Value::Null),
    }
}

#[tauri::command]
pub async fn recent_logs() -> Result<Value, SakanaCodeError> {
    let home = sakana_home();
    for name in ["application-log.txt", "application-log.log"] {
        let path = home.join(name);
        if let Ok(text) = read_tail(&path, 64 * 1024) {
            return Ok(json!(text));
        }
    }
    Ok(json!(""))
}

fn read_tail(path: &Path, max_bytes: usize) -> std::io::Result<String> {
    use std::io::{Read, Seek, SeekFrom};
    let mut file = std::fs::File::open(path)?;
    let len = file.metadata()?.len();
    let start = len.saturating_sub(max_bytes as u64);
    file.seek(SeekFrom::Start(start))?;
    let mut buf = Vec::new();
    file.read_to_end(&mut buf)?;
    Ok(String::from_utf8_lossy(&buf).into_owned())
}

#[tauri::command]
pub async fn startup_error() -> Result<Value, SakanaCodeError> {
    Ok(Value::Null)
}

#[tauri::command]
pub async fn recover_startup() -> Result<Value, SakanaCodeError> {
    Ok(Value::Null)
}

#[tauri::command]
pub async fn exit_startup(app: AppHandle) -> Result<Value, SakanaCodeError> {
    app.exit(0);
    Ok(Value::Null)
}

#[tauri::command]
pub async fn restart_startup(app: AppHandle) -> Result<Value, SakanaCodeError> {
    if let Ok(exe) = std::env::current_exe() {
        let _ = std::process::Command::new(exe).spawn();
    }
    app.exit(0);
    Ok(Value::Null)
}

#[tauri::command]
pub async fn set_window_theme(app: AppHandle, theme: String) -> Result<Value, SakanaCodeError> {
    let theme = match theme.trim() {
        "light" => Some(tauri::Theme::Light),
        "dark" => Some(tauri::Theme::Dark),
        _ => None,
    };
    if let Some(window) = app.get_webview_window("main") {
        window.set_theme(theme)?;
    }
    Ok(Value::Null)
}

#[tauri::command]
pub async fn set_sleep_prevention(_active: bool) -> Result<Value, SakanaCodeError> {
    Ok(Value::Null)
}

#[tauri::command]
pub async fn check_update(_timeout_ms: Option<u64>) -> Result<Value, SakanaCodeError> {
    Ok(Value::Null)
}

#[tauri::command]
pub async fn install_info() -> Result<Value, SakanaCodeError> {
    Ok(Value::Null)
}

#[tauri::command]
pub async fn sidecar_app(_helper: Option<String>) -> Result<Value, SakanaCodeError> {
    Ok(Value::Null)
}
