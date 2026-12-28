//! Shell initialization and streaming terminal transcoding.

use std::borrow::Cow;
use std::fmt::Write as _;

use bytes::Bytes;
use encoding_rs::{CoderResult, Decoder, Encoder, EncoderResult, Encoding, UTF_8};
use rove_vault::{EnvVar, HostShellConfig, TmuxConfig};

/// Per-channel options. Use a validated host configuration when opening a saved host.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShellOptions {
    pub startup_command: Option<String>,
    pub env: Vec<EnvVar>,
    pub env_shell_export: bool,
    pub encoding: String,
    pub tmux: TmuxConfig,
}

impl Default for ShellOptions {
    fn default() -> Self {
        Self::from(&HostShellConfig::default())
    }
}

impl From<&HostShellConfig> for ShellOptions {
    fn from(config: &HostShellConfig) -> Self {
        Self {
            startup_command: config.startup_command.clone(),
            env: config.env.clone(),
            env_shell_export: config.env_shell_export,
            encoding: config.encoding.clone(),
            tmux: config.tmux.clone(),
        }
    }
}

pub(crate) struct TerminalCodec(&'static Encoding);

impl TerminalCodec {
    pub(crate) fn new(label: &str) -> Self {
        Self(Encoding::for_label(label.as_bytes()).unwrap_or(UTF_8))
    }

    pub(crate) fn decoder(&self) -> TerminalDecoder {
        TerminalDecoder((self.0 != UTF_8).then(|| self.0.new_decoder_without_bom_handling()))
    }

    pub(crate) fn encoder(&self) -> TerminalEncoder {
        TerminalEncoder((self.0 != UTF_8).then(|| LegacyEncoder {
            utf8: UTF_8.new_decoder_without_bom_handling(),
            target: self.0.new_encoder(),
        }))
    }
}

pub(crate) struct TerminalDecoder(Option<Decoder>);

impl TerminalDecoder {
    pub(crate) fn decode(&mut self, input: Bytes) -> Bytes {
        match &mut self.0 {
            Some(decoder) => Bytes::from(decode(decoder, &input, false)),
            None => input,
        }
    }

    /// Flushes a final incomplete sequence as U+FFFD on remote EOF.
    pub(crate) fn finish(&mut self) -> Bytes {
        match &mut self.0 {
            Some(decoder) => Bytes::from(decode(decoder, &[], true)),
            None => Bytes::new(),
        }
    }
}

fn decode(decoder: &mut Decoder, mut input: &[u8], last: bool) -> String {
    let mut output = String::new();
    loop {
        let capacity = decoder.max_utf8_buffer_length(input.len()).unwrap_or(4096);
        output.reserve(capacity);
        let (result, read, _) = decoder.decode_to_string(input, &mut output, last);
        if result == CoderResult::InputEmpty {
            return output;
        }
        input = &input[read..];
    }
}

pub(crate) struct TerminalEncoder(Option<LegacyEncoder>);

struct LegacyEncoder {
    utf8: Decoder,
    target: Encoder,
}

impl TerminalEncoder {
    pub(crate) fn encode<'a>(&mut self, input: &'a [u8]) -> Cow<'a, [u8]> {
        let Some(encoder) = &mut self.0 else {
            return Cow::Borrowed(input);
        };
        let utf8 = decode(&mut encoder.utf8, input, false);
        let mut input = utf8.as_str();
        let mut output = Vec::new();
        loop {
            output.reserve(input.len().max(4));
            let (result, read) = encoder.target.encode_from_utf8_to_vec_without_replacement(
                input,
                &mut output,
                false,
            );
            input = &input[read..];
            match result {
                EncoderResult::InputEmpty => return Cow::Owned(output),
                EncoderResult::Unmappable(_) => output.push(b'?'),
                EncoderResult::OutputFull => {}
            }
        }
    }
}

/// Quotes `s` as a single POSIX shell word.
pub fn posix_single_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

