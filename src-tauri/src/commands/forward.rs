//! Port forwarding rule and runtime commands.

use std::sync::Arc;

use rove_ssh::{ForwardState, ForwardStatus, Forwards};
use rove_vault::{ForwardDraft, ForwardId, ForwardRule, ForwardSpec, HostId};
use serde::Serialize;
use tauri::{AppHandle, State};

use crate::connect::{Source, with_connection};
use crate::error::CommandError;
use crate::state::AppState;

/// A rule with its runtime status.
#[derive(Serialize)]
pub struct ForwardEntry {
    /// The saved rule.
    #[serde(flatten)]
    pub rule: ForwardRule,
    /// Runtime status while running or after a failure.
    pub status: Option<ForwardStatus>,
    /// The local listener is reachable from other machines.
    pub public: bool,
}

fn entry(forwards: &Forwards, rule: ForwardRule) -> ForwardEntry {
    ForwardEntry {
        status: forwards.status(rule.id),
        public: rule.spec.listens_publicly(),
        rule,
    }
}

/// Lists rules of `host_id`, or of every host, with their status.
#[tauri::command]
pub fn forward_list(
    state: State<'_, AppState>,
    host_id: Option<String>,
) -> Result<Vec<ForwardEntry>, CommandError> {
    let host: Option<HostId> = host_id.map(|id| id.parse()).transpose()?;
    Ok(state
        .vault
        .list_forwards(host)?
        .into_iter()
        .map(|rule| entry(&state.forwards, rule))
        .collect())
}

/// Saves a new rule for `host_id`.
#[tauri::command]
pub fn forward_create(
    state: State<'_, AppState>,
    host_id: String,
    draft: ForwardDraft,
) -> Result<ForwardEntry, CommandError> {
    let rule = state.vault.create_forward(host_id.parse()?, draft)?;
    Ok(entry(&state.forwards, rule))
}

/// Replaces a rule. A running forward is stopped, since it no longer matches the rule.
#[tauri::command]
pub fn forward_update(
    state: State<'_, AppState>,
    id: String,
    draft: ForwardDraft,
) -> Result<ForwardEntry, CommandError> {
    let id: ForwardId = id.parse()?;
    let rule = state.vault.update_forward(id, draft)?;
    state.forwards.stop(id);
    Ok(entry(&state.forwards, rule))
}

/// Stops and deletes a rule.
#[tauri::command]
pub fn forward_delete(state: State<'_, AppState>, id: String) -> Result<(), CommandError> {
    let id: ForwardId = id.parse()?;
    state.vault.delete_forward(id)?;
    state.forwards.stop(id);
    Ok(())
}

/// Starts a rule on its host's shared connection, connecting first when needed. Credentials
/// follow the same rules as opening a terminal.
#[tauri::command]
pub async fn forward_start(
    state: State<'_, AppState>,
    id: String,
    password: Option<String>,
    remember: bool,
) -> Result<ForwardStatus, CommandError> {
    let rule = state.vault.forward(id.parse()?)?;
    let source = Source::from_args(
        Some(rule.host_id.to_string()),
        None,
        password,
        None,
        remember,
    )?;
    let forwards = state.forwards.clone();
    with_connection(&state, &source, None, |connection| {
        let forwards = forwards.clone();
        let spec = rule.spec.clone();
        async move {
            forwards
                .start(rule.id, rule.host_id, connection, spec)
                .await
        }
    })
    .await
}

/// Stops a forward. Returns `false` when it was not running.
#[tauri::command]
pub fn forward_stop(state: State<'_, AppState>, id: String) -> Result<bool, CommandError> {
    Ok(state.forwards.stop(id.parse()?))
}

fn connectable_host(bind_host: &str) -> String {
    let trimmed = bind_host
        .trim()
        .trim_start_matches('[')
        .trim_end_matches(']');
    let lower = trimmed.to_ascii_lowercase();
    let host = match lower.as_str() {
        "" | "0.0.0.0" => "127.0.0.1",
        "::" | "0:0:0:0:0:0:0:0" => "::1",
        _ => trimmed,
    };
    if host.contains(':') {
        format!("[{host}]")
    } else {
        host.to_owned()
    }
}

fn forward_browser_url(status: &ForwardStatus) -> Result<String, CommandError> {
    if status.state != ForwardState::Running || status.bound_port == 0 {
        return Err(CommandError::new(
            "forward.not_running",
            "forwarding rule is not running",
        ));
    }
    match &status.spec {
        ForwardSpec::Local {
            bind_host,
            dest_port,
            ..
        } => {
            let scheme = if *dest_port == 443 || status.bound_port == 443 {
                "https"
            } else {
                "http"
            };
            Ok(format!(
                "{scheme}://{}:{}",
                connectable_host(bind_host),
                status.bound_port
            ))
        }
        ForwardSpec::Remote { .. } | ForwardSpec::Dynamic { .. } => Err(CommandError::new(
            "forward.browser_unsupported",
            "only running local forwards can be opened in a browser",
        )),
    }
}

