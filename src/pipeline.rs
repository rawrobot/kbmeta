use crate::vocab::{CompiledVocab, VocabEntry, VocabFile};
use anyhow::{Context, Result};
use chrono::Utc;
use reqwest::blocking::Client;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

#[derive(Debug, Deserialize, Serialize, Clone)]
pub enum DocType {
    Note,
    Design,
    Reference,
    HowTo,
    Cheatsheet,
}

#[derive(Debug, Deserialize, Serialize, Default, Clone)]
pub struct NewTerms {
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub topics: Vec<String>,
    #[serde(default)]
    pub technologies: Vec<String>,
}

impl NewTerms {
    pub fn is_empty(&self) -> bool {
        self.tags.is_empty() && self.topics.is_empty() && self.technologies.is_empty()
    }
}

#[derive(Debug, Deserialize)]
struct LlmResponse {
    r#type: DocType,
    title: String,
    description: String,
    #[serde(default)]
    tags: Vec<String>,
    #[serde(default)]
    topics: Vec<String>,
    #[serde(default)]
    technologies: Vec<String>,
    #[serde(default)]
    languages: Vec<String>,
    filename: String,
    #[serde(default)]
    new_terms: NewTerms,
}

#[derive(Debug, Serialize)]
struct Frontmatter {
    r#type: DocType,
    title: String,
    description: String,
    timestamp: String,
    generated: &'static str,
    tags: Vec<String>,
    topics: Vec<String>,
    technologies: Vec<String>,
    languages: Vec<String>,
}

fn format_compact(entry: &VocabEntry) -> String {
    let norm = entry
        .canonical
        .to_ascii_lowercase()
        .replace(['-', '_', '.'], "");
    let aliases: Vec<&str> = entry
        .aliases
        .iter()
        .map(String::as_str)
        .filter(|a| a.to_ascii_lowercase().replace(['-', '_', '.'], "") != norm)
        .collect();
    if aliases.is_empty() {
        entry.canonical.clone()
    } else {
        format!("{} ({})", entry.canonical, aliases.join(", "))
    }
}

pub fn build_compact_prompt(vocab: &VocabFile, md: &str) -> String {
    let lower = md.to_ascii_lowercase();
    let matches = |e: &VocabEntry| {
        lower.contains(&e.canonical.to_ascii_lowercase())
            || e.aliases
                .iter()
                .any(|a| lower.contains(&a.to_ascii_lowercase()))
    };

    let topics: Vec<_> = vocab.topics.iter().map(format_compact).collect();
    let langs: Vec<_> = vocab
        .languages
        .iter()
        .map(|e| e.canonical.clone())
        .collect();
    let techs: Vec<_> = vocab
        .technologies
        .iter()
        .filter(|e| matches(e))
        .map(format_compact)
        .collect();
    let tags: Vec<_> = vocab
        .tags
        .iter()
        .filter(|e| matches(e))
        .map(format_compact)
        .collect();

    format!(
        "CONTROLLED VOCABULARY (prefer canonical names):\ntopics: {}\nlanguages: {}\ntechnologies: {}\ntags: {}",
        topics.join(", "),
        langs.join(", "),
        if techs.is_empty() {
            "none matched".into()
        } else {
            techs.join(", ")
        },
        if tags.is_empty() {
            "none matched".into()
        } else {
            tags.join(", ")
        },
    )
}

pub fn load_llm_schema(schema_path: &Path, vocab: &VocabFile) -> Result<Value> {
    let raw = fs::read_to_string(schema_path).context("Failed to read schema.yaml")?;
    let mut schema: Value = serde_yaml::from_str(&raw)?;

    let to_vals = |list: &[VocabEntry]| {
        list.iter()
            .map(|e| Value::String(e.canonical.clone()))
            .collect()
    };
    if let Some(arr) = schema
        .pointer_mut("/properties/topics/items/enum")
        .and_then(Value::as_array_mut)
    {
        *arr = to_vals(&vocab.topics);
    }
    if let Some(arr) = schema
        .pointer_mut("/properties/languages/items/enum")
        .and_then(Value::as_array_mut)
    {
        *arr = to_vals(&vocab.languages);
    }
    Ok(schema)
}

pub fn sanitize_filename(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut prev_us = false;
    for ch in raw.chars().map(|c| c.to_ascii_lowercase()) {
        if ch.is_ascii_lowercase() || ch.is_ascii_digit() || ch == '-' {
            out.push(ch);
            prev_us = false;
        } else if (ch == '_' || ch.is_whitespace()) && !prev_us && !out.is_empty() {
            out.push('_');
            prev_us = true;
        }
    }
    let stem: String = out.trim_matches('_').chars().take(50).collect();
    let stem = stem.trim_end_matches('_');
    if stem.is_empty() {
        "untitled_note".into()
    } else {
        stem.into()
    }
}