/// Returns a shell word that preserves control bytes without typing them into the PTY.
fn shell_word(value: &str) -> String {
    if !value.chars().any(|c| c.is_ascii_control()) {
        return posix_single_quote(value);
    }
    let mut escaped = String::new();
    for ch in value.chars() {
        match ch {
            '\\' => escaped.push_str("\\\\"),
            '\n' => escaped.push_str("\\n"),
            ch if ch.is_ascii_control() => {
                let _ = write!(escaped, "\\0{:03o}", ch as u8);
            }
            ch => escaped.push(ch),
        }
    }
    format!("\"$(printf '%b' {})\"", posix_single_quote(&escaped))
}

fn new_tmux_target(create: String, target: &str, attach: &str, commands: &[String]) -> String {
    let mut chain = vec![create];
    for command in commands {
        chain.push(format!(
            "tmux send-keys -t {target} -l -- {} && tmux send-keys -t {target} C-m",
            posix_single_quote(command),
        ));
    }
    chain.push(attach.to_owned());
    chain.join(" && ")
}

/// Builds one POSIX shell input line, without its terminating newline.
pub(crate) fn build_init_script(options: &ShellOptions) -> Option<String> {
    let mut commands = Vec::new();
    if options.env_shell_export {
        commands.extend(
            options
                .env
                .iter()
                .map(|var| format!("export {}={}", var.name, shell_word(&var.value))),
        );
    }
    if let Some(command) = &options.startup_command {
        // Preserve newlines, comments and trailing separators in the original command.
        commands.push(format!("eval {}", shell_word(command)));
    }
    if !options.tmux.enabled {
        return (!commands.is_empty()).then(|| commands.join("; "));
    }

    let session = if options.tmux.session.is_empty() {
        "main"
    } else {
        &options.tmux.session
    };
    let name = posix_single_quote(session);
    let session_target = posix_single_quote(&format!("={session}"));
    let session_window = posix_single_quote(&format!("={session}:"));
    let attach = format!("tmux attach-session -t {session_target}");
    let has_session = format!("tmux has-session -t {session_target} 2>/dev/null");

    let enter = if let Some(window) = &options.tmux.window {
        let target = posix_single_quote(&format!("={session}:={window}"));
        let select_target = if window.bytes().all(|b| b.is_ascii_digit()) {
            posix_single_quote(&format!("={session}:{window}"))
        } else {
            target.clone()
        };
        let window = posix_single_quote(window);
        let new_window = new_tmux_target(
            format!("tmux new-window -t {session_window} -n {window}"),
            &target,
            &attach,
            &commands,
        );
        let new_session = new_tmux_target(
            format!("tmux new-session -d -s {name} -n {window}"),
            &target,
            &attach,
            &commands,
        );
        format!(
            "if {has_session}; then if tmux select-window -t {select_target} 2>/dev/null; \
             then {attach}; else {new_window}; fi; else {new_session}; fi"
        )
    } else {
        let new_session = if commands.is_empty() {
            format!("tmux new-session -s {name}")
        } else {
            new_tmux_target(
                format!("tmux new-session -d -s {name}"),
                &session_window,
                &attach,
                &commands,
            )
        };
        format!("if {has_session}; then {attach}; else {new_session}; fi")
    };
    let mut fallback = vec!["printf 'rove: tmux not found, staying in login shell\\n' >&2".into()];
    fallback.extend(commands);
    Some(format!(
        "if command -v tmux >/dev/null 2>&1; then {enter}; else {}; fi",
        fallback.join("; "),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utf8_passes_through_without_copying() {
        let codec = TerminalCodec::new("utf-8");
        let input = Bytes::from_static("中文".as_bytes());
        let ptr = input.as_ptr();
        assert_eq!(codec.decoder().decode(input).as_ptr(), ptr);
        assert!(matches!(
            codec.encoder().encode(b"echo"),
            Cow::Borrowed(b"echo")
        ));
    }

    #[test]
    fn supported_labels_resolve_to_distinct_legacy_codecs() {
        for &label in &rove_vault::SUPPORTED_ENCODINGS[1..] {
            assert_ne!(TerminalCodec::new(label).0, UTF_8, "{label}");
        }
    }

    #[test]
    fn gb18030_and_shift_jis_round_trip_across_split_packets() {
        for (label, text, remote) in [
            (
                "gb18030",
                "中𠀀\n",
                &[0xd6, 0xd0, 0x95, 0x32, 0x82, 0x36, 0x0a][..],
            ),
            (
                "shift_jis",
                "日本語\n",
                &[0x93, 0xfa, 0x96, 0x7b, 0x8c, 0xea, 0x0a][..],
            ),
        ] {
            let codec = TerminalCodec::new(label);
            let mut decoder = codec.decoder();
            let decoded: Vec<_> = remote
                .iter()
                .flat_map(|&byte| decoder.decode(Bytes::from(vec![byte])))
                .collect();
            assert_eq!(decoded, text.as_bytes(), "{label}");
            assert!(decoder.finish().is_empty());

            let mut encoder = codec.encoder();
            let encoded: Vec<_> = text
                .as_bytes()
                .iter()
                .flat_map(|byte| encoder.encode(std::slice::from_ref(byte)).into_owned())
                .collect();
            assert_eq!(encoded, remote, "{label}");
        }
    }

    #[test]
    fn legacy_codecs_handle_invalid_or_unmappable_sequences() {
        let codec = TerminalCodec::new("shift_jis");
        let mut decoder = codec.decoder();
        assert!(decoder.decode(Bytes::from_static(b"\x82")).is_empty());
        assert_eq!(decoder.finish(), "�");
        let mut encoder = codec.encoder();
        assert_eq!(encoder.encode("👋".as_bytes()).as_ref(), b"?");
        assert_eq!(encoder.encode(b"\xffabc").as_ref(), b"?abc");
    }

    #[test]
    fn quotes_posix_arguments() {
        assert_eq!(posix_single_quote(""), "''");
        assert_eq!(posix_single_quote("it's $HOME"), "'it'\\''s $HOME'");
    }

    #[test]
    fn empty_options_and_native_env_require_no_shell_input() {
        let mut options = ShellOptions::default();
        assert_eq!(build_init_script(&options), None);
        options.env.push(EnvVar {
            name: "EXAMPLE".into(),
            value: "hello".into(),
        });
        assert_eq!(build_init_script(&options), None);
    }

    #[cfg(unix)]
    fn run_script(prelude: &str, options: &ShellOptions) -> (String, String) {
        let script = build_init_script(options).unwrap();
        assert!(!script.contains(['\r', '\n']), "{script}");
        let output = std::process::Command::new("/bin/sh")
            .args(["-c", &format!("{prelude}\n{script}")])
            .output()
            .unwrap();
        (
            String::from_utf8(output.stdout).unwrap(),
            String::from_utf8(output.stderr).unwrap(),
        )
    }

    #[cfg(unix)]
    #[test]
    fn startup_runs_in_the_login_shell_with_exports_and_multiline_syntax() {
        let mut options = ShellOptions {
            startup_command: Some(
                "cd /tmp; # comment\nif test -n \"$PWD\"; then\n  printf '%s' \"$PWD\"\nfi;".into(),
            ),
            ..Default::default()
        };
        assert_eq!(run_script("", &options), ("/tmp".into(), String::new()));

        let value = " a'b $(printf broken) \t \\n ";
        options.startup_command = Some("printf '%s' \"$ROVE_VAR\"".into());
        options.env = vec![EnvVar {
            name: "ROVE_VAR".into(),
            value: value.into(),
        }];
        options.env_shell_export = true;
        assert_eq!(run_script("", &options), (value.into(), String::new()));
        options.startup_command = None;
        assert!(
            build_init_script(&options)
                .unwrap()
                .starts_with("export ROVE_VAR=")
        );
    }

    #[cfg(unix)]
    const FAKE_TMUX: &str = r#"
tmux() {
    printf '%s\n' "$*"
    case "$1" in
        has-session) test "$SESSION_EXISTS" = yes ;;
        select-window) test "$WINDOW_EXISTS" = yes ;;
        new-session|new-window) test "$CREATE_FAILS" != yes ;;
    esac
}
"#;

    #[cfg(unix)]
    #[test]
    fn tmux_enters_the_named_session_or_creates_it() {
        let mut options = ShellOptions {
            tmux: TmuxConfig {
                enabled: true,
                ..Default::default()
            },
            ..Default::default()
        };
        assert_eq!(
            run_script(FAKE_TMUX, &options)
                .0
                .lines()
                .collect::<Vec<_>>(),
            ["has-session -t =main", "new-session -s main"]
        );
        options.startup_command = Some("echo started".into());
        assert_eq!(
            run_script(FAKE_TMUX, &options)
                .0
                .lines()
                .collect::<Vec<_>>(),
            [
                "has-session -t =main",
                "new-session -d -s main",
                "send-keys -t =main: -l -- eval 'echo started'",
                "send-keys -t =main: C-m",
                "attach-session -t =main",
            ]
        );
        let already_present = format!("{FAKE_TMUX}\nSESSION_EXISTS=yes");
        assert_eq!(
            run_script(&already_present, &options)
                .0
                .lines()
                .collect::<Vec<_>>(),
            ["has-session -t =main", "attach-session -t =main"]
        );
    }

    #[cfg(unix)]
    #[test]
    fn tmux_sends_exports_and_startup_only_to_new_windows() {
        let options = ShellOptions {
            tmux: TmuxConfig {
                enabled: true,
                session: "work".into(),
                window: Some("logs".into()),
            },
            startup_command: Some("echo one\necho two".into()),
            env: vec![EnvVar {
                name: "ROVE_VAR".into(),
                value: "a'b".into(),
            }],
            env_shell_export: true,
            ..Default::default()
        };
        let attached = run_script(
            &format!("{FAKE_TMUX}\nSESSION_EXISTS=yes\nWINDOW_EXISTS=yes"),
            &options,
        )
        .0;
        assert_eq!(
            attached.lines().collect::<Vec<_>>(),
            [
                "has-session -t =work",
                "select-window -t =work:=logs",
                "attach-session -t =work"
            ]
        );

        for (exists, create) in [
            ("yes", "new-window -t =work: -n logs"),
            ("no", "new-session -d -s work -n logs"),
        ] {
            let entered = run_script(&format!("{FAKE_TMUX}\nSESSION_EXISTS={exists}"), &options).0;
            assert!(entered.contains(create), "{entered}");
            assert!(entered.ends_with(concat!(
                "send-keys -t =work:=logs -l -- export ROVE_VAR='a'\\''b'\n",
                "send-keys -t =work:=logs C-m\n",
                "send-keys -t =work:=logs -l -- eval \"$(printf '%b' 'echo one\\necho two')\"\n",
                "send-keys -t =work:=logs C-m\n",
                "attach-session -t =work\n",
            )), "{entered}");
        }

        let failed = run_script(&format!("{FAKE_TMUX}\nCREATE_FAILS=yes"), &options).0;
        assert_eq!(
            failed.lines().collect::<Vec<_>>(),
            ["has-session -t =work", "new-session -d -s work -n logs"]
        );
    }

    #[cfg(unix)]
    #[test]
    fn tmux_numeric_window_selects_by_index_target() {
        let options = ShellOptions {
            tmux: TmuxConfig {
                enabled: true,
                session: "work".into(),
                window: Some("1".into()),
            },
            ..Default::default()
        };
        let attached = run_script(
            &format!("{FAKE_TMUX}\nSESSION_EXISTS=yes\nWINDOW_EXISTS=yes"),
            &options,
        )
        .0;
        assert_eq!(
            attached.lines().collect::<Vec<_>>(),
            [
                "has-session -t =work",
                "select-window -t =work:1",
                "attach-session -t =work",
            ]
        );
    }

    #[cfg(unix)]
    #[test]
    fn missing_tmux_reports_fallback_and_runs_startup_in_login_shell() {
        let options = ShellOptions {
            tmux: TmuxConfig {
                enabled: true,
                session: "work".into(),
                ..Default::default()
            },
            env: vec![EnvVar {
                name: "ROVE_VAR".into(),
                value: "fallback".into(),
            }],
            env_shell_export: true,
            startup_command: Some("printf '%s' \"$ROVE_VAR\"".into()),
            ..Default::default()
        };
        assert_eq!(
            run_script("PATH=/nonexistent", &options),
            (
                "fallback".into(),
                "rove: tmux not found, staying in login shell\n".into()
            )
        );
    }
}
