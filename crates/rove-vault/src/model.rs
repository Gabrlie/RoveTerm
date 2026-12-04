//! Host, secret and known-host records.

use std::collections::HashSet;
use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};
use uuid::Uuid;
use zeroize::Zeroizing;

use crate::VaultError;

/// Opaque identifier of a saved host.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct HostId(Uuid);

impl HostId {
    /// Generates a new time-ordered identifier.
    pub fn new() -> Self {
        Self(Uuid::now_v7())
    }
}

impl Default for HostId {
    fn default() -> Self {
        Self::new()
    }
}

impl fmt::Display for HostId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

impl FromStr for HostId {
    type Err = VaultError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Uuid::parse_str(s).map(Self).map_err(|_| {
            VaultError::Invalid(format!(
                "invalid host id `{}`",
                s.chars().take(64).collect::<String>()
            ))
        })
    }
}

/// How a host authenticates. Secrets for `Password` and `PrivateKey` live in the encrypted secret
/// store; the others need none, except an optional passphrase for `KeyFile`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "method", rename_all = "snake_case")]
pub enum AuthMethod {
    /// Password stored in the vault, or asked for when none is stored.
    Password,
    /// Private key stored in the vault.
    PrivateKey,
    /// Private key read from a file on this device.
    KeyFile {
        /// Path to the private key file.
        path: String,
    },
    /// A key from the key library.
    Key {
        /// The library key.
        key: crate::KeyId,
    },
    /// Keys offered by the running SSH agent.
    Agent,
    /// Ask for a password or keyboard-interactive responses at every connection.
    Interactive,
}

/// How the TCP connection to a host is made.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum HostRoute {
    /// Connect directly.
    #[default]
    Direct,
    /// Tunnel through an SSH connection to another saved host (`ProxyJump`).
    Jump {
        /// The jump host.
        host: HostId,
    },
    /// Connect through an HTTP `CONNECT` or SOCKS5 proxy without authentication.
    Proxy {
        /// Proxy protocol.
        protocol: ProxyProtocol,
        /// Proxy host name or address.
        host: String,
        /// Proxy port.
        port: u16,
    },
    /// Connect through this device's embedded tailnet.
    Tailscale {
        /// Stable identity used to resolve the peer when its name has changed.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        peer_id: Option<String>,
    },
}

/// Protocol of a [`HostRoute::Proxy`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProxyProtocol {
    /// HTTP `CONNECT`.
    Http,
    /// SOCKS5 `CONNECT` with the destination name resolved by the proxy.
    Socks5,
}

/// Character encodings supported by interactive SSH shells.
pub const SUPPORTED_ENCODINGS: &[&str] = &[
    "utf-8",
    "gb18030",
    "big5",
    "shift_jis",
    "euc-jp",
    "euc-kr",
    "windows-1252",
    "windows-1251",
    "koi8-r",
];

/// A non-secret environment variable for an interactive shell.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EnvVar {
    pub name: String,
    pub value: String,
}

/// Direct tmux session and optional window to enter after login.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct TmuxConfig {
    pub enabled: bool,
    pub session: String,
    pub window: Option<String>,
}

/// Per-host settings for opening interactive SSH shells.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct HostShellConfig {
    pub startup_command: Option<String>,
    pub env: Vec<EnvVar>,
    pub env_shell_export: bool,
    pub encoding: String,
    pub tmux: TmuxConfig,
}

impl Default for HostShellConfig {
    fn default() -> Self {
        Self {
            startup_command: None,
            env: Vec::new(),
            env_shell_export: false,
            encoding: "utf-8".into(),
            tmux: TmuxConfig::default(),
        }
    }
}

impl HostShellConfig {
    /// Whether the configuration can be represented by an absent record.
    pub fn is_default(&self) -> bool {
        self.startup_command.is_none()
            && self.env.is_empty()
            && !self.env_shell_export
            && self.encoding == "utf-8"
            && self.tmux == TmuxConfig::default()
    }