/// Opens a running local port forward in the system browser. The URL is derived on the Rust side
/// from the live forward status rather than accepted from the WebView.
#[tauri::command]
pub async fn forward_open_browser(
    app: AppHandle,
    state: State<'_, AppState>,
    id: String,
) -> Result<(), CommandError> {
    let status = state
        .forwards
        .status(id.parse()?)
        .ok_or_else(|| CommandError::new("forward.not_running", "forwarding rule is not running"))?;
    let url = forward_browser_url(&status)?;
    tauri::async_runtime::spawn_blocking(move || {
        crate::reveal::open_url(&app, &url).map_err(|error| CommandError::new("app.io", error))
    })
    .await
    .map_err(|error| CommandError::new("app.task", error.to_string()))?
}

/// Starts the host's auto-start rules on its live connection. Failures are recorded as `failed`
/// statuses for the UI.
pub async fn autostart(state: &AppState, host_id: HostId) {
    let rules = match state.vault.list_forwards(Some(host_id)) {
        Ok(rules) => rules,
        Err(error) => {
            tracing::warn!(%error, "listing forwards for auto-start failed");
            return;
        }
    };
    let pending: Vec<_> = rules
        .into_iter()
        .filter(|rule| rule.auto_start)
        .filter(|rule| {
            state
                .forwards
                .status(rule.id)
                .is_none_or(|status| status.state != ForwardState::Running)
        })
        .collect();
    if pending.is_empty() {
        return;
    }
    let target = match state
        .vault
        .host(host_id)
        .map_err(CommandError::from)
        .and_then(|host| crate::connect::host_target(state, &host))
    {
        Ok(target) => target,
        Err(error) => {
            tracing::warn!(code = error.code, message = %error.message, "loading host for auto-start failed");
            return;
        }
    };
    let Some(connection) = state.ssh.live(&target).await else {
        return;
    };
    for rule in pending {
        let started = state
            .forwards
            .start(rule.id, host_id, Arc::clone(&connection), rule.spec.clone())
            .await;
        if let Err(error) = started {
            tracing::warn!(%error, rule = %rule.id, "auto-start forward failed");
            state
                .forwards
                .record_failure(rule.id, host_id, rule.spec, &error);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_status(spec: ForwardSpec, state: ForwardState, bound_port: u16) -> ForwardStatus {
        ForwardStatus {
            id: ForwardId::new(),
            host_id: HostId::new(),
            spec,
            state,
            bound_port,
            active: 0,
            total: 0,
            error: None,
        }
    }

    #[test]
    fn derives_browser_url_for_running_local_forwards() {
        let wildcard = sample_status(
            ForwardSpec::Local {
                bind_host: "0.0.0.0".into(),
                bind_port: 8080,
                dest_host: "127.0.0.1".into(),
                dest_port: 80,
            },
            ForwardState::Running,
            8080,
        );
        assert_eq!(forward_browser_url(&wildcard).unwrap(), "http://127.0.0.1:8080");

        let https = sample_status(
            ForwardSpec::Local {
                bind_host: "127.0.0.1".into(),
                bind_port: 8443,
                dest_host: "internal".into(),
                dest_port: 443,
            },
            ForwardState::Running,
            8443,
        );
        assert_eq!(forward_browser_url(&https).unwrap(), "https://127.0.0.1:8443");

        let ipv6 = sample_status(
            ForwardSpec::Local {
                bind_host: "::".into(),
                bind_port: 3000,
                dest_host: "127.0.0.1".into(),
                dest_port: 3000,
            },
            ForwardState::Running,
            3000,
        );
        assert_eq!(forward_browser_url(&ipv6).unwrap(), "http://[::1]:3000");
    }

    #[test]
    fn rejects_non_running_or_non_local_forwards_for_browser_open() {
        let stopped = sample_status(
            ForwardSpec::Local {
                bind_host: "127.0.0.1".into(),
                bind_port: 8080,
                dest_host: "127.0.0.1".into(),
                dest_port: 80,
            },
            ForwardState::Stopped,
            8080,
        );
        assert_eq!(forward_browser_url(&stopped).unwrap_err().code, "forward.not_running");

        let dynamic = sample_status(
            ForwardSpec::Dynamic {
                bind_host: "127.0.0.1".into(),
                bind_port: 1080,
            },
            ForwardState::Running,
            1080,
        );
        assert_eq!(
            forward_browser_url(&dynamic).unwrap_err().code,
            "forward.browser_unsupported"
        );

        let remote = sample_status(
            ForwardSpec::Remote {
                bind_host: "localhost".into(),
                bind_port: 0,
                dest_host: "127.0.0.1".into(),
                dest_port: 3000,
            },
            ForwardState::Running,
            41234,
        );
        assert_eq!(
            forward_browser_url(&remote).unwrap_err().code,
            "forward.browser_unsupported"
        );
    }
}
