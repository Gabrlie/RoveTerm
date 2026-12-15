//! The model client of the built-in assistant: one streaming completion with function tools
//! against a provider's base URL, in one of three wire formats — OpenAI Chat Completions, OpenAI
//! Responses and Anthropic Messages. The API key goes only into a request header; it is never
//! logged, and error texts that could quote it are scrubbed.

use std::time::{Duration, Instant};

use futures::StreamExt;
use rove_http::reqwest::{self, Url};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use zeroize::Zeroizing;

/// Largest response body read from one completion.
const MAX_BODY: usize = 8 * 1024 * 1024;
/// `max_tokens` an Anthropic request sends when none is configured (the format requires one).
pub const ANTHROPIC_MAX_TOKENS: u32 = 32_000;

/// How a provider is spoken to.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Format {
    /// OpenAI Chat Completions (`/chat/completions`), which most providers also speak.
    #[default]
    Chat,
    /// OpenAI Responses (`/responses`).
    Responses,
    /// Anthropic Messages (`/messages`).
    Anthropic,
}

/// How much the model should reason, where the format can set it; each format takes the
/// nearest level it knows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Effort {
    Minimal,
    Low,
    Medium,
    High,
    #[serde(rename = "xhigh")]
    XHigh,
    Max,
}

impl Effort {
    /// OpenAI's `reasoning_effort` / `reasoning.effort`: `minimal` to `xhigh`.
    fn openai(self) -> &'static str {
        match self {
            Self::Minimal => "minimal",
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
            Self::XHigh | Self::Max => "xhigh",
        }
    }

    /// Anthropic's `output_config.effort`: `low` to `max`.
    fn anthropic(self) -> &'static str {
        match self {
            Self::Minimal | Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
            Self::XHigh => "xhigh",
            Self::Max => "max",
        }
    }
}

/// Where and how to reach a model.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Endpoint {
    pub format: Format,
    /// Base URL including the API version path, such as `https://api.openai.com/v1`.
    pub base_url: String,
    pub model: String,
    pub max_tokens: Option<u32>,
    pub effort: Option<Effort>,
}

/// A function the model may call.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ToolSpec {
    pub name: String,
    pub description: String,
    /// JSON schema of the arguments.
    pub parameters: Value,
}

/// One function call the model made.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolCall {
    pub id: String,
    pub name: String,
    /// The arguments as JSON text, exactly as the model produced them.
    pub arguments: String,
}

/// One message of a conversation.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "role", rename_all = "snake_case")]
pub enum Message {
    User {
        text: String,
    },
    Assistant {
        text: String,
        tool_calls: Vec<ToolCall>,
        /// What the provider needs back verbatim (Anthropic's signed thinking blocks).
        opaque: Option<Value>,
    },
    /// The result of `call_id`.
    Tool {
        call_id: String,
        name: String,
        output: String,
        is_error: bool,
    },
}

/// A piece of the reply as it streams.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Delta {
    Text(String),
    Thought(String),
}

/// A provider-executed (server-side) web search observed in a streamed completion, recorded in
/// the audit trail so everything the assistant saw from the web is accounted for.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NativeWebSearch {
    pub provider: String,
    pub query: String,
    pub results: Vec<crate::search::SearchResult>,
}

/// The whole reply.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Reply {
    pub text: String,
    pub tool_calls: Vec<ToolCall>,
    pub opaque: Option<Value>,
    /// Server-side web searches executed by the model provider during this completion.
    pub native_searches: Vec<NativeWebSearch>,
    /// Why the model stopped, in the provider's words (`stop`, `end_turn`, `tool_use`, …).
    pub stop: String,
    pub stats: Stats,
}

/// A model in a provider's list.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ListedModel {
    pub id: String,
    /// Its context window in tokens, when the list says.
    pub context: Option<u64>,
}

/// Largest context window believed from a list (larger numbers are not a window).
const MAX_CONTEXT: u64 = 100_000_000;

/// A model entry of a `/models` list; the context window under the names providers use for it
/// (OpenRouter `context_length`, Anthropic `max_input_tokens`, vLLM `max_model_len`, …).
fn listed_model(entry: &Value) -> Option<ListedModel> {
    let id = entry
        .get("id")
        .or_else(|| entry.get("name"))
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty() && id.len() <= 200)?
        .to_owned();
    let context = [
        "/context_length",
        "/context_window",
        "/max_context_length",
        "/max_model_len",
        "/max_input_tokens",
        "/input_token_limit",
        "/top_provider/context_length",
    ]
    .iter()
    .find_map(|pointer| entry.pointer(pointer).and_then(Value::as_u64))
    .filter(|tokens| (1..=MAX_CONTEXT).contains(tokens));
    Some(ListedModel { id, context })
}

/// Token counts and timing of one reply, as far as the provider reports them.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Stats {
    /// Tokens the request took in (cached ones included).
    pub input_tokens: Option<u64>,
    /// Of `input_tokens`, those read from the provider's prompt cache.
    pub cached_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    /// From sending the request to the first text or reasoning.
    pub first_token_ms: Option<u64>,
    /// From the first text or reasoning (else from sending) to the end of the reply.
    pub generation_ms: u64,
}

impl Stats {
    /// Output tokens per second of generation, when both are known.
    pub fn tokens_per_second(&self) -> Option<f64> {
        let output = self.output_tokens.filter(|count| *count > 0)?;
        (self.generation_ms >= 50).then(|| output as f64 * 1000.0 / self.generation_ms as f64)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error, Serialize)]
#[serde(tag = "kind", content = "detail", rename_all = "snake_case")]
pub enum LlmError {
    #[error("the provider address must be an http or https URL")]
    InvalidUrl,
    /// The provider refused the request.
    #[error("the provider answered {status}: {message}")]
    Http { status: u16, message: String },
    #[error("could not reach the provider: {0}")]
    Network(String),
    #[error("the provider stopped answering")]
    Timeout,
    #[error("the reply is too large")]
    TooLarge,
    #[error("the provider sent something unexpected: {0}")]
    Protocol(String),
}