pub fn ingest_response(
    raw_json: &str,
    original_md: &str,
    vocab: &CompiledVocab,
    stage_dir: &Path,
    queue_path: &Path,
) -> Result<PathBuf> {
    let clean = raw_json
        .trim()
        .trim_start_matches("```json")
        .trim_start_matches("```")
        .trim_end_matches("```")
        .trim();
    let parsed: LlmResponse = serde_json::from_str(clean).context("Invalid LLM JSON")?;

    let tags = vocab.tags.normalize_list(&parsed.tags, 5);
    let topics = vocab.topics.normalize_list(&parsed.topics, 3);
    let technologies = vocab.technologies.normalize_list(&parsed.technologies, 6);
    let languages = vocab.languages.normalize_list(&parsed.languages, 3);

    // Unknown terms from both the frontmatter arrays and the LLM's `new_terms`
    // block go to the review queue. Topics are only ever found in `new_terms`
    // because the JSON schema restricts `topics` to the vocab enum; see
    // `VocabIndex::filter_new_terms` for the full rationale.
    let new_terms = NewTerms {
        tags: vocab.tags.filter_new_terms(&parsed.new_terms.tags, &tags),
        topics: vocab
            .topics
            .filter_new_terms(&parsed.new_terms.topics, &topics),
        technologies: vocab
            .technologies
            .filter_new_terms(&parsed.new_terms.technologies, &technologies),
    };

    let stem = sanitize_filename(&parsed.filename);
    let fm = Frontmatter {
        r#type: parsed.r#type,
        title: parsed.title.trim().into(),
        description: parsed.description.trim().into(),
        timestamp: Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
        generated: "agent",
        tags,
        topics,
        technologies,
        languages,
    };

    let body = match original_md.trim_start().strip_prefix("---") {
        Some(rest) => rest
            .find("\n---")
            .map(|i| rest[i + 4..].trim_start_matches(['\r', '\n']))
            .unwrap_or(original_md),
        None => original_md,
    };

    fs::create_dir_all(stage_dir)?;
    let out_path = unique_stage_path(stage_dir, &stem);

    fs::write(
        &out_path,
        format!("---\n{}---\n\n{}", serde_yaml::to_string(&fm)?, body),
    )?;

    if !new_terms.is_empty() {
        if let Some(p) = queue_path.parent() {
            fs::create_dir_all(p)?;
        }
        let line = serde_json::to_string(&serde_json::json!({
            "timestamp": fm.timestamp,
            "source_doc": stem,
            "new_terms": new_terms
        }))?;
        let mut f = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(queue_path)?;
        writeln!(f, "{}", line)?;
    }

    Ok(out_path)
}

/// Send Markdown + compact vocab + dynamic JSON Schema to llama-server (/v1/chat/completions)
pub fn call_llama_server(
    client: &Client,
    endpoint: &str,
    api_key: Option<&str>,
    model: &str,
    base_prompt: &str,
    compact_vocab: &str,
    markdown_doc: &str,
    json_schema: &Value,
) -> Result<String> {
    let url = format!("{}/v1/chat/completions", endpoint.trim_end_matches('/'));
    let system_message = format!("{}\n\n{}", base_prompt.trim(), compact_vocab);

    let payload = serde_json::json!({
        "model": model,
        "temperature": 0.0,
        "messages": [
            { "role": "system", "content": system_message },
            { "role": "user", "content": markdown_doc }
        ],
        "response_format": {
            "type": "json_schema",
            "json_schema": {
                "name": "okf_metadata",
                "strict": true,
                "schema": json_schema
            }
        }
    });

    let mut req = client.post(&url).json(&payload);
    if let Some(key) = api_key.filter(|k| !k.is_empty()) {
        req = req.bearer_auth(key);
    }

    let resp = req
        .send()
        .with_context(|| format!("Failed to reach llama-server at {}", url))?;

    // Read the body as plain text, NOT `resp.json()`. Error responses from
    // llama-server or a reverse proxy (404 wrong path, 502 model still loading,
    // 401 bad key...) are often HTML or plain text. Parsing them as JSON first
    // used to fail with "Invalid JSON response" and hide the HTTP status, which
    // is the one detail the user needs.
    let status = resp.status();
    let text = resp
        .text()
        .context("Failed to read llama-server response body")?;
    extract_completion_content(status, &text)
}

