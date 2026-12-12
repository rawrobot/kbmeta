//! Client for a llama.cpp `llama-server`, using its OpenAI-compatible
//! `/v1/chat/completions` endpoint with JSON-schema constrained output.

use anyhow::{Context, Result};
use reqwest::StatusCode;
use reqwest::blocking::Client;
use serde_json::Value;
use std::time::Duration;

/// Longest body excerpt included in an HTTP error message. Error pages can be
/// large HTML documents; the first part is enough to see what went wrong.
const ERROR_BODY_PREVIEW_CHARS: usize = 500;

/// How long to wait for the TCP connection itself. Kept short and separate
/// from the response timeout: a server that isn't running (or a wrong port)
/// should fail in seconds, not after the long generation timeout.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

/// One llama-server endpoint: connection settings plus a reusable HTTP client.
///
/// Build it once per batch. The inner `reqwest` client keeps a connection
/// pool, so reusing it avoids a TCP handshake per document.
pub struct LlamaServer {
    client: Client,
    /// Full completions URL, e.g. `http://127.0.0.1:8080/v1/chat/completions`.
    url: String,
    /// Bearer token if the server was started with `--api-key`. An empty
    /// string (e.g. `LLAMA_API_KEY=` in the environment) is treated as no key.
    api_key: Option<String>,
    /// Value sent in the `model` field. llama-server serves a single model and
    /// largely ignores it, but OpenAI-compatible proxies route on it.
    model: String,
    /// Response timeout the client was built with (`None` = unlimited). Kept
    /// only to make the timeout error message precise.
    timeout: Option<Duration>,
    /// Ask hybrid reasoning models (Qwen3...) to skip their thinking phase.
    /// See [`LlamaServer::with_no_think`].
    no_think: bool,
}

impl LlamaServer {
    /// `endpoint` is the server base URL (`http://host:port`), with or
    /// without a trailing slash.
    ///
    /// `timeout` limits the whole request, **including generation**: a slow
    /// CPU-only machine can need many minutes for one document, and llama-server
    /// sends nothing until the full JSON is generated. `None` disables the limit
    /// (an explicit `None` matters: the blocking `reqwest` client otherwise
    /// applies its own 30 s default). Connecting is always limited separately
    /// by [`CONNECT_TIMEOUT`].
    pub fn new(
        endpoint: &str,
        api_key: Option<String>,
        model: impl Into<String>,
        timeout: Option<Duration>,
    ) -> Result<Self> {
        let client = Client::builder()
            .connect_timeout(CONNECT_TIMEOUT)
            .timeout(timeout)
            .build()
            .context("Failed to build HTTP client")?;
        Ok(Self {
            client,
            url: format!("{}/v1/chat/completions", endpoint.trim_end_matches('/')),
            api_key: api_key.filter(|k| !k.is_empty()),
            model: model.into(),
            timeout,
            no_think: false,
        })
    }

    /// Switch off the "thinking" phase of hybrid reasoning models.
    ///
    /// Models like Qwen3 write hidden `<think>...</think>` reasoning before
    /// answering by default. For metadata extraction it adds nothing but
    /// tokens: measured on mistral.rs + Qwen3-4B, a trivial reply went from 91
    /// to 21 tokens (7.9 s -> 1.7 s). Two request fields are sent, because
    /// servers disagree on the spelling:
    ///
    /// * `enable_thinking: false`, top-level (mistral.rs);
    /// * `chat_template_kwargs.enable_thinking: false` (llama.cpp, vLLM; passed
    ///   into the model's chat template).
    ///
    /// Off by default: models without a thinking mode don't need it, and a
    /// strict server could reject fields it doesn't know.
    pub fn with_no_think(mut self, no_think: bool) -> Self {
        self.no_think = no_think;
        self
    }

    /// Full completions URL this client posts to.
    pub fn url(&self) -> &str {
        &self.url
    }

    /// Ask the model for metadata about `document`.
    ///
    /// `system_prompt` should already contain the base instructions and the
    /// compact vocabulary block; `schema` is the vocab-filled JSON schema that
    /// llama-server converts into a sampling grammar, so the reply is
    /// guaranteed to be JSON of that shape. Returns the raw assistant text;
    /// parsing and normalization are the caller's job (see `Stage::ingest`).
    pub fn generate_metadata(
        &self,
        system_prompt: &str,
        document: &str,
        schema: &Value,
    ) -> Result<String> {
        let mut req = self.client.post(&self.url).json(&self.request_payload(
            system_prompt,
            document,
            schema,
        ));
        if let Some(key) = &self.api_key {
            req = req.bearer_auth(key);
        }

        let resp = req.send().map_err(|e| self.transport_error(e))?;

        // Read the body as plain text, NOT `resp.json()`. Error responses from
        // llama-server or a reverse proxy (404 wrong path, 502 model still
        // loading, 401 bad key...) are often HTML or plain text. Parsing them
        // as JSON first would fail with "Invalid JSON response" and hide the
        // HTTP status, which is the one detail the user needs.
        let status = resp.status();
        // The timeout also covers reading the body, so map errors the same way.
        let text = resp.text().map_err(|e| self.transport_error(e))?;
        Self::parse_response(status, &text)
    }