/// A client for one endpoint.
#[derive(Clone)]
pub struct Client {
    http: reqwest::Client,
    endpoint: Endpoint,
    base: Url,
    key: Zeroizing<String>,
    /// How long to wait for the reply to start and between two pieces of it.
    idle: Duration,
    /// The model turned down the reasoning effort; later requests leave it out. Shared by the
    /// clones of one client, reset when the model or effort changes.
    effort_refused: std::sync::Arc<std::sync::atomic::AtomicBool>,
    /// Whether to advertise the provider's built-in server-side web search tool.
    native_web_search: bool,
    /// The provider/model rejected native web search; later requests leave it out.
    web_search_refused: std::sync::Arc<std::sync::atomic::AtomicBool>,
    /// Groups requests that share a prefix for the provider's prompt cache (Responses).
    cache_key: Option<String>,
}

/// Whether a 400 reply turns down the reasoning settings (the model has none).
fn refuses_effort(status: u16, message: &str) -> bool {
    let message = message.to_ascii_lowercase();
    status == 400
        && ["reasoning", "effort", "thinking"]
            .iter()
            .any(|word| message.contains(word))
}

/// Whether a 400 reply turns down provider-native web search settings/tools.
fn refuses_web_search(status: u16, message: &str) -> bool {
    let message = message.to_ascii_lowercase();
    status == 400
        && [
            "web_search",
            "web search",
            "search_options",
            "unsupported tool",
            "tool type",
            "tools[",
        ]
        .iter()
        .any(|word| message.contains(word))
}

fn same_origin(a: &Url, b: &Url) -> bool {
    a.scheme() == b.scheme()
        && a.host_str() == b.host_str()
        && a.port_or_known_default() == b.port_or_known_default()
}

impl Client {
    /// A client for `endpoint` with API key `key` (empty for providers that need none).
    pub fn new(endpoint: Endpoint, key: &str, idle: Duration) -> Result<Self, LlmError> {
        let trimmed = endpoint.base_url.trim().trim_end_matches('/');
        let base = Url::parse(trimmed).map_err(|_| LlmError::InvalidUrl)?;
        if !matches!(base.scheme(), "http" | "https")
            || base.host_str().is_none()
            || base.query().is_some()
            || !base.username().is_empty()
        {
            return Err(LlmError::InvalidUrl);
        }
        // Redirects only within the provider's origin, so the key never follows one elsewhere.
        let origin = base.clone();
        let policy = reqwest::redirect::Policy::custom(move |attempt| {
            if attempt.previous().len() < 5 && same_origin(attempt.url(), &origin) {
                attempt.follow()
            } else {
                attempt.stop()
            }
        });
        let http = rove_http::builder(None)
            .map_err(|error| LlmError::Network(error.to_string()))?
            .redirect(policy)
            .connect_timeout(Duration::from_secs(20))
            .build()
            .map_err(|error| LlmError::Network(error.to_string()))?;
        Ok(Self {
            http,
            endpoint,
            base,
            key: Zeroizing::new(key.to_owned()),
            idle,
            effort_refused: Default::default(),
            native_web_search: false,
            web_search_refused: Default::default(),
            cache_key: None,
        })
    }

    pub fn endpoint(&self) -> &Endpoint {
        &self.endpoint
    }

    /// The same client reasoning at `effort` (`None`: the model's default).
    pub fn with_effort(&self, effort: Option<Effort>) -> Self {
        let mut client = self.clone();
        client.endpoint.effort = effort;
        client.effort_refused = Default::default();
        client
    }

    /// The same client asking `model` instead.
    pub fn with_model(&self, model: &str) -> Self {
        let mut client = self.clone();
        model.clone_into(&mut client.endpoint.model);
        client.effort_refused = Default::default();
        client.web_search_refused = Default::default();
        client
    }

    /// Enables or disables the provider's server-side web search tool (OpenAI Responses
    /// `web_search`, Anthropic `web_search_20250305`, or OpenAI Chat `web_search_options`).
    pub fn with_native_web_search(&self, enabled: bool) -> Self {
        let mut client = self.clone();
        client.native_web_search = enabled;
        client.web_search_refused = Default::default();
        client
    }

    /// The provider turned down native web search, which is left out since.
    pub fn web_search_refused(&self) -> bool {
        self.web_search_refused
            .load(std::sync::atomic::Ordering::Relaxed)
    }

    /// The same client naming its requests' shared prefix `key` for the prompt cache (one
    /// conversation's requests share it).
    #[must_use]
    pub fn with_cache_key(mut self, key: &str) -> Self {
        self.cache_key = Some(key.chars().take(64).collect());
        self
    }

