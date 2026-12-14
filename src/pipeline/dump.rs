//! Debug dumps of the exact requests sent to the LLM (`run --dump-requests`).
//!
//! Each LLM call writes one readable Markdown file, `reqYYMMDD_HHMMSS.md`
//! (local time), so prompt problems can be inspected by hand. To replay a
//! request, copy its "Request body" JSON into `body.json` and run
//! `curl -s <endpoint>/v1/chat/completions -H 'Content-Type: application/json' -d @body.json`.

use crate::pipeline::llama::LlamaServer;
use crate::pipeline::stage::unique_md_path;
use anyhow::{Context, Result};
use chrono::Local;
use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};

/// Writes request dumps into one folder (`paths.dumps`, `.kb-meta/pipeline/dumps` by default).
pub struct RequestDump {
    dir: PathBuf,
}

impl RequestDump {
    pub fn new(dir: &Path) -> Self {
        Self {
            dir: dir.to_path_buf(),
        }
    }

    /// Record the request `server` is about to send for `source`, and return
    /// the dump's path.
    ///
    /// Called **before** the HTTP call, so the dump also exists when the call
    /// fails or hangs, which is when it's needed most. The body is built by
    /// the same `LlamaServer::request_payload` that `generate_metadata`
    /// uses, so the dump can't drift from what is really sent.
    ///
    /// The API key is never written: it travels in the `Authorization` header,
    /// not in the body.
    pub fn write(
        &self,
        source: &Path,
        server: &LlamaServer,
        system_prompt: &str,
        document: &str,
        schema: &Value,
    ) -> Result<PathBuf> {
        let now = Local::now();
        fs::create_dir_all(&self.dir)
            .with_context(|| format!("Failed to create dump folder {:?}", self.dir))?;
        // Second resolution, so several requests can share a timestamp in a
        // fast batch: `unique_md_path` adds `_2`, `_3`... then.
        let path = unique_md_path(&self.dir, &format!("req{}", now.format("%y%m%d_%H%M%S")));

        let payload = server.request_payload(system_prompt, document, schema);
        let text = render(
            &now.to_rfc3339_opts(chrono::SecondsFormat::Secs, false),
            source,
            server.url(),
            &payload,
            system_prompt,
            document,
        )?;
        fs::write(&path, text).with_context(|| format!("Failed to write {:?}", path))?;
        Ok(path)
    }
}

/// Build the dump text.
///
/// The system prompt and document are shown again as plain text above the
/// JSON body: in the JSON, every newline is a `\n` escape, which is
/// unreadable for a long prompt. The JSON body is still included verbatim:
/// it's the ground truth, and can be fed straight to `curl`.
fn render(
    time: &str,
    source: &Path,
    url: &str,
    payload: &Value,
    system_prompt: &str,
    document: &str,
) -> Result<String> {
    let model = payload["model"].as_str().unwrap_or_default();
    let body = serde_json::to_string_pretty(payload)?;
    Ok(format!(
        "# LLM request dump\n\n\
         - time: {time}\n\
         - source: {source}\n\
         - POST {url}\n\
         - model: {model}\n\
         - system prompt: {sys_len} chars, document: {doc_len} chars\n\n\
         ## System prompt\n\n{sys}\n\n\
         ## User message (source document)\n\n{doc}\n\n\
         ## Request body (exact JSON sent)\n\n{json}\n",
        source = source.display(),
        sys_len = system_prompt.chars().count(),
        doc_len = document.chars().count(),
        sys = fenced(system_prompt, "text"),
        doc = fenced(document, "markdown"),
        json = fenced(&body, "json"),
    ))
}

/// Wrap `content` in a Markdown code fence that `content` cannot close.
///
/// The source document usually has its own ```` ``` ```` blocks. A fixed
/// 3-backtick fence would end at the document's first inner fence and
/// garble the rest of the dump. CommonMark closes a fence only with a run of
/// at least as many backticks, so the fence is one longer than the longest
/// backtick run in `content` (minimum 3).
fn fenced(content: &str, lang: &str) -> String {
    let longest_run = content.split(|c| c != '`').map(str::len).max().unwrap_or(0);
    let fence = "`".repeat((longest_run + 1).max(3));
    let newline = if content.ends_with('\n') { "" } else { "\n" };
    format!("{fence}{lang}\n{content}{newline}{fence}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_util::TempDir;
    use std::time::Duration;

    fn server() -> LlamaServer {
        LlamaServer::new(
            "http://127.0.0.1:9",
            Some("secret-key".into()),
            "test-model",
            Some(Duration::from_secs(1)),
        )
        .unwrap()
    }

    #[test]
    fn fence_is_longer_than_any_backtick_run_in_content() {
        assert_eq!(fenced("plain", "text"), "```text\nplain\n```");
        let doc = "# T\n```rust\nfn main() {}\n```\n";
        assert!(fenced(doc, "markdown").starts_with("````markdown\n"));
        assert!(fenced("a ````` b", "").starts_with("``````\n"));
    }

    #[test]
    fn dump_file_is_named_by_timestamp_and_never_overwritten() {
        let tmp = TempDir::new("dump-name");
        let dump = RequestDump::new(tmp.path());
        let s = server();
        let schema = serde_json::json!({});

        let a = dump
            .write(Path::new("a.md"), &s, "sys", "doc", &schema)
            .unwrap();
        let b = dump
            .write(Path::new("b.md"), &s, "sys", "doc", &schema)
            .unwrap();

        let name = a.file_name().unwrap().to_str().unwrap();
        // req + YYMMDD + _ + HHMMSS + .md
        assert!(name.starts_with("req") && name.ends_with(".md"), "{name}");
        assert_eq!(name.len(), "req261212_124745.md".len(), "{name}");
        assert!(name[3..9].chars().all(|c| c.is_ascii_digit()), "{name}");
        assert_eq!(&name[9..10], "_");
        assert_ne!(a, b, "same-second dumps must not overwrite each other");
        assert!(a.exists() && b.exists());
    }

    #[test]
    fn dump_contains_readable_sections_and_exact_body_but_no_api_key() {
        let tmp = TempDir::new("dump-content");
        let s = server();
        let schema = serde_json::json!({"type": "object"});
        let doc = "# WAL\n```bash\nsqlite3 app.db\n```\n";

        let path = RequestDump::new(tmp.path())
            .write(Path::new("inbox/wal.md"), &s, "SYSTEM RULES", doc, &schema)
            .unwrap();
        let text = fs::read_to_string(path).unwrap();

        assert!(text.contains("- source: inbox/wal.md"), "{text}");
        assert!(text.contains("- POST http://127.0.0.1:9/v1/chat/completions"));
        assert!(text.contains("- model: test-model"));
        assert!(text.contains("## System prompt\n\n```text\nSYSTEM RULES\n```"));
        assert!(text.contains(&format!("````markdown\n{doc}````")), "{text}");
        let body =
            serde_json::to_string_pretty(&s.request_payload("SYSTEM RULES", doc, &schema)).unwrap();
        assert!(text.contains(&body), "exact JSON body missing");
        assert!(!text.contains("secret-key"), "API key leaked into dump");
    }
}