    /// Checks shell input limits and returns the normalized options.
    pub fn validate(mut self) -> Result<Self, VaultError> {
        self.startup_command = self.startup_command.and_then(trim_nonempty);
        if self
            .startup_command
            .as_ref()
            .is_some_and(|cmd| cmd.len() > 4096 || cmd.contains('\0'))
        {
            return Err(VaultError::Invalid(
                "startup command must be at most 4096 bytes without NUL".into(),
            ));
        }

        if self.env.len() > 32 {
            return Err(VaultError::Invalid(
                "at most 32 environment variables".into(),
            ));
        }
        let mut names = HashSet::new();
        for var in &mut self.env {
            var.name = var.name.trim().to_owned();
            let mut bytes = var.name.bytes();
            if var.name.len() > 128
                || !bytes
                    .next()
                    .is_some_and(|b| b.is_ascii_alphabetic() || b == b'_')
                || !bytes.all(|b| b.is_ascii_alphanumeric() || b == b'_')
            {
                return Err(VaultError::Invalid(
                    "invalid environment variable name".into(),
                ));
            }
            if !names.insert(var.name.as_str()) {
                return Err(VaultError::Invalid(
                    "duplicate environment variable name".into(),
                ));
            }
            if var.value.len() > 2048 || var.value.contains(['\0', '\r', '\n']) {
                return Err(VaultError::Invalid(
                    "invalid environment variable value".into(),
                ));
            }
        }

        self.encoding = self.encoding.trim().to_ascii_lowercase();
        if self.encoding.is_empty() {
            self.encoding = "utf-8".into();
        }
        if !SUPPORTED_ENCODINGS.contains(&self.encoding.as_str()) {
            return Err(VaultError::Invalid("unsupported shell encoding".into()));
        }

        self.tmux.session = self.tmux.session.trim().to_owned();
        self.tmux.window = self.tmux.window.and_then(trim_nonempty);
        if self.tmux.enabled && self.tmux.session.is_empty() {
            self.tmux.session = "main".to_owned();
        }
        let valid_tmux_name = |name: &str| {
            name.len() <= 64
                && name
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
        };
        if !valid_tmux_name(&self.tmux.session)
            || !self.tmux.window.as_deref().is_none_or(valid_tmux_name)
        {
            return Err(VaultError::Invalid(
                "invalid tmux session or window name".into(),
            ));
        }
        Ok(self)
    }

    pub(crate) fn storage_json(&self) -> Result<Option<String>, VaultError> {
        Ok((!self.is_default())
            .then(|| serde_json::to_string(self))
            .transpose()?)
    }
}

fn trim_nonempty(value: String) -> Option<String> {
    let value = value.trim();
    (!value.is_empty()).then(|| value.to_owned())
}

/// A saved host as stored and listed. Contains no secrets.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Host {
    /// Identifier.
    pub id: HostId,
    /// Display name.
    pub name: String,
    /// Optional group for the sidebar.
    pub group: Option<String>,
    /// DNS name or IP address.
    pub hostname: String,
    /// TCP port.
    pub port: u16,
    /// Login user.
    pub username: String,
    /// Authentication method.
    pub auth: AuthMethod,
    /// How the connection is made.
    pub route: HostRoute,
    /// Interactive SSH shell settings.
    #[serde(default, skip_serializing_if = "HostShellConfig::is_default")]
    pub shell: HostShellConfig,
    /// Free-form tags.
    pub tags: Vec<String>,
    /// Creation time, Unix milliseconds.
    pub created_at: i64,
    /// Last modification time, Unix milliseconds.
    pub updated_at: i64,
    /// Last successful connection, Unix milliseconds.
    pub last_connected_at: Option<i64>,
    /// Operating system detected on the last connection; `None` until detected.
    #[serde(default)]
    pub os: Option<HostOs>,
}

/// The operating system of a host, as `/etc/os-release` (or `uname`) reports it. Identifies the
/// system for display only.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostOs {
    /// `ID`, such as `ubuntu`; `macos` or `freebsd` from `uname`.
    pub id: String,
    /// `ID_LIKE`, most specific first, such as `["rhel", "fedora"]`.
    #[serde(default)]
    pub like: Vec<String>,
    /// `PRETTY_NAME`, such as `Ubuntu 24.04.4 LTS`; may be empty.
    #[serde(default)]
    pub name: String,
}