    /// The model turned down the reasoning effort, which is left out since.
    pub fn effort_refused(&self) -> bool {
        self.effort_refused
            .load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Removes the key from text that may quote the request.
    fn scrub(&self, text: &str) -> String {
        let mut text = text.to_owned();
        if self.key.len() >= 4 {
            text = text.replace(self.key.as_str(), "***");
        }
        if text.len() > 2000 {
            let mut end = 2000;
            while !text.is_char_boundary(end) {
                end -= 1;
            }
            text.truncate(end);
        }
        text
    }

    fn url(&self, path: &str) -> String {
        format!("{}{path}", self.base.as_str().trim_end_matches('/'))
    }

    /// `request` with the key and the format's headers.
    fn authed(&self, mut request: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        if !self.key.is_empty() {
            request = match self.endpoint.format {
                Format::Anthropic => request.header("x-api-key", self.key.as_str()),
                _ => request.bearer_auth(self.key.as_str()),
            };
        }
        if self.endpoint.format == Format::Anthropic {
            request = request.header("anthropic-version", "2023-06-01");
        }
        request
    }

    /// The models the provider offers (`GET /models`: `data[].id`, paged on Anthropic), sorted
    /// and without repeats, with their context window where the provider tells it.
    pub async fn list_models(&self) -> Result<Vec<ListedModel>, LlmError> {
        let mut models: Vec<ListedModel> = Vec::new();
        let mut after: Option<String> = None;
        for _ in 0..20 {
            let mut url = Url::parse(&self.url("/models")).map_err(|_| LlmError::InvalidUrl)?;
            if self.endpoint.format == Format::Anthropic {
                let mut query = url.query_pairs_mut();
                query.append_pair("limit", "1000");
                if let Some(after) = &after {
                    query.append_pair("after_id", after);
                }
            }
            let response = tokio::time::timeout(self.idle, self.authed(self.http.get(url)).send())
                .await
                .map_err(|_| LlmError::Timeout)?
                .map_err(|error| LlmError::Network(self.scrub(&error.without_url().to_string())))?;
            let status = response.status();
            let bytes = tokio::time::timeout(self.idle, response.bytes())
                .await
                .map_err(|_| LlmError::Timeout)?
                .map_err(|error| LlmError::Network(self.scrub(&error.without_url().to_string())))?;
            if bytes.len() > MAX_BODY {
                return Err(LlmError::TooLarge);
            }
            let text = String::from_utf8_lossy(&bytes);
            if !status.is_success() {
                return Err(LlmError::Http {
                    status: status.as_u16(),
                    message: self.scrub(&error_message(&text)),
                });
            }
            let page: Value = serde_json::from_str(&text)
                .map_err(|_| LlmError::Protocol("the model list is not JSON".into()))?;
            let ids = page
                .get("data")
                .or_else(|| page.get("models"))
                .and_then(Value::as_array)
                .ok_or_else(|| LlmError::Protocol("the model list has no data".into()))?;
            models.extend(ids.iter().filter_map(listed_model));
            let more = page.get("has_more").and_then(Value::as_bool) == Some(true);
            after = page
                .get("last_id")
                .and_then(Value::as_str)
                .map(str::to_owned);
            if !more || after.is_none() {
                break;
            }
        }
        models.sort_by(|a, b| a.id.cmp(&b.id));
        models.dedup_by(|a, b| a.id == b.id);
        Ok(models)
    }

    /// Streams one completion of `messages` after `system`, offering `tools`; `on_delta` sees the
    /// text and reasoning as they arrive. Dropping the future cancels the request. A model that
    /// turns down the reasoning effort is asked again without it, and not given it again.
    pub async fn complete(
        &self,
        system: &str,
        messages: &[Message],
        tools: &[ToolSpec],
        on_delta: &mut (dyn FnMut(Delta) + Send),
    ) -> Result<Reply, LlmError> {
        let mut endpoint = self.endpoint.clone();
        if self.effort_refused() {
            endpoint.effort = None;
        }
        let mut native_search = self.native_web_search && !self.web_search_refused();
        loop {
            match self
                .complete_at(&endpoint, native_search, system, messages, tools, on_delta)
                .await
            {
                Err(LlmError::Http { status, message })
                    if native_search && refuses_web_search(status, &message) =>
                {
                    self.web_search_refused
                        .store(true, std::sync::atomic::Ordering::Relaxed);
                    native_search = false;
                }
                Err(LlmError::Http { status, message })
                    if endpoint.effort.is_some() && refuses_effort(status, &message) =>
                {
                    self.effort_refused
                        .store(true, std::sync::atomic::Ordering::Relaxed);
                    endpoint.effort = None;
                }
                other => return other,
            }
        }
    }

    async fn complete_at(
        &self,
        endpoint: &Endpoint,
        native_web_search: bool,
        system: &str,
        messages: &[Message],
        tools: &[ToolSpec],
        on_delta: &mut (dyn FnMut(Delta) + Send),
    ) -> Result<Reply, LlmError> {
        let (path, mut body) = match endpoint.format {
            Format::Chat => (
                "/chat/completions",
                chat_body(endpoint, system, messages, tools, native_web_search),
            ),
            Format::Responses => (
                "/responses",
                responses_body(endpoint, system, messages, tools, native_web_search),
            ),
            Format::Anthropic => (
                "/messages",
                anthropic_body(endpoint, system, messages, tools, native_web_search),
            ),
        };
        if endpoint.format == Format::Responses
            && let Some(key) = &self.cache_key
        {
            body["prompt_cache_key"] = json!(key);
        }
        let request = self.authed(
            self.http
                .post(self.url(path))
                .header("content-type", "application/json")
                .body(body.to_string())
                .header("accept", "text/event-stream"),
        );
        let sent = Instant::now();
        let response = tokio::time::timeout(self.idle, request.send())
            .await
            .map_err(|_| LlmError::Timeout)?
            .map_err(|error| LlmError::Network(self.scrub(&error.without_url().to_string())))?;
        let status = response.status();
        if !status.is_success() {
            let text = tokio::time::timeout(self.idle, response.text())
                .await
                .ok()
                .and_then(Result::ok)
                .unwrap_or_default();
            return Err(LlmError::Http {
                status: status.as_u16(),
                message: self.scrub(&error_message(&text)),
            });
        }
        let mut stream = response.bytes_stream();
        let mut parser = SseParser::default();
        let mut state = StreamState::new(self.endpoint.format);
        let mut total = 0usize;
        // When the first text or reasoning arrived.
        let first = std::sync::OnceLock::<Instant>::new();
        loop {
            let chunk = match tokio::time::timeout(self.idle, stream.next()).await {
                Err(_) => return Err(LlmError::Timeout),
                Ok(None) => break,
                Ok(Some(Err(error))) => {
                    return Err(LlmError::Network(
                        self.scrub(&error.without_url().to_string()),
                    ));
                }
                Ok(Some(Ok(chunk))) => chunk,
            };
            total += chunk.len();
            if total > MAX_BODY {
                return Err(LlmError::TooLarge);
            }
            let mut timed = |delta: Delta| {
                let _ = first.set(Instant::now());
                on_delta(delta);
            };
            for event in parser.push(&chunk) {
                if state
                    .event(&event, &mut timed)
                    .map_err(|error| match error {
                        LlmError::Protocol(text) => LlmError::Protocol(self.scrub(&text)),
                        other => other,
                    })?
                {
                    return Ok(timed_reply(state.finish(), sent, first.get().copied()));
                }
            }
        }
        if !state.finished {
            return Err(LlmError::Protocol("the reply ended early".into()));
        }
        Ok(timed_reply(state.finish(), sent, first.get().copied()))
    }
}

/// `reply` with the time to its first token and of its generation, ending now.
fn timed_reply(mut reply: Reply, sent: Instant, first: Option<Instant>) -> Reply {
    let millis = |duration: Duration| u64::try_from(duration.as_millis()).unwrap_or(u64::MAX);
    reply.stats.first_token_ms = first.map(|first| millis(first - sent));
    reply.stats.generation_ms = millis(first.unwrap_or(sent).elapsed());
    reply
}

/// The `message` of a provider's JSON error body, or the body itself.
fn error_message(body: &str) -> String {
    serde_json::from_str::<Value>(body)
        .ok()
        .and_then(|value| {
            value
                .pointer("/error/message")
                .or_else(|| value.get("message"))
                .or_else(|| value.get("error"))
                .and_then(Value::as_str)
                .map(str::to_owned)
        })
        .unwrap_or_else(|| body.trim().to_owned())
}

// ---- request bodies ------------------------------------------------------------------------

fn chat_body(
    endpoint: &Endpoint,
    system: &str,
    messages: &[Message],
    tools: &[ToolSpec],
    native_web_search: bool,
) -> Value {
    let mut list = vec![json!({ "role": "system", "content": system })];
    for message in messages {
        list.push(match message {
            Message::User { text } => json!({ "role": "user", "content": text }),
            Message::Assistant { text, tool_calls, .. } => {
                let mut value = json!({ "role": "assistant", "content": if text.is_empty() { Value::Null } else { Value::String(text.clone()) } });
                if !tool_calls.is_empty() {
                    value["tool_calls"] = tool_calls
                        .iter()
                        .map(|call| json!({ "id": call.id, "type": "function", "function": { "name": call.name, "arguments": call.arguments } }))
                        .collect();
                }
                value
            }
            Message::Tool { call_id, output, .. } => json!({ "role": "tool", "tool_call_id": call_id, "content": output }),
        });
    }
    // The token counts come in a last chunk.
    let mut body = json!({
        "model": endpoint.model,
        "messages": list,
        "stream": true,
        "stream_options": { "include_usage": true },
    });
    if !tools.is_empty() {
        body["tools"] = tools
            .iter()
            .map(|tool| json!({ "type": "function", "function": { "name": tool.name, "description": tool.description, "parameters": tool.parameters } }))
            .collect();
    }
    if native_web_search {
        body["web_search_options"] = json!({});
    }
    if let Some(max) = endpoint.max_tokens {
        body["max_completion_tokens"] = json!(max);
    }
    if let Some(effort) = endpoint.effort {
        body["reasoning_effort"] = json!(effort.openai());
    }
    body
}

fn responses_body(
    endpoint: &Endpoint,
    system: &str,
    messages: &[Message],
    tools: &[ToolSpec],
    native_web_search: bool,
) -> Value {
    let mut input = Vec::new();
    for message in messages {
        match message {
            Message::User { text } => input.push(json!({ "role": "user", "content": text })),
            Message::Assistant {
                text, tool_calls, ..
            } => {
                if !text.is_empty() {
                    input.push(json!({ "role": "assistant", "content": text }));
                }
                for call in tool_calls {
                    input.push(json!({ "type": "function_call", "call_id": call.id, "name": call.name, "arguments": call.arguments }));
                }
            }
            Message::Tool {
                call_id, output, ..
            } => input.push(
                json!({ "type": "function_call_output", "call_id": call_id, "output": output }),
            ),
        }
    }
    let mut body = json!({ "model": endpoint.model, "instructions": system, "input": input, "stream": true, "store": false });
    let mut encoded_tools: Vec<Value> = tools
        .iter()
        .map(|tool| json!({ "type": "function", "name": tool.name, "description": tool.description, "parameters": tool.parameters }))
        .collect();
    if native_web_search {
        encoded_tools.push(json!({ "type": "web_search" }));
    }
    if !encoded_tools.is_empty() {
        body["tools"] = Value::Array(encoded_tools);
    }
    if let Some(max) = endpoint.max_tokens {
        body["max_output_tokens"] = json!(max);
    }
    if let Some(effort) = endpoint.effort {
        body["reasoning"] = json!({ "effort": effort.openai(), "summary": "auto" });
    }
    body
}

fn anthropic_body(
    endpoint: &Endpoint,
    system: &str,
    messages: &[Message],
    tools: &[ToolSpec],
    native_web_search: bool,
) -> Value {
    let mut list: Vec<Value> = Vec::new();
    for message in messages {
        match message {
            Message::User { text } => {
                list.push(json!({ "role": "user", "content": [{ "type": "text", "text": text }] }))
            }
            Message::Assistant {
                text,
                tool_calls,
                opaque,
            } => {
                let mut content: Vec<Value> = opaque
                    .as_ref()
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                if !text.is_empty() {
                    content.push(json!({ "type": "text", "text": text }));
                }
                for call in tool_calls {
                    let input: Value =
                        serde_json::from_str(&call.arguments).unwrap_or_else(|_| json!({}));
                    content.push(json!({ "type": "tool_use", "id": call.id, "name": call.name, "input": input }));
                }
                if content.is_empty() {
                    content.push(json!({ "type": "text", "text": "…" }));
                }
                list.push(json!({ "role": "assistant", "content": content }));
            }
            Message::Tool {
                call_id,
                output,
                is_error,
                ..
            } => {
                let block = json!({ "type": "tool_result", "tool_use_id": call_id, "content": output, "is_error": is_error });
                // Results of one turn go back together in one user message.
                match list.last_mut() {
                    Some(last)
                        if last["role"] == "user"
                            && last["content"].as_array().is_some_and(|blocks| {
                                blocks.iter().all(|block| block["type"] == "tool_result")
                            }) =>
                    {
                        if let Some(blocks) = last["content"].as_array_mut() {
                            blocks.push(block);
                        }
                    }
                    _ => list.push(json!({ "role": "user", "content": [block] })),
                }
            }
        }
    }
    // Cache breakpoints: the system prompt (with the tools before it) and the end of the
    // conversation, so each request reads what the previous one wrote.
    if let Some(block) = list
        .last_mut()
        .and_then(|message| message["content"].as_array_mut())
        .and_then(|blocks| {
            blocks.iter_mut().rev().find(|block| {
                !matches!(
                    block["type"].as_str(),
                    Some("thinking" | "redacted_thinking")
                )
            })
        })
    {
        block["cache_control"] = json!({ "type": "ephemeral" });
    }
    let max_tokens = endpoint.max_tokens.unwrap_or(ANTHROPIC_MAX_TOKENS);
    let system =
        json!([{ "type": "text", "text": system, "cache_control": { "type": "ephemeral" } }]);
    let mut body = json!({ "model": endpoint.model, "system": system, "messages": list, "max_tokens": max_tokens, "stream": true });
    let mut encoded_tools: Vec<Value> = tools
        .iter()
        .map(|tool| json!({ "name": tool.name, "description": tool.description, "input_schema": tool.parameters }))
        .collect();
    if native_web_search {
        encoded_tools.push(json!({ "type": "web_search_20250305", "name": "web_search", "max_uses": 5 }));
    }
    if !encoded_tools.is_empty() {
        body["tools"] = Value::Array(encoded_tools);
    }
    // Current models take adaptive thinking with an effort level; fixed thinking budgets are
    // refused by them. A summary of the reasoning is asked for, to show it while it streams.
    if let Some(effort) = endpoint.effort {
        body["thinking"] = json!({ "type": "adaptive", "display": "summarized" });
        body["output_config"] = json!({ "effort": effort.anthropic() });
    }
    body
}

// ---- streaming -----------------------------------------------------------------------------

/// One server-sent event.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SseEvent {
    pub event: String,
    pub data: String,
}

