//! Persistent AI agent memory, separate from user-authored host notes.
//!
//! Memory is partitioned by `scope`:
//! - `"global"`: cross-host user preferences and workflow conventions
//! - `"local"`: discoveries about this local computer
//! - `"host:<HostId>"`: per-saved-host operational knowledge (deleted with the host)
//!
//! Memory never stores credentials, private keys, API keys, or tokens.

use rusqlite::{OptionalExtension, params};

use crate::model::now_millis;
use crate::{HostId, Vault, VaultError};

/// Longest memory kept for one scope, in bytes.
pub const MAX_MEMORY: usize = 8 * 1024;

/// Validates an agent memory scope (`"global"`, `"local"`, or `"host:<HostId>"`).
pub fn validate_memory_scope(scope: &str) -> Result<(), VaultError> {
    if scope == "global" || scope == "local" {
        return Ok(());
    }
    if let Some(raw_id) = scope.strip_prefix("host:") {
        raw_id
            .parse::<HostId>()
            .map_err(|_| VaultError::Invalid(format!("invalid host memory scope: {scope:?}")))?;
        return Ok(());
    }
    Err(VaultError::Invalid(format!(
        "unsupported memory scope: {scope:?}"
    )))
}

/// Heuristic guard to prevent credentials, private keys, or inline API tokens from being persisted
/// in plain agent memory.
pub fn contains_secret_pattern(text: &str) -> bool {
    if text.contains("-----BEGIN ") && text.contains("PRIVATE KEY-----") {
        return true;
    }
    for prefix in [
        "sk-ant-",
        "sk-proj-",
        "sk-or-",
        "ghp_",
        "gho_",
        "ghu_",
        "ghs_",
        "github_pat_",
        "glpat-",
        "xoxb-",
        "xoxp-",
    ] {
        if text.contains(prefix) {
            return true;
        }
    }
    for token in text.split(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | ',' | ';')) {
        if token.len() == 20
            && token.starts_with("AKIA")
            && token[4..]
                .bytes()
                .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
        {
            return true;
        }
        if token.starts_with("sk-")
            && token.len() >= 24
            && token[3..]
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        {
            return true;
        }
    }
    for line in text.lines() {
        let lower = line.to_ascii_lowercase();
        for key in [
            "password=",
            "password:",
            "passwd=",
            "api_key=",
            "api_key:",
            "apikey=",
            "secret_key=",
            "access_token=",
            "private_key=",
        ] {
            if let Some(pos) = lower.find(key) {
                let after = line[pos + key.len()..].trim();
                if after.len() >= 6
                    && !after.starts_with('<')
                    && !after.starts_with('$')
                    && !after.starts_with("...")
                    && !after.starts_with('*')
                {
                    return true;
                }
            }
        }
    }
    false
}

impl Vault {
    /// Reads the stored AI memory for `scope`; empty string when none is stored.
    pub fn agent_memory(&self, scope: &str) -> Result<String, VaultError> {
        validate_memory_scope(scope)?;
        Ok(self
            .conn
            .lock()
            .query_row(
                "SELECT text FROM agent_memory WHERE scope = ?1",
                params![scope],
                |row| row.get(0),
            )
            .optional()?
            .unwrap_or_default())
    }

    /// Replaces the AI memory for `scope`; empty text clears it. Refuses oversized content,
    /// control characters, and obvious secret/credential patterns.
    pub fn set_agent_memory(&self, scope: &str, text: &str) -> Result<(), VaultError> {
        validate_memory_scope(scope)?;
        if let Some(raw_id) = scope.strip_prefix("host:") {
            let host_id: HostId = raw_id
                .parse()
                .map_err(|_| VaultError::Invalid(format!("invalid host scope: {scope:?}")))?;
            self.host(host_id)?;
        }
        let text = text.trim();
        if text.len() > MAX_MEMORY {
            return Err(VaultError::Invalid(format!(
                "agent memory is limited to {MAX_MEMORY} bytes"
            )));
        }
        if text
            .chars()
            .any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t'))
        {
            return Err(VaultError::Invalid(
                "agent memory contains control characters".into(),
            ));
        }
        if contains_secret_pattern(text) {
            return Err(VaultError::Invalid(
                "agent memory must not contain passwords, private keys, API keys, or tokens".into(),
            ));
        }
        let conn = self.conn.lock();
        if text.is_empty() {
            conn.execute("DELETE FROM agent_memory WHERE scope = ?1", params![scope])?;
        } else {
            conn.execute(
                "INSERT OR REPLACE INTO agent_memory (scope, text, updated_at) VALUES (?1, ?2, ?3)",
                params![scope, text, now_millis()],
            )?;
        }
        Ok(())
    }

    /// Clears stored AI memory for `scope`.
    pub fn clear_agent_memory(&self, scope: &str) -> Result<(), VaultError> {
        validate_memory_scope(scope)?;
        self.conn.lock().execute(
            "DELETE FROM agent_memory WHERE scope = ?1",
            params![scope],
        )?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::{AuthMethod, HostDraft, HostRoute, MemoryKeyCache};

    #[test]
    fn stores_clears_and_cascades_agent_memory_and_blocks_secrets() {
        let vault = Vault::open_in_memory(Arc::new(MemoryKeyCache::default())).unwrap();
        assert_eq!(vault.agent_memory("global").unwrap(), "");
        vault
            .set_agent_memory("global", "- Prefer concise Chinese answers\n- Use systemctl")
            .unwrap();
        assert!(vault.agent_memory("global").unwrap().contains("systemctl"));

        vault
            .set_agent_memory("local", "- macOS Apple Silicon workstation")
            .unwrap();
        assert!(vault.agent_memory("local").unwrap().contains("macOS"));

        // Invalid scopes rejected
        assert!(vault.agent_memory("unknown").is_err());
        assert!(vault.set_agent_memory("host:not-a-uuid", "x").is_err());

        // Secret patterns rejected
        assert!(
            vault
                .set_agent_memory(
                    "global",
                    "-----BEGIN OPENSSH PRIVATE KEY-----\nabc\n-----END OPENSSH PRIVATE KEY-----"
                )
                .is_err()
        );
        assert!(
            vault
                .set_agent_memory("global", "token: sk-1234567890abcdefghijklmnop")
                .is_err()
        );
        assert!(
            vault
                .set_agent_memory("global", "db password=supersecretvalue")
                .is_err()
        );

        // Host memory cascades on host delete
        let host = vault
            .create_host(HostDraft {
                name: "prod".into(),
                hostname: "10.0.0.1".into(),
                port: 22,
                username: "root".into(),
                auth: AuthMethod::Agent,
                group: None,
                tags: vec![],
                route: HostRoute::Direct,
                shell: crate::HostShellConfig::default(),
            })
            .unwrap();
        let scope = format!("host:{}", host.id);
        vault
            .set_agent_memory(&scope, "- nginx config at /etc/nginx/conf.d")
            .unwrap();
        assert!(vault.agent_memory(&scope).unwrap().contains("nginx"));
        vault.delete_host(host.id).unwrap();
        assert_eq!(vault.agent_memory(&scope).unwrap(), "");
    }
}