/// Longest body excerpt included in an HTTP error message. Error pages can be
/// large HTML documents; the first part is enough to see what went wrong.
const ERROR_BODY_PREVIEW_CHARS: usize = 500;

/// Turn a raw `/v1/chat/completions` HTTP response into the assistant's message
/// text.
///
/// Order matters: the status is checked **before** any JSON parsing, so a
/// non-2xx response always produces `llama-server HTTP <status>: <body excerpt>`
/// whatever the body format. Only a successful response must be valid
/// OpenAI-style JSON with `choices[0].message.content` as a string.
///
/// Kept separate from `call_llama_server` so it can be unit-tested without a
/// network server.
pub fn extract_completion_content(status: reqwest::StatusCode, body: &str) -> Result<String> {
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

/// Move `src` to `dest`, creating `dest`'s parent folders as needed.
///
/// Tries `fs::rename` first: atomic and cheap on the same filesystem. If
/// that fails because the archive is on a different mount (Linux `EXDEV`,
/// reported as `ErrorKind::CrossesDevices`), it falls back to
/// [`copy_then_remove`]. Any other rename error (permissions, missing source...)
/// is returned unchanged; a copy would not fix it.
pub fn move_file(src: &Path, dest: &Path) -> Result<()> {
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent)
            .with_context(|| format!("Failed to create archive folder {:?}", parent))?;
    }
    match fs::rename(src, dest) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::CrossesDevices => copy_then_remove(src, dest),
        Err(e) => Err(e).with_context(|| format!("Failed to move {:?} to {:?}", src, dest)),
    }
}

/// Fallback for a move across filesystems: copy, then delete the source.
///
/// Not atomic. If the delete fails, the file exists in both places: the
/// error says so and the source is NOT lost. That beats deleting first and risking
/// data loss.
pub fn copy_then_remove(src: &Path, dest: &Path) -> Result<()> {
    fs::copy(src, dest).with_context(|| format!("Failed to copy {:?} to {:?}", src, dest))?;
    fs::remove_file(src).with_context(|| {
        format!(
            "Copied {:?} to {:?} but failed to remove the original (file now exists in both places)",
            src, dest
        )
    })
}

/// Compute where a processed input file goes inside the archive folder.
///
/// * `input_root` is a folder: the file keeps its path relative to that
///   folder, so `raw/a/b.md` archived from `raw` ends up as `<archive>/a/b.md`.
/// * `input_root` is the file itself (single-file mode): `strip_prefix` gives
///   an empty path, so the bare file name is used instead.
/// * `file` is not under `input_root` (should not happen): bare file name too,
///   so we never write outside the archive folder.
pub fn archive_destination(file: &Path, input_root: &Path, archive_dir: &Path) -> PathBuf {
    let rel = file
        .strip_prefix(input_root)
        .ok()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new(file.file_name().unwrap_or_default()));
    archive_dir.join(rel)
}