/// Splits a byte stream into server-sent events.
#[derive(Default)]
pub struct SseParser {
    buffer: Vec<u8>,
}

impl SseParser {
    pub fn push(&mut self, bytes: &[u8]) -> Vec<SseEvent> {
        self.buffer.extend_from_slice(bytes);
        let mut events = Vec::new();
        // An event ends at a blank line. Searching the bytes keeps a character split across
        // chunks intact until its event is complete.
        while let Some((end, skip)) = blank_line(&self.buffer) {
            let block = String::from_utf8_lossy(&self.buffer[..end]).into_owned();
            self.buffer.drain(..end + skip);
            let mut event = SseEvent::default();
            let mut data: Vec<&str> = Vec::new();
            for line in block.lines() {
                let line = line.strip_suffix('\r').unwrap_or(line);
                if let Some(value) = line.strip_prefix("data:") {
                    data.push(value.strip_prefix(' ').unwrap_or(value));
                } else if let Some(value) = line.strip_prefix("event:") {
                    event.event = value.trim().to_owned();
                }
            }
            event.data = data.join("\n");
            if !event.data.is_empty() || !event.event.is_empty() {
                events.push(event);
            }
        }
        events
    }
}

/// Where the first blank line starts in `bytes`, and its length.
fn blank_line(bytes: &[u8]) -> Option<(usize, usize)> {
    let mut at = 0;
    while at + 1 < bytes.len() {
        if bytes[at] == b'\n' {
            if bytes[at + 1] == b'\n' {
                return Some((at, 2));
            }
            if bytes[at + 1] == b'\r' && bytes.get(at + 2) == Some(&b'\n') {
                return Some((at, 3));
            }
        }
        at += 1;
    }
    None
}