impl HostOs {
    /// Checks the identifiers (lowercase letters, digits, `.`, `_`, `-`; 1–32 characters; at most
    /// 8 `like` entries) and trims the name to 100 characters of printable text.
    pub fn validate(mut self) -> Result<Self, VaultError> {
        let slug = |value: &str| {
            !value.is_empty()
                && value.len() <= 32
                && value.chars().all(|c| {
                    c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '.' | '_' | '-')
                })
        };
        if !slug(&self.id) || self.like.len() > 8 || !self.like.iter().all(|like| slug(like)) {
            return Err(VaultError::Invalid("invalid operating system id".into()));
        }
        self.name = self
            .name
            .chars()
            .filter(|c| !c.is_control())
            .take(100)
            .collect::<String>()
            .trim()
            .to_owned();
        Ok(self)
    }
}

/// Input for creating or updating a host. Validated by [`HostDraft::validate`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostDraft {
    /// Display name; empty falls back to `hostname`.
    #[serde(default)]
    pub name: String,
    /// Optional group.
    #[serde(default)]
    pub group: Option<String>,
    /// DNS name or IP address.
    pub hostname: String,
    /// TCP port.
    #[serde(default = "default_port")]
    pub port: u16,
    /// Login user.
    pub username: String,
    /// Authentication method.
    pub auth: AuthMethod,
    /// How the connection is made. Jump hosts are checked by the vault, which knows the other
    /// hosts.
    #[serde(default)]
    pub route: HostRoute,
    /// Interactive SSH shell settings.
    #[serde(default, skip_serializing_if = "HostShellConfig::is_default")]
    pub shell: HostShellConfig,
    /// Free-form tags.
    #[serde(default)]
    pub tags: Vec<String>,
}

fn default_port() -> u16 {
    22
}

impl HostDraft {
    /// Trims text fields and checks lengths and characters. Returns the normalized draft.
    pub fn validate(mut self) -> Result<Self, VaultError> {
        self.hostname = self.hostname.trim().to_owned();
        self.username = self.username.trim().to_owned();
        self.name = self.name.trim().to_owned();
        self.group = self
            .group
            .map(|group| group.trim().to_owned())
            .filter(|group| !group.is_empty());
        self.tags = self
            .tags
            .into_iter()
            .map(|tag| tag.trim().to_owned())
            .filter(|tag| !tag.is_empty())
            .collect();
        if self.hostname.is_empty()
            || self.hostname.len() > 255
            || self.hostname.chars().any(char::is_whitespace)
        {
            return Err(VaultError::Invalid(
                "hostname must be 1-255 characters without spaces".into(),
            ));
        }
        if self.username.is_empty()
            || self.username.len() > 64
            || self.username.chars().any(char::is_whitespace)
        {
            return Err(VaultError::Invalid(
                "username must be 1-64 characters without spaces".into(),
            ));
        }
        if self.port == 0 {
            return Err(VaultError::Invalid("port must be 1-65535".into()));
        }
        if self.name.is_empty() {
            self.name = self.hostname.clone();
        }
        if self.name.chars().count() > 128
            || self
                .group
                .as_ref()
                .is_some_and(|group| group.chars().count() > 64)
        {
            return Err(VaultError::Invalid("name or group too long".into()));
        }
        if self.tags.len() > 32 || self.tags.iter().any(|tag| tag.chars().count() > 32) {
            return Err(VaultError::Invalid(
                "at most 32 tags of up to 32 characters".into(),
            ));
        }
        if let AuthMethod::KeyFile { path } = &self.auth
            && path.trim().is_empty()
        {
            return Err(VaultError::Invalid(
                "key file path must not be empty".into(),
            ));
        }
        if let HostRoute::Proxy { host, port, .. } = &mut self.route {
            *host = host.trim().to_owned();
            if host.is_empty() || host.len() > 255 || host.chars().any(char::is_whitespace) {
                return Err(VaultError::Invalid(
                    "proxy host must be 1-255 characters without spaces".into(),
                ));
            }
            if *port == 0 {
                return Err(VaultError::Invalid("proxy port must be 1-65535".into()));
            }
        }
        if let HostRoute::Tailscale { peer_id: Some(id) } = &mut self.route {
            *id = id.trim().to_owned();
            if id.is_empty()
                || id.len() > 256
                || id.chars().any(|c| c.is_whitespace() || c.is_control())
            {
                return Err(VaultError::Invalid(
                    "invalid Tailscale peer identity".into(),
                ));
            }
        }
        self.shell = self.shell.validate()?;
        Ok(self)
    }
}

