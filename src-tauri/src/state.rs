use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::Deserialize;
use serde_json::json;
use sakanacode_core::agent::{AgentState, UiKind};
use sakanacode_core::client::LlmClient;
use sakanacode_core::engine::EngineBuilder;
use sakanacode_core::middleware::ExtCmd;
use sakanacode_core::protocol::EventMsg;
use sakanacode_core::session::client::{Conversation, Submitter};
use sakanacode_core::session::store::SessionStore;
use sakanacode_core::{credentials, providers};
use tauri::{AppHandle, Emitter};
use tokio::sync::oneshot;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

use crate::helpers::{policy_for_profile, SakanaCodeError};

#[derive(Debug, Clone, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct SessionRequest {
    pub session_id: String,
    #[serde(default)]
    pub endpoint: String,
    #[serde(default)]
    pub api_key: String,
    #[serde(default)]
    pub model: String,
    #[serde(default)]
    pub reasoning_effort: String,
    #[serde(default)]
    pub engine_id: String,
    #[serde(default)]
    pub project_path: Option<String>,
    #[serde(default)]
    pub permission_profile_id: String,
}

impl SessionRequest {
    pub fn cwd(&self) -> Result<PathBuf, SakanaCodeError> {
        crate::helpers::resolve_session_workspace(
            &self.session_id,
            self.project_path.as_deref(),
        )
    }

    pub fn config_key(&self, cwd: &Path) -> String {
        format!(
            "{}|{}|{}|{}|{}|{}|{}|{}",
            self.endpoint.trim(),
            self.api_key.trim(),
            self.model.trim(),
            self.reasoning_effort.trim(),
            self.engine_id.trim(),
            self.permission_profile_id.trim(),
            self.project_path.as_deref().unwrap_or("").trim(),
            cwd.display()
        )
    }
}

pub struct SessionEntry {
    pub handle: SessionHandle,
    pub config_key: String,
    pub shutdown_tx: Option<oneshot::Sender<()>>,
    pub task: Option<JoinHandle<()>>,
}

#[derive(Clone)]
pub struct SessionHandle {
    pub submitter: Submitter,
    pub cwd: PathBuf,
    pub running: Arc<AtomicBool>,
    pub ext_cmds: Arc<Mutex<Vec<ExtCmd>>>,
}

pub struct AppState {
    pub store: Arc<SessionStore>,
    pub sessions: Mutex<HashMap<String, SessionEntry>>,
    pub login_cancel: Mutex<Option<CancellationToken>>,
}

impl AppState {
    pub fn new() -> Self {
        Self {
            store: Arc::new(SessionStore::open_default()),
            sessions: Mutex::new(HashMap::new()),
            login_cancel: Mutex::new(None),
        }
    }

    pub fn handle(&self, session_id: &str) -> Option<SessionHandle> {
        self.sessions
            .lock()
            .expect("sessions lock poisoned")
            .get(session_id)
            .map(|entry| entry.handle.clone())
    }

    pub fn remove_session(&self, session_id: &str) -> Option<SessionEntry> {
        self.sessions
            .lock()
            .expect("sessions lock poisoned")
            .remove(session_id)
    }

    fn take_if_config_changed(&self, session_id: &str, config_key: &str) -> Option<SessionEntry> {
        let mut sessions = self.sessions.lock().expect("sessions lock poisoned");
        let matches = sessions
            .get(session_id)
            .is_some_and(|entry| entry.config_key == config_key);
        if matches {
            None
        } else {
            sessions.remove(session_id)
        }
    }

    pub async fn ensure_session(
        &self,
        app: &AppHandle,
        request: &SessionRequest,
    ) -> Result<SessionHandle, SakanaCodeError> {
        if request.session_id.trim().is_empty() {
            return Err(SakanaCodeError::new("session id is empty"));
        }
        let cwd = request.cwd()?;
        let config_key = request.config_key(&cwd);

        if let Some(old) = self.take_if_config_changed(&request.session_id, &config_key) {
            close_entry(old).await;
        }

        if let Some(entry) = self
            .sessions
            .lock()
            .expect("sessions lock poisoned")
            .get(&request.session_id)
        {
            if entry.config_key == config_key {
                return Ok(entry.handle.clone());
            }
        }

        let agent_state = self.build_agent_state(request, &cwd)?;
        // `resume` falls back to a fresh session when the transcript does not
        // exist yet, and performs the repository-prompt trust check.
        let convo = Conversation::resume(&request.session_id, agent_state)?;
        let submitter = convo.submitter();
        let ext_cmds = Arc::new(Mutex::new(convo.ext_cmds()));
        let running = Arc::new(AtomicBool::new(false));
        let (shutdown_tx, shutdown_rx) = oneshot::channel();

        let handle = SessionHandle {
            submitter: submitter.clone(),
            cwd: cwd.clone(),
            running: Arc::clone(&running),
            ext_cmds: Arc::clone(&ext_cmds),
        };

        let app_handle = app.clone();
        let session_id = request.session_id.clone();
        let bridge_running = Arc::clone(&running);
        let task = tokio::spawn(async move {
            conversation_bridge(
                convo,
                app_handle,
                session_id,
                bridge_running,
                shutdown_rx,
            )
            .await;
        });

        // Re-check after spawning in case another command raced us.
        let raced = {
            let mut sessions = self.sessions.lock().expect("sessions lock poisoned");
            if sessions
                .get(&request.session_id)
                .is_some_and(|entry| entry.config_key == config_key)
            {
                true
            } else {
                sessions.insert(
                    request.session_id.clone(),
                    SessionEntry {
                        handle: handle.clone(),
                        config_key,
                        shutdown_tx: Some(shutdown_tx),
                        task: Some(task),
                    },
                );
                false
            }
        };
        if raced {
            let entry = self.remove_session(&request.session_id);
            if let Some(entry) = entry {
                close_entry(entry).await;
            }
        }
        Ok(handle)
    }