/// A tool call being assembled from pieces.
#[derive(Default, Clone)]
struct Partial {
    id: String,
    name: String,
    arguments: String,
}

struct AnthropicServerSearch {
    id: String,
    input_json: String,
    results: Vec<crate::search::SearchResult>,
}

struct StreamState {
    format: Format,
    text: String,
    calls: Vec<Partial>,
    /// Anthropic content blocks by index: thinking text and signature.
    thinking: Vec<(usize, String, String)>,
    /// Anthropic block kinds by index.
    blocks: Vec<(usize, String)>,
    /// Provider-executed web searches observed during streaming.
    native_searches: Vec<NativeWebSearch>,
    /// Anthropic `server_tool_use` web searches being assembled until completion.
    anthropic_searches: Vec<AnthropicServerSearch>,
    stop: String,
    finished: bool,
    input_tokens: Option<u64>,
    cached_tokens: Option<u64>,
    output_tokens: Option<u64>,
}

fn parse(data: &str) -> Result<Value, LlmError> {
    serde_json::from_str(data).map_err(|_| LlmError::Protocol("a stream event is not JSON".into()))
}

fn text_at<'a>(value: &'a Value, pointer: &str) -> &'a str {
    value
        .pointer(pointer)
        .and_then(Value::as_str)
        .unwrap_or_default()
}

impl StreamState {
    fn new(format: Format) -> Self {
        Self {
            format,
            text: String::new(),
            calls: Vec::new(),
            thinking: Vec::new(),
            blocks: Vec::new(),
            native_searches: Vec::new(),
            anthropic_searches: Vec::new(),
            stop: String::new(),
            finished: false,
            input_tokens: None,
            cached_tokens: None,
            output_tokens: None,
        }
    }

    /// Takes the token counts of a usage object, under the format's names.
    /// Takes the token counts of `usage`: the sum of the `input` fields, the first of the
    /// `cached` pointers present, and the `output` field.
    fn usage(&mut self, usage: Option<&Value>, input: &[&str], cached: &[&str], output: &str) {
        let Some(usage) = usage.filter(|usage| usage.is_object()) else {
            return;
        };
        if let Some(count) = cached
            .iter()
            .find_map(|pointer| usage.pointer(pointer).and_then(Value::as_u64))
        {
            self.cached_tokens = Some(count);
        }
        let counts: Vec<u64> = input
            .iter()
            .filter_map(|name| usage.get(*name).and_then(Value::as_u64))
            .collect();
        if !counts.is_empty() {
            self.input_tokens = Some(counts.iter().sum());
        }
        if let Some(count) = usage.get(output).and_then(Value::as_u64) {
            self.output_tokens = Some(count);
        }
    }

    fn call_at(&mut self, index: usize) -> &mut Partial {
        if self.calls.len() <= index {
            self.calls.resize(index + 1, Partial::default());
        }
        &mut self.calls[index]
    }

    /// Takes one event; returns `true` when the reply is complete.
    fn event(
        &mut self,
        event: &SseEvent,
        on_delta: &mut (dyn FnMut(Delta) + Send),
    ) -> Result<bool, LlmError> {
        match self.format {
            Format::Chat => self.chat(event, on_delta),
            Format::Responses => self.responses(event, on_delta),
            Format::Anthropic => self.anthropic(event, on_delta),
        }
    }