/// A host's stored secret. Zeroized on drop; `Debug` never prints contents.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Secret {
    /// Login password.
    Password {
        /// The password.
        password: Zeroizing<String>,
    },
    /// Private key in OpenSSH or PEM text form.
    PrivateKey {
        /// Key text.
        key: Zeroizing<String>,
        /// Passphrase protecting the key, if any.
        passphrase: Option<Zeroizing<String>>,
    },
    /// Passphrase for an [`AuthMethod::KeyFile`] key.
    Passphrase {
        /// The passphrase.
        passphrase: Zeroizing<String>,
    },
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let kind = match self {
            Self::Password { .. } => "Password",
            Self::PrivateKey { .. } => "PrivateKey",
            Self::Passphrase { .. } => "Passphrase",
        };
        write!(f, "Secret::{kind}(..)")
    }
}

/// Result of comparing a server's host key with the known-hosts table.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum KnownHostStatus {
    /// The presented key matches the trusted key.
    Trusted,
    /// No key is recorded for this host and port.
    Unknown,
    /// A different key is recorded: possible man-in-the-middle attack.
    Mismatch {
        /// Algorithm of the recorded key.
        expected_algorithm: String,
        /// SHA-256 fingerprint of the recorded key.
        expected_fingerprint: String,
    },
}

/// A server public key presented during the SSH handshake.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostKey {
    /// Key algorithm, for example `ssh-ed25519`.
    pub algorithm: String,
    /// Public key in OpenSSH single-line form.
    pub public_key: String,
    /// `SHA256:` fingerprint for display.
    pub fingerprint: String,
}