    fn build_agent_state(
        &self,
        request: &SessionRequest,
        cwd: &Path,
    ) -> Result<AgentState, SakanaCodeError> {
        let provider = providers::active();
        let endpoint = if request.endpoint.trim().is_empty() {
            provider.resolved_base_url()
        } else {
            request.endpoint.trim().to_owned()
        };
        let api_key = if !request.api_key.trim().is_empty() {
            request.api_key.trim().to_owned()
        } else {
            crate::helpers::effective_api_key()
        };
        if api_key.is_empty() {
            return Err(SakanaCodeError::coded(
                "auth.missing_api_key",
                "No API key configured. Sign in or enter an API key first.",
            ));
        }
        let mut model = if request.model.trim().is_empty() {
            sakanacode_core::client::DEFAULT_MODEL.to_owned()
        } else {
            request.model.trim().to_owned()
        };
        // The frontend falls back to `fugu-max` when no model list is cached
        // yet. Once a provider (e.g. a local Magpie gateway) has advertised
        // its own models, don't keep sending that stale default.
        let catalog = sakanacode_core::model_catalog::model_ids();
        if model == sakanacode_core::client::DEFAULT_MODEL
            && !catalog.is_empty()
            && !catalog.iter().any(|id| id == &model)
        {
            if let Some(default_model) = crate::helpers::active_default_model() {
                model = default_model;
            }
        }
        let effort = request.reasoning_effort.trim();
        let client = LlmClient::new_http(endpoint, api_key, model)
            .with_reasoning_effort(effort)
            .with_session_id(&request.session_id)
            .with_web_search(true)
            .with_metadata([("client", "Sakana Code")])
            .with_retry();
        let engine = resolve_engine(&request.engine_id, cwd);
        let policy = policy_for_profile(&request.permission_profile_id, cwd);
        Ok(AgentState::default_with_client(client)
            .with_ui_kind(&UiKind::Gui)
            .with_policy(policy)
            .with_cwd(cwd)
            .with_engine_builder(engine)
            .with_session_store(Arc::clone(&self.store)))
    }
}

impl Default for AppState {
    fn default() -> Self {
        Self::new()
    }
}

fn resolve_engine(engine_id: &str, cwd: &Path) -> EngineBuilder {
    let raw = engine_id.trim();
    if raw.is_empty() || raw == "builtin" {
        return EngineBuilder::builtin();
    }
    let path_part = raw.strip_prefix("wasm:").unwrap_or(raw);
    let manifest = if Path::new(path_part).is_absolute() {
        PathBuf::from(path_part)
    } else {
        cwd.join(path_part)
    };
    match EngineBuilder::checked_wasm(&manifest) {
        Ok(builder) => builder,
        Err(report) => {
            let name = report
                .module_id
                .unwrap_or_else(|| manifest.display().to_string());
            let error = report
                .error
                .map_or_else(String::new, |error| format!("{error}"));
            log::warn!(
                "engine module {name} failed to load ({error}); falling back to the built-in engine"
            );
            EngineBuilder::builtin()
        }
    }
}

async fn conversation_bridge(
    mut convo: Conversation,
    app: AppHandle,
    session_id: String,
    running: Arc<AtomicBool>,
    mut shutdown_rx: oneshot::Receiver<()>,
) {
    loop {
        let next = tokio::select! {
            _ = &mut shutdown_rx => break,
            event = convo.next_event() => event,
        };
        let Some(event) = next else {
            break;
        };
        let msg = event.msg;
        match &msg {
            EventMsg::TurnStarted => running.store(true, Ordering::SeqCst),
            msg if msg.ends_turn() => running.store(false, Ordering::SeqCst),
            _ => {}
        }
        let payload = json!({
            "sessionId": session_id,
            "msg": msg,
        });
        if let Err(error) = app.emit("sakanacode-event", payload) {
            log::warn!("failed to emit sakanacode-event: {error}");
        }
    }
    convo.shutdown().await;
}

pub async fn close_entry(entry: SessionEntry) {
    if let Some(tx) = entry.shutdown_tx {
        let _ = tx.send(());
    }
    if let Some(task) = entry.task {
        let _ = tokio::time::timeout(Duration::from_secs(10), task).await;
    }
}