    fn chat(
        &mut self,
        event: &SseEvent,
        on_delta: &mut (dyn FnMut(Delta) + Send),
    ) -> Result<bool, LlmError> {
        if event.data.trim() == "[DONE]" {
            self.finished = true;
            return Ok(true);
        }
        let value = parse(&event.data)?;
        if let Some(error) = value.get("error") {
            return Err(LlmError::Protocol(error_message(&error.to_string())));
        }
        // OpenAI reports cached tokens in the details, DeepSeek as cache hits.
        self.usage(
            value.get("usage"),
            &["prompt_tokens"],
            &[
                "/prompt_tokens_details/cached_tokens",
                "/prompt_cache_hit_tokens",
            ],
            "completion_tokens",
        );
        let Some(choice) = value.pointer("/choices/0") else {
            return Ok(false);
        };
        let delta = &choice["delta"];
        // DeepSeek and others stream reasoning beside the content.
        for key in ["reasoning_content", "reasoning"] {
            if let Some(thought) = delta
                .get(key)
                .and_then(Value::as_str)
                .filter(|text| !text.is_empty())
            {
                on_delta(Delta::Thought(thought.to_owned()));
            }
        }
        if let Some(text) = delta
            .get("content")
            .and_then(Value::as_str)
            .filter(|text| !text.is_empty())
        {
            self.text.push_str(text);
            on_delta(Delta::Text(text.to_owned()));
        }
        if let Some(calls) = delta.get("tool_calls").and_then(Value::as_array) {
            for (position, call) in calls.iter().enumerate() {
                let index = call
                    .get("index")
                    .and_then(Value::as_u64)
                    .map_or(position, |index| index as usize);
                if index > 64 {
                    return Err(LlmError::Protocol("too many tool calls".into()));
                }
                let partial = self.call_at(index);
                if let Some(id) = call.get("id").and_then(Value::as_str) {
                    partial.id = id.to_owned();
                }
                partial.name.push_str(text_at(call, "/function/name"));
                partial
                    .arguments
                    .push_str(text_at(call, "/function/arguments"));
            }
        }
        if let Some(reason) = choice.get("finish_reason").and_then(Value::as_str) {
            self.stop = reason.to_owned();
            // Some servers end without `[DONE]`; the finish reason is final either way.
            self.finished = true;
        }
        Ok(false)
    }