    /// Turn a `reqwest` transport error into a message that says what to do.
    ///
    /// A response timeout gets its own wording that names the limit and the
    /// knob to raise it. The generic "operation timed out" doesn't tell
    /// the user whether the server is down or just slow. Note that llama-server
    /// keeps generating after we give up, so a too-short timeout also wastes
    /// server time.
    fn transport_error(&self, e: reqwest::Error) -> anyhow::Error {
        if e.is_timeout() && !e.is_connect() {
            let limit = self
                .timeout
                .map(|t| format!("{} s", t.as_secs()))
                .unwrap_or_else(|| "the time limit".into());
            anyhow::Error::new(e).context(format!(
                "llama-server at {} did not answer within {} \
                 (raise it with --timeout <seconds> or LLAMA_TIMEOUT, 0 = no limit)",
                self.url, limit
            ))
        } else {
            anyhow::Error::new(e).context(format!("Failed to reach llama-server at {}", self.url))
        }
    }

    /// Build the chat-completions request body: exactly what
    /// [`LlamaServer::generate_metadata`] sends, and what `RequestDump` records.
    ///
    /// * `temperature: 0` makes the output deterministic (as far as the backend
    ///   allows), so re-running a document gives the same metadata.
    /// * `response_format.json_schema` with `strict: true` makes llama-server
    ///   constrain sampling to the schema.
    pub fn request_payload(&self, system_prompt: &str, document: &str, schema: &Value) -> Value {
        let mut payload = serde_json::json!({
            "model": self.model,
            "temperature": 0.0,
            "messages": [
                { "role": "system", "content": system_prompt },
                { "role": "user", "content": document }
            ],
            "response_format": {
                "type": "json_schema",
                "json_schema": {
                    "name": "okf_metadata",
                    "strict": true,
                    "schema": schema
                }
            }
        });
        if self.no_think {
            payload["enable_thinking"] = Value::Bool(false);
            payload["chat_template_kwargs"] = serde_json::json!({ "enable_thinking": false });
        }
        payload
    }

