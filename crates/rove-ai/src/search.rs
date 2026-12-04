//! External web search backends behind the [`WebSearchProvider`] seam: DeepSeek official Search
//! API (adapted from `deepseek-ai/deepseek-harness`, `packages/web/web-deepseek-api`, MIT License,
//! Copyright (c) 2026 DeepSeek), Tavily, Brave Search, Exa, Bocha, and self-hosted SearXNG.
//!
//! All providers share a redirect-rejecting [`rove_http`] client so credentials never leak across
//! origins, and keep API keys inside [`Zeroizing`].

use std::time::Duration;

use async_trait::async_trait;
use rove_http::reqwest::{self, Url};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use zeroize::Zeroizing;

/// Timeout for one external web search request.
pub const TIMEOUT: Duration = Duration::from_secs(20);
/// Largest response body accepted from a search provider.
const MAX_BODY: usize = 2 * 1024 * 1024;
/// Longest snippet retained per search result.
const MAX_SNIPPET_CHARS: usize = 600;
/// DeepSeek Search API query and original-question character cap.
const DEEPSEEK_MAX_CHARS: usize = 128;

pub const DEEPSEEK_SEARCH_BASE: &str = "https://api.deepseek.com/v1/tools";
pub const TAVILY_SEARCH_URL: &str = "https://api.tavily.com/search";
pub const BRAVE_SEARCH_URL: &str = "https://api.search.brave.com/res/v1/web/search";
pub const EXA_SEARCH_URL: &str = "https://api.exa.ai/search";
pub const BOCHA_SEARCH_URL: &str = "https://api.bochaai.com/v1/web-search";

/// Supported external search API providers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SearchApiKind {
    Deepseek,
    Tavily,
    Brave,
    Exa,
    Bocha,
    Searxng,
}

impl SearchApiKind {
    pub fn name(self) -> &'static str {
        match self {
            Self::Deepseek => "deepseek",
            Self::Tavily => "tavily",
            Self::Brave => "brave",
            Self::Exa => "exa",
            Self::Bocha => "bocha",
            Self::Searxng => "searxng",
        }
    }
}

/// One search result returned to the assistant and recorded in the audit trail.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearchResult {
    pub title: String,
    pub url: String,
    pub snippet: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub published: Option<String>,
}

/// Normalized search input.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchQuery {
    pub query: String,
    pub max_results: usize,
    /// Optional latest user prompt (forwarded to DeepSeek Search API as `ori_question`).
    pub original_question: Option<String>,
}

/// Errors returned by a [`WebSearchProvider`].
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SearchError {
    #[error("web search configuration is invalid: {0}")]
    Config(String),
    #[error("web search failed ({status}): {message}")]
    Http { status: u16, message: String },
    #[error("web search request failed: {0}")]
    Network(String),
    #[error("web search returned an invalid response: {0}")]
    InvalidResponse(String),
}

/// External web search capability seam.
#[async_trait]
pub trait WebSearchProvider: Send + Sync {
    /// Short provider identifier (`deepseek`, `tavily`, `brave`, `exa`, `bocha`, `searxng`).
    fn name(&self) -> &'static str;
    async fn search(&self, query: &SearchQuery) -> Result<Vec<SearchResult>, SearchError>;
}

/// HTTP-backed [`WebSearchProvider`] supporting all built-in external search APIs.
pub struct HttpWebSearch {
    kind: SearchApiKind,
    http: reqwest::Client,
    endpoint: Url,
    key: Zeroizing<String>,
}

impl HttpWebSearch {
    /// Creates a provider for `kind`, using `base_url` when supplied (required for `Searxng`).
    pub fn new(
        kind: SearchApiKind,
        api_key: &str,
        base_url: Option<&str>,
    ) -> Result<Self, SearchError> {
        let key = api_key.trim();
        if kind != SearchApiKind::Searxng && key.is_empty() {
            return Err(SearchError::Config(format!(
                "{} requires an API key",
                kind.name()
            )));
        }
        let endpoint = resolve_endpoint(kind, base_url)?;
        let http = rove_http::builder(None)
            .map_err(|error| SearchError::Network(error.to_string()))?
            .redirect(reqwest::redirect::Policy::none())
            .timeout(TIMEOUT)
            .build()
            .map_err(|error| SearchError::Network(error.to_string()))?;
        Ok(Self {
            kind,
            http,
            endpoint,
            key: Zeroizing::new(key.to_owned()),
        })
    }