    fn responses(
        &mut self,
        event: &SseEvent,
        on_delta: &mut (dyn FnMut(Delta) + Send),
    ) -> Result<bool, LlmError> {
        let value = parse(&event.data)?;
        let kind = if event.event.is_empty() {
            text_at(&value, "/type").to_owned()
        } else {
            event.event.clone()
        };
        match kind.as_str() {
            "response.output_text.delta" => {
                let text = text_at(&value, "/delta");
                self.text.push_str(text);
                on_delta(Delta::Text(text.to_owned()));
            }
            "response.reasoning_summary_text.delta" | "response.reasoning_text.delta" => {
                on_delta(Delta::Thought(text_at(&value, "/delta").to_owned()))
            }
            "response.output_item.done" if text_at(&value, "/item/type") == "function_call" => {
                if self.calls.len() > 64 {
                    return Err(LlmError::Protocol("too many tool calls".into()));
                }
                self.calls.push(Partial {
                    id: text_at(&value, "/item/call_id").to_owned(),
                    name: text_at(&value, "/item/name").to_owned(),
                    arguments: text_at(&value, "/item/arguments").to_owned(),
                });
            }
            "response.output_item.done" if text_at(&value, "/item/type") == "web_search_call" => {
                let query = value
                    .pointer("/item/action/query")
                    .or_else(|| value.pointer("/item/action/queries/0"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .unwrap_or_default()
                    .to_owned();
                let results = value
                    .pointer("/item/action/sources")
                    .and_then(Value::as_array)
                    .map(|sources| {
                        sources
                            .iter()
                            .filter_map(|source| {
                                let url = source.get("url").and_then(Value::as_str)?.trim();
                                if url.is_empty() {
                                    return None;
                                }
                                let title = source
                                    .get("title")
                                    .and_then(Value::as_str)
                                    .map(str::trim)
                                    .filter(|t| !t.is_empty())
                                    .unwrap_or(url);
                                Some(crate::search::SearchResult {
                                    title: title.to_owned(),
                                    url: url.to_owned(),
                                    snippet: String::new(),
                                    published: None,
                                })
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                self.native_searches.push(NativeWebSearch {
                    provider: "openai".into(),
                    query,
                    results,
                });
            }
            "response.completed" | "response.incomplete" => {
                self.usage(
                    value.pointer("/response/usage"),
                    &["input_tokens"],
                    &["/input_tokens_details/cached_tokens"],
                    "output_tokens",
                );
                self.stop = value
                    .pointer("/response/incomplete_details/reason")
                    .and_then(Value::as_str)
                    .unwrap_or(if kind == "response.completed" {
                        "stop"
                    } else {
                        "incomplete"
                    })
                    .to_owned();
                self.finished = true;
                return Ok(true);
            }
            "response.failed" => {
                return Err(LlmError::Protocol(
                    text_at(&value, "/response/error/message").to_owned(),
                ));
            }
            "error" => return Err(LlmError::Protocol(text_at(&value, "/message").to_owned())),
            _ => {}
        }
        Ok(false)
    }

    fn anthropic(
        &mut self,
        event: &SseEvent,
        on_delta: &mut (dyn FnMut(Delta) + Send),
    ) -> Result<bool, LlmError> {
        let value = parse(&event.data)?;
        let kind = if event.event.is_empty() {
            text_at(&value, "/type").to_owned()
        } else {
            event.event.clone()
        };
        let index = value.get("index").and_then(Value::as_u64).unwrap_or(0) as usize;
        if index > 256 {
            return Err(LlmError::Protocol("too many content blocks".into()));
        }
        match kind.as_str() {
            "content_block_start" => {
                let block = &value["content_block"];
                let block_type = text_at(block, "/type").to_owned();
                match block_type.as_str() {
                    "tool_use" => {
                        let at = self.calls.len();
                        self.call_at(at).id = text_at(block, "/id").to_owned();
                        self.calls[at].name = text_at(block, "/name").to_owned();
                        self.blocks.push((index, format!("tool_use:{at}")));
                    }
                    "thinking" => {
                        self.thinking.push((index, String::new(), String::new()));
                        self.blocks.push((index, block_type));
                    }
                    "server_tool_use" if text_at(block, "/name") == "web_search" => {
                        let at = self.anthropic_searches.len();
                        let initial = block
                            .get("input")
                            .filter(|v| v.is_object() && !v.as_object().is_some_and(|m| m.is_empty()))
                            .map(|v| v.to_string())
                            .unwrap_or_default();
                        self.anthropic_searches.push(AnthropicServerSearch {
                            id: text_at(block, "/id").to_owned(),
                            input_json: initial,
                            results: Vec::new(),
                        });
                        self.blocks.push((index, format!("server_web_search:{at}")));
                    }
                    "web_search_tool_result" => {
                        let tool_use_id = text_at(block, "/tool_use_id");
                        let results: Vec<crate::search::SearchResult> = block
                            .get("content")
                            .and_then(Value::as_array)
                            .map(|items| {
                                items
                                    .iter()
                                    .filter_map(|item| {
                                        let url = item.get("url").and_then(Value::as_str)?.trim();
                                        if url.is_empty() {
                                            return None;
                                        }
                                        let title = item
                                            .get("title")
                                            .and_then(Value::as_str)
                                            .map(str::trim)
                                            .filter(|t| !t.is_empty())
                                            .unwrap_or(url);
                                        let published = item
                                            .get("page_age")
                                            .and_then(Value::as_str)
                                            .map(str::trim)
                                            .filter(|s| !s.is_empty())
                                            .map(str::to_owned);
                                        Some(crate::search::SearchResult {
                                            title: title.to_owned(),
                                            url: url.to_owned(),
                                            snippet: String::new(),
                                            published,
                                        })
                                    })
                                    .collect()
                            })
                            .unwrap_or_default();
                        if let Some(existing) = self
                            .anthropic_searches
                            .iter_mut()
                            .rev()
                            .find(|entry| !tool_use_id.is_empty() && entry.id == tool_use_id)
                        {
                            existing.results = results;
                        } else if !results.is_empty() {
                            self.anthropic_searches.push(AnthropicServerSearch {
                                id: tool_use_id.to_owned(),
                                input_json: String::new(),
                                results,
                            });
                        }
                        self.blocks.push((index, block_type));
                    }
                    _ => self.blocks.push((index, block_type)),
                }
            }
            "content_block_delta" => {
                let delta = &value["delta"];
                let kind_of = self
                    .blocks
                    .iter()
                    .rev()
                    .find(|(at, _)| *at == index)
                    .map(|(_, kind)| kind.clone())
                    .unwrap_or_default();
                match text_at(delta, "/type") {
                    "text_delta" => {
                        let text = text_at(delta, "/text");
                        self.text.push_str(text);
                        on_delta(Delta::Text(text.to_owned()));
                    }
                    "thinking_delta" => {
                        let text = text_at(delta, "/thinking");
                        if let Some(entry) = self
                            .thinking
                            .iter_mut()
                            .rev()
                            .find(|(at, _, _)| *at == index)
                        {
                            entry.1.push_str(text);
                        }
                        on_delta(Delta::Thought(text.to_owned()));
                    }
                    "signature_delta" => {
                        if let Some(entry) = self
                            .thinking
                            .iter_mut()
                            .rev()
                            .find(|(at, _, _)| *at == index)
                        {
                            entry.2.push_str(text_at(delta, "/signature"));
                        }
                    }
                    "input_json_delta" => {
                        if let Some(at) = kind_of
                            .strip_prefix("tool_use:")
                            .and_then(|at| at.parse::<usize>().ok())
                        {
                            self.call_at(at)
                                .arguments
                                .push_str(text_at(delta, "/partial_json"));
                        } else if let Some(at) = kind_of
                            .strip_prefix("server_web_search:")
                            .and_then(|at| at.parse::<usize>().ok())
                            && let Some(entry) = self.anthropic_searches.get_mut(at)
                        {
                            entry.input_json.push_str(text_at(delta, "/partial_json"));
                        }
                    }
                    _ => {}
                }
            }
            "message_start" => self.usage(
                value.pointer("/message/usage"),
                &[
                    "input_tokens",
                    "cache_read_input_tokens",
                    "cache_creation_input_tokens",
                ],
                &["/cache_read_input_tokens"],
                "output_tokens",
            ),
            "message_delta" => {
                self.usage(
                    value.get("usage"),
                    &[
                        "input_tokens",
                        "cache_read_input_tokens",
                        "cache_creation_input_tokens",
                    ],
                    &["/cache_read_input_tokens"],
                    "output_tokens",
                );
                if let Some(reason) = value.pointer("/delta/stop_reason").and_then(Value::as_str) {
                    self.stop = reason.to_owned();
                }
            }
            "message_stop" => {
                self.finished = true;
                return Ok(true);
            }
            "error" => {
                return Err(LlmError::Protocol(
                    text_at(&value, "/error/message").to_owned(),
                ));
            }
            _ => {}
        }
        Ok(false)
    }

    fn finish(self) -> Reply {
        let tool_calls = self
            .calls
            .into_iter()
            .filter(|call| !call.name.is_empty())
            .enumerate()
            .map(|(index, call)| ToolCall {
                // A call without an id still needs one to pair with its result.
                id: if call.id.is_empty() {
                    format!("call_{index}")
                } else {
                    call.id
                },
                name: call.name,
                arguments: if call.arguments.trim().is_empty() {
                    "{}".into()
                } else {
                    call.arguments
                },
            })
            .collect();
        let opaque = (!self.thinking.is_empty()).then(|| {
            Value::Array(self.thinking.into_iter().map(|(_, thinking, signature)| json!({ "type": "thinking", "thinking": thinking, "signature": signature })).collect())
        });
        let mut native_searches = self.native_searches;
        for search in self.anthropic_searches {
            let query = serde_json::from_str::<Value>(&search.input_json)
                .ok()
                .and_then(|v| v.get("query").and_then(Value::as_str).map(str::to_owned))
                .unwrap_or_default();
            native_searches.push(NativeWebSearch {
                provider: "anthropic".into(),
                query,
                results: search.results,
            });
        }
        Reply {
            text: self.text,
            tool_calls,
            opaque,
            native_searches,
            stop: self.stop,
            stats: Stats {
                input_tokens: self.input_tokens,
                cached_tokens: self.cached_tokens,
                output_tokens: self.output_tokens,
                ..Stats::default()
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_server_sent_events() {
        let mut parser = SseParser::default();
        assert!(parser.push(b"event: a\ndata: {\"x\"").is_empty());
        let events = parser.push(b":1}\n\ndata: one\r\ndata: two\r\n\r\n");
        // A character split between chunks survives.
        assert!(parser.push(&"data: 你".as_bytes()[..7]).is_empty());
        assert_eq!(parser.push(&"data: 你\n\n".as_bytes()[7..])[0].data, "你");
        assert_eq!(
            events,
            [
                SseEvent {
                    event: "a".into(),
                    data: "{\"x\":1}".into()
                },
                SseEvent {
                    event: String::new(),
                    data: "one\ntwo".into()
                }
            ]
        );
    }

    #[test]
    fn rejects_unsafe_base_urls() {
        let endpoint = |url: &str| Endpoint {
            format: Format::Chat,
            base_url: url.into(),
            model: "m".into(),
            max_tokens: None,
            effort: None,
        };
        let idle = Duration::from_secs(5);
        assert!(Client::new(endpoint("https://api.example.com/v1/"), "k", idle).is_ok());
        assert!(Client::new(endpoint("http://localhost:11434/v1"), "", idle).is_ok());
        for bad in [
            "ftp://example.com",
            "api.example.com",
            "https://user:pw@example.com",
            "https://example.com/v1?x=1",
        ] {
            assert!(
                matches!(
                    Client::new(endpoint(bad), "k", idle),
                    Err(LlmError::InvalidUrl)
                ),
                "{bad}"
            );
        }
    }

    #[test]
    fn anthropic_groups_tool_results_and_replays_thinking() {
        let endpoint = Endpoint {
            format: Format::Anthropic,
            base_url: String::new(),
            model: "m".into(),
            max_tokens: Some(4096),
            effort: Some(Effort::High),
        };
        let messages = vec![
            Message::User { text: "hi".into() },
            Message::Assistant {
                text: String::new(),
                tool_calls: vec![
                    ToolCall {
                        id: "a".into(),
                        name: "run_command".into(),
                        arguments: "{\"command\":\"ls\"}".into(),
                    },
                    ToolCall {
                        id: "b".into(),
                        name: "read_file".into(),
                        arguments: "{}".into(),
                    },
                ],
                opaque: Some(
                    json!([{ "type": "thinking", "thinking": "hmm", "signature": "sig" }]),
                ),
            },
            Message::Tool {
                call_id: "a".into(),
                name: "run_command".into(),
                output: "x".into(),
                is_error: false,
            },
            Message::Tool {
                call_id: "b".into(),
                name: "read_file".into(),
                output: "denied".into(),
                is_error: true,
            },
        ];
        let body = anthropic_body(&endpoint, "sys", &messages, &[], false);
        assert_eq!(body["messages"].as_array().unwrap().len(), 3);
        assert_eq!(body["messages"][1]["content"][0]["type"], "thinking");
        assert_eq!(body["messages"][1]["content"][1]["input"]["command"], "ls");
        assert_eq!(body["messages"][2]["content"].as_array().unwrap().len(), 2);
        // Cache breakpoints at the system prompt and the end of the conversation only.
        assert_eq!(body["system"][0]["text"], "sys");
        assert_eq!(body["system"][0]["cache_control"]["type"], "ephemeral");
        assert_eq!(
            body["messages"][2]["content"][1]["cache_control"]["type"],
            "ephemeral"
        );
        assert!(
            body["messages"][2]["content"][0]
                .get("cache_control")
                .is_none()
        );
        assert!(
            body["messages"][1]["content"][1]
                .get("cache_control")
                .is_none()
        );
        assert_eq!(
            body["thinking"],
            json!({ "type": "adaptive", "display": "summarized" })
        );
        assert_eq!(body["output_config"]["effort"], "high");
        let max = Endpoint {
            effort: Some(Effort::Max),
            ..endpoint.clone()
        };
        assert_eq!(
            anthropic_body(&max, "s", &messages, &[], false)["output_config"]["effort"],
            "max"
        );
        assert_eq!(
            chat_body(&max, "s", &messages, &[], false)["reasoning_effort"],
            "xhigh"
        );
        let minimal = Endpoint {
            effort: Some(Effort::Minimal),
            ..endpoint
        };
        assert_eq!(
            anthropic_body(&minimal, "s", &messages, &[], false)["output_config"]["effort"],
            "low"
        );
        assert_eq!(
            responses_body(&minimal, "s", &messages, &[], false)["reasoning"]["effort"],
            "minimal"
        );
    }

    #[test]
    fn native_web_search_bodies_and_stream_events() {
        let ep = |format: Format| Endpoint {
            format,
            base_url: String::new(),
            model: "m".into(),
            max_tokens: None,
            effort: None,
        };
        let msgs = [Message::User { text: "hi".into() }];
        assert_eq!(
            chat_body(&ep(Format::Chat), "s", &msgs, &[], true)["web_search_options"],
            json!({})
        );
        assert_eq!(
            responses_body(&ep(Format::Responses), "s", &msgs, &[], true)["tools"],
            json!([{ "type": "web_search" }])
        );
        assert_eq!(
            anthropic_body(&ep(Format::Anthropic), "s", &msgs, &[], true)["tools"],
            json!([{ "type": "web_search_20250305", "name": "web_search", "max_uses": 5 }])
        );

        let mut resp_state = StreamState::new(Format::Responses);
        let done = resp_state
            .event(
                &SseEvent {
                    event: "response.output_item.done".into(),
                    data: json!({
                        "type": "response.output_item.done",
                        "item": {
                            "type": "web_search_call",
                            "action": {
                                "query": "rustls 0.23",
                                "sources": [{ "title": "rustls", "url": "https://docs.rs/rustls" }]
                            }
                        }
                    })
                    .to_string(),
                },
                &mut |_| {},
            )
            .unwrap();
        assert!(!done);
        let reply = resp_state.finish();
        assert_eq!(reply.native_searches.len(), 1);
        assert_eq!(reply.native_searches[0].provider, "openai");
        assert_eq!(reply.native_searches[0].query, "rustls 0.23");
        assert_eq!(reply.native_searches[0].results.len(), 1);

        let mut anth_state = StreamState::new(Format::Anthropic);
        for (ev, data) in [
            (
                "content_block_start",
                json!({"type":"content_block_start","index":0,"content_block":{"type":"server_tool_use","id":"srv_1","name":"web_search","input":{}}}),
            ),
            (
                "content_block_delta",
                json!({"type":"content_block_delta","index":0,"delta":{"type":"input_json_delta","partial_json":"{\"query\":\"aria2 rpc\"}"}}),
            ),
            (
                "content_block_start",
                json!({"type":"content_block_start","index":1,"content_block":{"type":"web_search_tool_result","tool_use_id":"srv_1","content":[{"type":"web_search_result","title":"aria2 docs","url":"https://aria2.github.io","page_age":"1d"}]}}),
            ),
        ] {
            anth_state
                .event(
                    &SseEvent {
                        event: ev.into(),
                        data: data.to_string(),
                    },
                    &mut |_| {},
                )
                .unwrap();
        }
        let reply = anth_state.finish();
        assert_eq!(reply.native_searches.len(), 1);
        assert_eq!(reply.native_searches[0].provider, "anthropic");
        assert_eq!(reply.native_searches[0].query, "aria2 rpc");
        assert_eq!(reply.native_searches[0].results[0].title, "aria2 docs");
    }
}