/// Current Unix time in milliseconds.
pub(crate) fn now_millis() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| i64::try_from(duration.as_millis()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn draft() -> HostDraft {
        HostDraft {
            name: " ".into(),
            group: Some("  ".into()),
            hostname: " example.com ".into(),
            port: 22,
            username: "root".into(),
            auth: AuthMethod::Agent,
            route: HostRoute::Direct,
            shell: HostShellConfig::default(),
            tags: vec![" prod ".into(), "".into()],
        }
    }

    #[test]
    fn validate_checks_proxy_routes() {
        let proxy = |host: &str, port| HostDraft {
            route: HostRoute::Proxy {
                protocol: ProxyProtocol::Socks5,
                host: host.into(),
                port,
            },
            ..draft()
        };
        let ok = proxy(" 127.0.0.1 ", 7890).validate().unwrap();
        assert!(matches!(ok.route, HostRoute::Proxy { ref host, .. } if host == "127.0.0.1"));
        assert!(proxy("", 7890).validate().is_err());
        assert!(proxy("a b", 7890).validate().is_err());
        assert!(proxy("proxy", 0).validate().is_err());
        let parsed: HostDraft =
            serde_json::from_str(r#"{"hostname":"h","username":"u","auth":{"method":"agent"}}"#)
                .unwrap();
        assert_eq!(parsed.route, HostRoute::Direct);
    }

    #[test]
    fn validate_normalizes_fields() {
        let draft = draft().validate().unwrap();
        assert_eq!(draft.hostname, "example.com");
        assert_eq!(draft.name, "example.com");
        assert_eq!(draft.group, None);
        assert_eq!(draft.tags, vec!["prod".to_owned()]);
    }

    #[test]
    fn validate_rejects_bad_input() {
        assert!(
            HostDraft {
                hostname: "a b".into(),
                ..draft()
            }
            .validate()
            .is_err()
        );
        assert!(
            HostDraft {
                username: "".into(),
                ..draft()
            }
            .validate()
            .is_err()
        );
        assert!(HostDraft { port: 0, ..draft() }.validate().is_err());
        assert!(
            HostDraft {
                auth: AuthMethod::KeyFile { path: " ".into() },
                ..draft()
            }
            .validate()
            .is_err()
        );
    }

    #[test]
    fn secret_debug_is_redacted() {
        let secret = Secret::Password {
            password: Zeroizing::new("hunter2".into()),
        };
        assert_eq!(format!("{secret:?}"), "Secret::Password(..)");
    }

    #[test]
    fn shell_config_normalizes_defaults_and_tmux_target() {
        let parse: HostDraft =
            serde_json::from_str(r#"{"hostname":"h","username":"u","auth":{"method":"agent"}}"#)
                .unwrap();
        assert!(parse.shell.is_default());
        let config = HostShellConfig {
            startup_command: Some(" \n\t ".into()),
            encoding: " ".into(),
            tmux: TmuxConfig {
                session: " ".into(),
                window: Some("  ".into()),
                ..Default::default()
            },
            ..Default::default()
        };
        assert!(config.clone().validate().unwrap().is_default());
        let mut config = config;
        config.tmux.enabled = true;
        let normalized = config.validate().unwrap();
        assert_eq!(normalized.tmux.session, "main");
        assert_eq!(normalized.tmux.window, None);
        assert!(!normalized.is_default());
        for encoding in SUPPORTED_ENCODINGS {
            let config = HostShellConfig {
                encoding: format!(" {} ", encoding.to_ascii_uppercase()),
                ..Default::default()
            };
            assert_eq!(config.validate().unwrap().encoding, *encoding);
        }
        assert!(
            HostShellConfig {
                encoding: "utf-16".into(),
                ..Default::default()
            }
            .validate()
            .is_err()
        );
    }

    #[test]
    fn shell_config_checks_command_and_env_limits() {
        for command in ["a\0b".into(), "é".repeat(2049)] {
            assert!(
                HostShellConfig {
                    startup_command: Some(command),
                    ..Default::default()
                }
                .validate()
                .is_err()
            );
        }
        let command = "é".repeat(2048);
        let config = HostShellConfig {
            startup_command: Some(format!(" {command} ")),
            ..Default::default()
        };
        assert_eq!(config.validate().unwrap().startup_command, Some(command));
        let var = |name: &str, value: &str| EnvVar {
            name: name.into(),
            value: value.into(),
        };
        let config = |env| HostShellConfig {
            env,
            ..Default::default()
        };
        for name in ["", " ", "1VAR", "A-B", "A=B", "A B", "Aé", &"A".repeat(129)] {
            assert!(config(vec![var(name, "")]).validate().is_err(), "{name:?}");
        }
        for value in ["a\0b", "a\nb", "a\rb", &"é".repeat(1025)] {
            assert!(
                config(vec![var("KEY", value)]).validate().is_err(),
                "{value:?}"
            );
        }
        let name = format!(" _{}0 ", "X".repeat(126));
        let value = format!(" {} ", "é".repeat(1023));
        assert_eq!(
            config(vec![var(&name, &value)]).validate().unwrap().env,
            [var(name.trim(), &value)],
        );
        assert!(
            config(vec![var("KEY", ""), var(" KEY ", "duplicate")])
                .validate()
                .is_err()
        );
        let vars = |count| {
            (0..count)
                .map(|index| var(&format!("VAR_{index}"), ""))
                .collect()
        };
        assert!(config(vars(32)).validate().is_ok());
        assert!(config(vars(33)).validate().is_err());
    }

    #[test]
    fn shell_config_validates_configured_tmux_names_even_when_disabled() {
        let config = |session: &str, window: &str| HostShellConfig {
            tmux: TmuxConfig {
                enabled: false,
                session: session.into(),
                window: Some(window.into()),
            },
            ..Default::default()
        };
        let allowed = "aZ_0-".repeat(12);
        let allowed = format!("{allowed}A_-9");
        let normalized = config(&format!(" {allowed} "), " work-log_42 ")
            .validate()
            .unwrap();
        assert_eq!(normalized.tmux.session, allowed);
        assert_eq!(normalized.tmux.window.as_deref(), Some("work-log_42"));
        for name in ["a:b", "a.b", "a b", "é", &"a".repeat(65)] {
            assert!(config(name, "window").validate().is_err(), "{name:?}");
            assert!(config("session", name).validate().is_err(), "{name:?}");
        }
    }
}