    fn scrub(&self, text: &str) -> String {
        let mut out = text.to_owned();
        if self.key.len() >= 4 {
            out = out.replace(self.key.as_str(), "***");
        }
        clip_chars(&out, 400)
    }

    async fn read_json(&self, response: reqwest::Response) -> Result<Value, SearchError> {
        let status = response.status();
        let bytes = response
            .bytes()
            .await
            .map_err(|error| SearchError::Network(self.scrub(&error.without_url().to_string())))?;
        if bytes.len() > MAX_BODY {
            return Err(SearchError::InvalidResponse(
                "response exceeded size limit".into(),
            ));
        }
        let text = String::from_utf8_lossy(&bytes);
        if !status.is_success() {
            let message = serde_json::from_str::<Value>(&text)
                .ok()
                .and_then(|value| {
                    value
                        .pointer("/error/message")
                        .or_else(|| value.get("message"))
                        .or_else(|| value.get("detail"))
                        .or_else(|| value.get("msg"))
                        .and_then(Value::as_str)
                        .map(str::to_owned)
                })
                .unwrap_or_else(|| text.trim().to_owned());
            return Err(SearchError::Http {
                status: status.as_u16(),
                message: self.scrub(&message),
            });
        }
        serde_json::from_str(&text)
            .map_err(|_| SearchError::InvalidResponse("response body is not JSON".into()))
    }
}

fn resolve_endpoint(kind: SearchApiKind, base_url: Option<&str>) -> Result<Url, SearchError> {
    let custom = base_url
        .map(|url| url.trim().trim_end_matches('/'))
        .filter(|url| !url.is_empty());
    let raw = match (kind, custom) {
        (SearchApiKind::Deepseek, Some(url)) => {
            if url.ends_with("/search") {
                url.to_owned()
            } else {
                format!("{url}/search")
            }
        }
        (SearchApiKind::Deepseek, None) => format!("{DEEPSEEK_SEARCH_BASE}/search"),
        (SearchApiKind::Tavily, Some(url)) => url.to_owned(),
        (SearchApiKind::Tavily, None) => TAVILY_SEARCH_URL.to_owned(),
        (SearchApiKind::Brave, Some(url)) => url.to_owned(),
        (SearchApiKind::Brave, None) => BRAVE_SEARCH_URL.to_owned(),
        (SearchApiKind::Exa, Some(url)) => url.to_owned(),
        (SearchApiKind::Exa, None) => EXA_SEARCH_URL.to_owned(),
        (SearchApiKind::Bocha, Some(url)) => url.to_owned(),
        (SearchApiKind::Bocha, None) => BOCHA_SEARCH_URL.to_owned(),
        (SearchApiKind::Searxng, Some(url)) => {
            if url.ends_with("/search") {
                url.to_owned()
            } else {
                format!("{url}/search")
            }
        }
        (SearchApiKind::Searxng, None) => {
            return Err(SearchError::Config(
                "SearXNG requires a configured endpoint URL".into(),
            ));
        }
    };
    let parsed = Url::parse(&raw)
        .map_err(|_| SearchError::Config("search endpoint URL is not valid".into()))?;
    if !matches!(parsed.scheme(), "http" | "https")
        || parsed.host_str().is_none()
        || !parsed.username().is_empty()
        || parsed.password().is_some()
        || parsed.query().is_some()
        || parsed.fragment().is_some()
    {
        return Err(SearchError::Config(
            "search endpoint URL must be a plain http(s) URL without credentials or query".into(),
        ));
    }
    Ok(parsed)
}