fn unique_stage_path(stage_dir: &Path, stem: &str) -> PathBuf {
    let mut candidate = stage_dir.join(format!("{}.md", stem));
    let mut counter = 2usize;
    while candidate.exists() {
        candidate = stage_dir.join(format!("{}_{}.md", stem, counter));
        counter += 1;
    }
    candidate
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vocab::VocabFile;
    use reqwest::StatusCode;
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// Minimal self-cleaning temp folder (avoids a `tempfile` dev-dependency).
    struct TempDir(PathBuf);

    impl TempDir {
        fn new(tag: &str) -> Self {
            static COUNTER: AtomicUsize = AtomicUsize::new(0);
            let n = COUNTER.fetch_add(1, Ordering::SeqCst);
            let path = std::env::temp_dir().join(format!(
                "kbmeta-light-test-{}-{}-{}",
                tag,
                std::process::id(),
                n
            ));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }
        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    // ---- Bug #3: HTTP status must be checked before JSON parsing ----

    #[test]
    fn non_json_error_body_keeps_http_status() {
        let err = extract_completion_content(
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
        let err = extract_completion_content(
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
        let err = extract_completion_content(StatusCode::INTERNAL_SERVER_ERROR, &body)
            .unwrap_err()
            .to_string();
        assert!(err.ends_with("..."));
        assert!(err.len() < ERROR_BODY_PREVIEW_CHARS + 100);
    }

    #[test]
    fn success_returns_message_content() {
        let body = r#"{"choices":[{"message":{"role":"assistant","content":"{\"a\":1}"}}]}"#;
        let out = extract_completion_content(StatusCode::OK, body).unwrap();
        assert_eq!(out, r#"{"a":1}"#);
    }

    #[test]
    fn success_with_bad_shape_is_an_error() {
        let err = extract_completion_content(StatusCode::OK, r#"{"choices":[]}"#).unwrap_err();
        assert!(err.to_string().contains("Missing choices[0]"));
        let err = extract_completion_content(StatusCode::OK, "not json").unwrap_err();
        assert!(err.to_string().contains("Invalid JSON"));
    }

    // ---- Bugs #1/#2 end-to-end: queue receives topics and unflagged terms ----

    #[test]
    fn ingest_queues_new_topics_and_terms_missing_from_main_arrays() {
        let tmp = TempDir::new("ingest");
        let vocab: VocabFile = serde_yaml::from_str(
            r#"
topics:
  - canonical: embedded-databases
    aliases: [sqlite-storage]
technologies:
  - canonical: SQLite
    aliases: [sqlite3]
tags:
  - canonical: version-control
    aliases: [github]
"#,
        )
        .unwrap();
        let compiled = CompiledVocab::new(&vocab);

        // `automated-backups` is only in the main array, `GitHub Actions` only in
        // new_terms, `backup-strategies` is a new topic (only possible in new_terms).
        let response = r#"{
            "type": "HowTo",
            "title": "SQLite backup",
            "description": "Backs up SQLite.",
            "tags": ["github", "automated-backups"],
            "topics": ["sqlite-storage"],
            "technologies": ["sqlite3"],
            "languages": [],
            "filename": "sqlite_backup",
            "new_terms": {
                "tags": ["github"],
                "topics": ["backup-strategies"],
                "technologies": ["GitHub Actions"]
            }
        }"#;

        let stage = tmp.path().join("stage");
        let queue = stage.join("new_terms.jsonl");
        let out = ingest_response(response, "# Body\n", &compiled, &stage, &queue).unwrap();

        let note = fs::read_to_string(&out).unwrap();
        assert!(note.contains("- version-control"), "{note}");
        assert!(note.contains("- embedded-databases"), "{note}");
        assert!(note.contains("- SQLite"), "{note}");

        let line: Value = serde_json::from_str(fs::read_to_string(&queue).unwrap().trim()).unwrap();
        let nt = &line["new_terms"];
        assert_eq!(nt["tags"], serde_json::json!(["automated-backups"]));
        assert_eq!(nt["topics"], serde_json::json!(["backup-strategies"]));
        assert_eq!(nt["technologies"], serde_json::json!(["GitHub Actions"]));
    }

    // ---- Bug #4: archive helpers ----

    #[test]
    fn archive_destination_keeps_relative_path_for_folder_input() {
        let dest = archive_destination(
            Path::new("raw/a/b.md"),
            Path::new("raw"),
            Path::new("archive"),
        );
        assert_eq!(dest, Path::new("archive/a/b.md"));
    }

    #[test]
    fn archive_destination_uses_file_name_for_single_file_input() {
        let dest = archive_destination(
            Path::new("raw/a/b.md"),
            Path::new("raw/a/b.md"),
            Path::new("archive"),
        );
        assert_eq!(dest, Path::new("archive/b.md"));
    }

    #[test]
    fn archive_destination_never_escapes_archive_for_foreign_path() {
        let dest = archive_destination(
            Path::new("/elsewhere/x.md"),
            Path::new("raw"),
            Path::new("archive"),
        );
        assert_eq!(dest, Path::new("archive/x.md"));
    }

    #[test]
    fn move_file_creates_parent_folders_and_moves() {
        let tmp = TempDir::new("move");
        let src = tmp.path().join("in.md");
        fs::write(&src, "hello").unwrap();
        let dest = tmp.path().join("archive/deep/in.md");

        move_file(&src, &dest).unwrap();

        assert!(!src.exists());
        assert_eq!(fs::read_to_string(&dest).unwrap(), "hello");
    }

    #[test]
    fn move_file_reports_error_instead_of_panicking() {
        let tmp = TempDir::new("move-missing");
        let err =
            move_file(&tmp.path().join("missing.md"), &tmp.path().join("out/x.md")).unwrap_err();
        assert!(err.to_string().contains("Failed to move"), "{err:#}");
    }

    #[test]
    fn copy_then_remove_moves_content() {
        // The cross-device fallback path, tested directly. A real EXDEV needs
        // two mounts, which a unit test cannot rely on.
        let tmp = TempDir::new("copy");
        let src = tmp.path().join("a.md");
        let dest = tmp.path().join("b.md");
        fs::write(&src, "data").unwrap();

        copy_then_remove(&src, &dest).unwrap();

        assert!(!src.exists());
        assert_eq!(fs::read_to_string(&dest).unwrap(), "data");
    }
}