    /// Turn a raw HTTP response into the assistant's message text.
    ///
    /// Order matters: the status is checked **before** any JSON parsing, so a
    /// non-2xx response always produces `llama-server HTTP <status>: <body
    /// excerpt>` whatever the body format. Only a successful response must be
    /// OpenAI-style JSON with `choices[0].message.content` as a string.
    ///
    /// Takes plain values, not a `Response`, so it can be unit-tested without
    /// a network server.
    pub(crate) fn parse_response(status: StatusCode, body: &str) -> Result<String> {
        if !status.is_success() {
            let trimmed = body.trim();
            let preview: String = trimmed.chars().take(ERROR_BODY_PREVIEW_CHARS).collect();
            let ellipsis = if trimmed.chars().count() > ERROR_BODY_PREVIEW_CHARS {
                "..."
            } else {
                ""
            };
            anyhow::bail!("llama-server HTTP {}: {}{}", status, preview, ellipsis);
        }

        let json: Value =
            serde_json::from_str(body).context("Invalid JSON response from llama-server")?;

        json.pointer("/choices/0/message/content")
            .and_then(Value::as_str)
            .map(str::to_string)
            .context("Missing choices[0].message.content in llama-server response")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn server(endpoint: &str, key: Option<&str>) -> LlamaServer {
        LlamaServer::new(
            endpoint,
            key.map(str::to_string),
            "test-model",
            Some(Duration::from_secs(1)),
        )
        .unwrap()
    }

    #[test]
    fn url_is_built_from_endpoint_with_or_without_trailing_slash() {
        assert_eq!(
            server("http://h:8080/", None).url,
            "http://h:8080/v1/chat/completions"
        );
        assert_eq!(
            server("http://h:8080", None).url,
            "http://h:8080/v1/chat/completions"
        );
    }

    #[test]
    fn empty_api_key_is_treated_as_none() {
        assert!(server("http://h", Some("")).api_key.is_none());
        assert_eq!(server("http://h", Some("k")).api_key.as_deref(), Some("k"));
    }

    #[test]
    fn response_timeout_error_names_limit_and_flag() {
        // A listener that completes the TCP handshake (kernel backlog) but
        // never answers: exactly a server busy generating.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let s = server(&endpoint, None);

        let err = s
            .generate_metadata("sys", "doc", &serde_json::json!({}))
            .unwrap_err();
        let msg = format!("{err:#}");
        assert!(msg.contains("did not answer within 1 s"), "{msg}");
        assert!(msg.contains("--timeout"), "{msg}");
        drop(listener);
    }

    #[test]
    fn refused_connection_is_reported_as_unreachable_not_timeout() {
        let err = server("http://127.0.0.1:9", None)
            .generate_metadata("sys", "doc", &serde_json::json!({}))
            .unwrap_err();
        let msg = format!("{err:#}");
        assert!(msg.contains("Failed to reach llama-server"), "{msg}");
        assert!(!msg.contains("did not answer"), "{msg}");
    }

    #[test]
    fn no_think_adds_both_server_spellings_only_when_enabled() {
        let schema = serde_json::json!({});
        let plain = server("http://h", None).request_payload("S", "D", &schema);
        assert!(plain.get("enable_thinking").is_none(), "{plain}");
        assert!(plain.get("chat_template_kwargs").is_none(), "{plain}");

        let p = server("http://h", None)
            .with_no_think(true)
            .request_payload("S", "D", &schema);
        assert_eq!(p["enable_thinking"], false);
        assert_eq!(p["chat_template_kwargs"]["enable_thinking"], false);
        // The rest of the request is unchanged.
        assert_eq!(p["messages"], plain["messages"]);
        assert_eq!(p["response_format"], plain["response_format"]);
    }

    #[test]
    fn payload_carries_model_messages_and_strict_schema() {
        let schema = serde_json::json!({"type": "object"});
        let p = server("http://h", None).request_payload("SYS", "DOC", &schema);
        assert_eq!(p["model"], "test-model");
        assert_eq!(p["temperature"], 0.0);
        assert_eq!(p["messages"][0]["content"], "SYS");
        assert_eq!(p["messages"][1]["content"], "DOC");
        assert_eq!(p["response_format"]["json_schema"]["strict"], true);
        assert_eq!(p["response_format"]["json_schema"]["schema"], schema);
    }

    // ---- HTTP status must be checked before JSON parsing ----

    #[test]
    fn non_json_error_body_keeps_http_status() {
        let err = LlamaServer::parse_response(
            StatusCode::BAD_GATEWAY,
            "<html><body>502 Bad Gateway</body></html>",
        )
        .unwrap_err()
        .to_string();
        assert!(err.contains("502"), "status missing: {err}");
        assert!(err.contains("Bad Gateway</body>"), "body missing: {err}");
        assert!(!err.contains("Invalid JSON"), "masked by JSON error: {err}");
    }

    #[test]
    fn json_error_body_is_reported_with_status() {
        let err = LlamaServer::parse_response(
            StatusCode::UNAUTHORIZED,
            r#"{"error":{"message":"Invalid API Key"}}"#,
        )
        .unwrap_err()
        .to_string();
        assert!(
            err.contains("401") && err.contains("Invalid API Key"),
            "{err}"
        );
    }

    #[test]
    fn long_error_body_is_truncated() {
        let body = "x".repeat(ERROR_BODY_PREVIEW_CHARS * 3);
        let err = LlamaServer::parse_response(StatusCode::INTERNAL_SERVER_ERROR, &body)
            .unwrap_err()
            .to_string();
        assert!(err.ends_with("..."));
        assert!(err.len() < ERROR_BODY_PREVIEW_CHARS + 100);
    }

    #[test]
    fn success_returns_message_content() {
        let body = r#"{"choices":[{"message":{"role":"assistant","content":"{\"a\":1}"}}]}"#;
        let out = LlamaServer::parse_response(StatusCode::OK, body).unwrap();
        assert_eq!(out, r#"{"a":1}"#);
    }

    #[test]
    fn success_with_bad_shape_is_an_error() {
        let err = LlamaServer::parse_response(StatusCode::OK, r#"{"choices":[]}"#).unwrap_err();
        assert!(err.to_string().contains("Missing choices[0]"));
        let err = LlamaServer::parse_response(StatusCode::OK, "not json").unwrap_err();
        assert!(err.to_string().contains("Invalid JSON"));
    }
}