#[async_trait]
impl WebSearchProvider for HttpWebSearch {
    fn name(&self) -> &'static str {
        self.kind.name()
    }

    async fn search(&self, query: &SearchQuery) -> Result<Vec<SearchResult>, SearchError> {
        let q = query.query.trim();
        if q.is_empty() {
            return Err(SearchError::Config("search query cannot be empty".into()));
        }
        let max_results = query.max_results.clamp(1, 20);
        match self.kind {
            SearchApiKind::Deepseek => {
                let mut payload = json!({
                    "query": truncate_chars(q, DEEPSEEK_MAX_CHARS),
                    "count": max_results.clamp(1, 50),
                    "need_content": false,
                });
                if let Some(ori) = query
                    .original_question
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    payload["ori_question"] = json!(truncate_chars(ori, DEEPSEEK_MAX_CHARS));
                }
                let response = self
                    .http
                    .post(self.endpoint.clone())
                    .bearer_auth(self.key.as_str())
                    .header("content-type", "application/json")
                    .header("accept", "application/json")
                    .body(payload.to_string())
                    .send()
                    .await
                    .map_err(|error| {
                        SearchError::Network(self.scrub(&error.without_url().to_string()))
                    })?;
                let body = self.read_json(response).await?;
                parse_deepseek(&body, max_results)
            }
            SearchApiKind::Tavily => {
                let payload = json!({
                    "query": q,
                    "max_results": max_results,
                    "search_depth": "basic",
                    "include_answer": false,
                });
                let response = self
                    .http
                    .post(self.endpoint.clone())
                    .bearer_auth(self.key.as_str())
                    .header("content-type", "application/json")
                    .header("accept", "application/json")
                    .body(payload.to_string())
                    .send()
                    .await
                    .map_err(|error| {
                        SearchError::Network(self.scrub(&error.without_url().to_string()))
                    })?;
                let body = self.read_json(response).await?;
                parse_tavily(&body, max_results)
            }
            SearchApiKind::Brave => {
                let mut url = self.endpoint.clone();
                url.query_pairs_mut()
                    .append_pair("q", q)
                    .append_pair("count", &max_results.to_string());
                let response = self
                    .http
                    .get(url)
                    .header("X-Subscription-Token", self.key.as_str())
                    .header("accept", "application/json")
                    .send()
                    .await
                    .map_err(|error| {
                        SearchError::Network(self.scrub(&error.without_url().to_string()))
                    })?;
                let body = self.read_json(response).await?;
                parse_brave(&body, max_results)
            }
            SearchApiKind::Exa => {
                let payload = json!({
                    "query": q,
                    "numResults": max_results,
                    "contents": {
                        "highlights": { "maxCharacters": MAX_SNIPPET_CHARS }
                    }
                });
                let response = self
                    .http
                    .post(self.endpoint.clone())
                    .header("x-api-key", self.key.as_str())
                    .header("content-type", "application/json")
                    .header("accept", "application/json")
                    .body(payload.to_string())
                    .send()
                    .await
                    .map_err(|error| {
                        SearchError::Network(self.scrub(&error.without_url().to_string()))
                    })?;
                let body = self.read_json(response).await?;
                parse_exa(&body, max_results)
            }
            SearchApiKind::Bocha => {
                let payload = json!({
                    "query": q,
                    "count": max_results,
                    "summary": true,
                });
                let response = self
                    .http
                    .post(self.endpoint.clone())
                    .bearer_auth(self.key.as_str())
                    .header("content-type", "application/json")
                    .header("accept", "application/json")
                    .body(payload.to_string())
                    .send()
                    .await
                    .map_err(|error| {
                        SearchError::Network(self.scrub(&error.without_url().to_string()))
                    })?;
                let body = self.read_json(response).await?;
                parse_bocha(&body, max_results)
            }
            SearchApiKind::Searxng => {
                let mut url = self.endpoint.clone();
                url.query_pairs_mut()
                    .append_pair("q", q)
                    .append_pair("format", "json");
                let mut request = self.http.get(url).header("accept", "application/json");
                if !self.key.is_empty() {
                    request = request.bearer_auth(self.key.as_str());
                }
                let response = request.send().await.map_err(|error| {
                    SearchError::Network(self.scrub(&error.without_url().to_string()))
                })?;
                let body = self.read_json(response).await?;
                parse_searxng(&body, max_results)
            }
        }
    }
}

fn str_field<'a>(value: &'a Value, key: &str) -> &'a str {
    value
        .get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or_default()
}

fn opt_str_field(value: &Value, key: &str) -> Option<String> {
    value
        .get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    text.trim().chars().take(max_chars).collect()
}

fn clip_chars(text: &str, max_chars: usize) -> String {
    let trimmed = text.trim();
    let mut chars = trimmed.chars();
    let kept: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{kept}…")
    } else {
        kept
    }
}

fn parse_deepseek(body: &Value, limit: usize) -> Result<Vec<SearchResult>, SearchError> {
    let list = body
        .get("results")
        .and_then(Value::as_array)
        .ok_or_else(|| SearchError::InvalidResponse("missing results array".into()))?;
    let mut out = Vec::with_capacity(list.len().min(limit));
    for item in list.iter().take(limit) {
        let url = str_field(item, "url");
        if url.is_empty() {
            continue;
        }
        let title = str_field(item, "title");
        let summary = str_field(item, "summary");
        let snippet = if !summary.is_empty() {
            summary
        } else {
            str_field(item, "snippet")
        };
        out.push(SearchResult {
            title: if title.is_empty() {
                url.to_owned()
            } else {
                title.to_owned()
            },
            url: url.to_owned(),
            snippet: clip_chars(snippet, MAX_SNIPPET_CHARS),
            published: opt_str_field(item, "date"),
        });
    }
    Ok(out)
}

fn parse_tavily(body: &Value, limit: usize) -> Result<Vec<SearchResult>, SearchError> {
    let list = body
        .get("results")
        .and_then(Value::as_array)
        .ok_or_else(|| SearchError::InvalidResponse("missing results array".into()))?;
    Ok(list
        .iter()
        .take(limit)
        .filter_map(|item| {
            let url = str_field(item, "url");
            if url.is_empty() {
                return None;
            }
            let title = str_field(item, "title");
            Some(SearchResult {
                title: if title.is_empty() {
                    url.to_owned()
                } else {
                    title.to_owned()
                },
                url: url.to_owned(),
                snippet: clip_chars(str_field(item, "content"), MAX_SNIPPET_CHARS),
                published: opt_str_field(item, "published_date"),
            })
        })
        .collect())
}

fn parse_brave(body: &Value, limit: usize) -> Result<Vec<SearchResult>, SearchError> {
    let list = body
        .pointer("/web/results")
        .and_then(Value::as_array)
        .ok_or_else(|| SearchError::InvalidResponse("missing web.results array".into()))?;
    Ok(list
        .iter()
        .take(limit)
        .filter_map(|item| {
            let url = str_field(item, "url");
            if url.is_empty() {
                return None;
            }
            let title = str_field(item, "title");
            Some(SearchResult {
                title: if title.is_empty() {
                    url.to_owned()
                } else {
                    title.to_owned()
                },
                url: url.to_owned(),
                snippet: clip_chars(str_field(item, "description"), MAX_SNIPPET_CHARS),
                published: opt_str_field(item, "page_age").or_else(|| opt_str_field(item, "age")),
            })
        })
        .collect())
}

fn parse_exa(body: &Value, limit: usize) -> Result<Vec<SearchResult>, SearchError> {
    let list = body
        .get("results")
        .and_then(Value::as_array)
        .ok_or_else(|| SearchError::InvalidResponse("missing results array".into()))?;
    Ok(list
        .iter()
        .take(limit)
        .filter_map(|item| {
            let url = str_field(item, "url");
            if url.is_empty() {
                return None;
            }
            let title = str_field(item, "title");
            let highlights = item
                .get("highlights")
                .and_then(Value::as_array)
                .map(|parts| {
                    parts
                        .iter()
                        .filter_map(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .collect::<Vec<_>>()
                        .join(" … ")
                })
                .unwrap_or_default();
            let snippet = if !highlights.is_empty() {
                highlights
            } else {
                str_field(item, "text").to_owned()
            };
            Some(SearchResult {
                title: if title.is_empty() {
                    url.to_owned()
                } else {
                    title.to_owned()
                },
                url: url.to_owned(),
                snippet: clip_chars(&snippet, MAX_SNIPPET_CHARS),
                published: opt_str_field(item, "publishedDate"),
            })
        })
        .collect())
}

fn parse_bocha(body: &Value, limit: usize) -> Result<Vec<SearchResult>, SearchError> {
    let list = body
        .pointer("/data/webPages/value")
        .or_else(|| body.pointer("/webPages/value"))
        .and_then(Value::as_array)
        .ok_or_else(|| SearchError::InvalidResponse("missing webPages.value array".into()))?;
    Ok(list
        .iter()
        .take(limit)
        .filter_map(|item| {
            let url = str_field(item, "url");
            if url.is_empty() {
                return None;
            }
            let title = str_field(item, "name");
            let summary = str_field(item, "summary");
            let snippet = if !summary.is_empty() {
                summary
            } else {
                str_field(item, "snippet")
            };
            Some(SearchResult {
                title: if title.is_empty() {
                    url.to_owned()
                } else {
                    title.to_owned()
                },
                url: url.to_owned(),
                snippet: clip_chars(snippet, MAX_SNIPPET_CHARS),
                published: opt_str_field(item, "datePublished"),
            })
        })
        .collect())
}

fn parse_searxng(body: &Value, limit: usize) -> Result<Vec<SearchResult>, SearchError> {
    let list = body
        .get("results")
        .and_then(Value::as_array)
        .ok_or_else(|| SearchError::InvalidResponse("missing results array".into()))?;
    Ok(list
        .iter()
        .take(limit)
        .filter_map(|item| {
            let url = str_field(item, "url");
            if url.is_empty() {
                return None;
            }
            let title = str_field(item, "title");
            Some(SearchResult {
                title: if title.is_empty() {
                    url.to_owned()
                } else {
                    title.to_owned()
                },
                url: url.to_owned(),
                snippet: clip_chars(str_field(item, "content"), MAX_SNIPPET_CHARS),
                published: opt_str_field(item, "publishedDate"),
            })
        })
        .collect())
}

/// Formats search results concisely as Markdown for the assistant and audit viewer.
pub fn format_results(provider: &str, query: &str, results: &[SearchResult]) -> String {
    if results.is_empty() {
        return format!("No web results found for \"{query}\" ({provider}).");
    }
    let mut lines = Vec::with_capacity(results.len() + 1);
    lines.push(format!("Web search results ({provider}) for \"{query}\":"));
    for (index, item) in results.iter().enumerate() {
        let mut head = format!("{}. [{}]({})", index + 1, item.title, item.url);
        if let Some(date) = &item.published {
            head.push_str(&format!(" ({date})"));
        }
        if item.snippet.is_empty() {
            lines.push(head);
        } else {
            lines.push(format!("{head}\n   {}", item.snippet));
        }
    }
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};

    async fn serve_once(
        reply_json: &'static str,
    ) -> (String, tokio::task::JoinHandle<(String, String, String)>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let (read, mut write) = stream.into_split();
            let mut reader = BufReader::new(read);
            let mut request_line = String::new();
            reader.read_line(&mut request_line).await.unwrap();
            let mut length = 0usize;
            let mut auth = String::new();
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).await.unwrap();
                let line = line.trim_end().to_owned();
                if line.is_empty() {
                    break;
                }
                let lower = line.to_ascii_lowercase();
                if let Some(value) = lower.strip_prefix("content-length:") {
                    length = value.trim().parse().unwrap();
                }
                if lower.starts_with("authorization:")
                    || lower.starts_with("x-subscription-token:")
                    || lower.starts_with("x-api-key:")
                {
                    auth = line;
                }
            }
            let mut body = vec![0u8; length];
            reader.read_exact(&mut body).await.unwrap();
            write
                .write_all(
                    format!(
                        "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{reply_json}",
                        reply_json.len()
                    )
                    .as_bytes(),
                )
                .await
                .unwrap();
            (
                request_line.trim().to_owned(),
                auth,
                String::from_utf8(body).unwrap(),
            )
        });
        (format!("http://{addr}"), handle)
    }

    #[tokio::test]
    async fn deepseek_search_sends_schema_clamps_128_chars_and_prefers_summary() {
        let (base, server) = serve_once(
            r#"{"results":[{"url":"https://docs.example/a","title":"Doc A","snippet":"short","summary":"Detailed summary","date":"2026-09-01"},{"url":"https://docs.example/b","title":"Doc B","snippet":"Fallback snippet","summary":"","date":null}]}"#,
        )
        .await;
        let provider =
            HttpWebSearch::new(SearchApiKind::Deepseek, "ds-secret", Some(&base)).unwrap();
        let long_query = "q".repeat(150);
        let results = provider
            .search(&SearchQuery {
                query: long_query,
                max_results: 5,
                original_question: Some("How to fix aria2 RPC?".into()),
            })
            .await
            .unwrap();
        assert_eq!(results.len(), 2);
        assert_eq!(results[0].snippet, "Detailed summary");
        assert_eq!(results[0].published.as_deref(), Some("2026-09-01"));
        assert_eq!(results[1].snippet, "Fallback snippet");
        assert_eq!(results[1].published, None);

        let (req_line, auth, body_text) = server.await.unwrap();
        assert!(req_line.starts_with("POST /search "), "{req_line}");
        assert!(auth.contains("Bearer ds-secret"), "{auth}");
        let body: Value = serde_json::from_str(&body_text).unwrap();
        assert_eq!(body["count"], 5);
        assert_eq!(body["need_content"], false);
        assert_eq!(body["ori_question"], "How to fix aria2 RPC?");
        assert_eq!(body["query"].as_str().unwrap().chars().count(), DEEPSEEK_MAX_CHARS);
    }

    #[tokio::test]
    async fn searxng_tavily_brave_exa_and_bocha_parse_results() {
        let (base, server) = serve_once(
            r#"{"results":[{"title":"SX","url":"https://sx.example","content":"Self-hosted hit","publishedDate":"2026-01-02"}]}"#,
        )
        .await;
        let searx = HttpWebSearch::new(SearchApiKind::Searxng, "", Some(&base)).unwrap();
        let hits = searx
            .search(&SearchQuery {
                query: "rust tls".into(),
                max_results: 3,
                original_question: None,
            })
            .await
            .unwrap();
        assert_eq!(hits[0].title, "SX");
        assert_eq!(hits[0].snippet, "Self-hosted hit");
        let (req_line, _, _) = server.await.unwrap();
        assert!(req_line.contains("/search?q=rust+tls&format=json"), "{req_line}");

        let tavily = parse_tavily(
            &json!({"results":[{"title":"T","url":"https://t.example","content":"body","published_date":"2026-02-01"}]}),
            5,
        )
        .unwrap();
        assert_eq!(tavily[0].snippet, "body");

        let brave = parse_brave(
            &json!({"web":{"results":[{"title":"B","url":"https://b.example","description":"desc","page_age":"2 days ago"}]}}),
            5,
        )
        .unwrap();
        assert_eq!(brave[0].published.as_deref(), Some("2 days ago"));

        let exa = parse_exa(
            &json!({"results":[{"title":"E","url":"https://e.example","highlights":["h1","h2"],"publishedDate":"2026-03-01"}]}),
            5,
        )
        .unwrap();
        assert_eq!(exa[0].snippet, "h1 … h2");

        let bocha = parse_bocha(
            &json!({"data":{"webPages":{"value":[{"name":"Bo","url":"https://bo.example","summary":"中文摘要","snippet":"fallback","datePublished":"2026-04-01"}]}}}),
            5,
        )
        .unwrap();
        assert_eq!(bocha[0].title, "Bo");
        assert_eq!(bocha[0].snippet, "中文摘要");
    }

    #[test]
    fn rejects_missing_keys_and_unsafe_urls() {
        assert!(HttpWebSearch::new(SearchApiKind::Deepseek, "", None).is_err());
        assert!(HttpWebSearch::new(SearchApiKind::Searxng, "", None).is_err());
        assert!(
            HttpWebSearch::new(
                SearchApiKind::Searxng,
                "",
                Some("https://user:pw@searx.local")
            )
            .is_err()
        );
        assert!(HttpWebSearch::new(SearchApiKind::Searxng, "", Some("ftp://searx.local")).is_err());
    }
}
