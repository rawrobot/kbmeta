//! Batch orchestration for the `run` command.
//!
//! [`Pipeline`] bundles everything that stays the same for a whole batch
//! (vocab, prompt, schema, LLM client, stage) and processes one Markdown file
//! per [`Pipeline::process`] call. [`collect_markdown`] picks the input files.
//!
//! Submodules hold the pieces of note processing: the LLM client, digests of
//! long documents, request dumps, staging and archiving.

pub mod archive;
pub mod codex;
pub mod digest;
pub mod dump;
pub mod llama;
pub mod opencode;
pub mod stage;

use crate::config::META_DIR;
use crate::vocab::{CompiledVocab, VocabFile};
use anyhow::{Context, Result};
use digest::Digest;
use dump::RequestDump;
use llama::LlamaServer;
use serde_json::Value;
use stage::Stage;
use std::borrow::Cow;
use std::fs;
use std::path::{Path, PathBuf};
use walkdir::WalkDir;

/// What happened to one input file.
#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    /// The LLM produced metadata and a new note was written here.
    Staged(PathBuf),
    /// Skipped without calling the LLM: this exact source text is already
    /// staged as this note (see `Stage::find_source`).
    AlreadyStaged(PathBuf),
}

/// Which backend answers (`run --engine`).
pub enum Engine {
    Llama(LlamaServer),
    Codex(codex::Codex),
    /// `opencode run` per note (e.g. free models via opencode).
    OpenCode(opencode::OpenCode),
    /// No LLM call: the answer is a saved reply next to the source,
    /// `note.md` -> `note.json` (e.g. pasted from a chat UI).
    Reply,
}

impl Engine {
    /// Get the metadata answer for `source`; returns the raw JSON text.
    pub fn generate_metadata(
        &self,
        source: &Path,
        system: &str,
        document: &str,
        schema: &Value,
    ) -> Result<String> {
        match self {
            Engine::Llama(l) => l.generate_metadata(system, document, schema),
            Engine::Codex(c) => c.generate_metadata(system, document, schema),
            Engine::OpenCode(o) => o.generate_metadata(system, document, schema),
            Engine::Reply => {
                let reply = reply_path(source);
                fs::read_to_string(&reply)
                    .with_context(|| format!("no reply file {}", reply.display()))
            }
        }
    }
}

/// Where `--engine reply` looks for the saved answer to `source`.
fn reply_path(source: &Path) -> PathBuf {
    source.with_extension("json")
}

pub struct Pipeline {
    /// Tag lookup derived from the vocabulary, built once instead of per file.
    compiled: CompiledVocab,
    base_prompt: String,
    schema: Value,
    engine: Engine,
    stage: Stage,
    /// Re-process sources that are already staged.
    force: bool,
    /// Write every LLM request to a debug file (`run --dump-requests`).
    dump: Option<RequestDump>,
    /// Shortens long documents before the LLM sees them (`run --max-chars`).
    /// Defaults to no limit.
    digest: Digest,
}

impl Pipeline {
    pub fn new(
        vocab: VocabFile,
        base_prompt: String,
        schema: Value,
        engine: Engine,
        stage: Stage,
        force: bool,
    ) -> Self {
        let compiled = vocab.compile();
        Self {
            compiled,
            base_prompt,
            schema,
            engine,
            stage,
            force,
            dump: None,
            digest: Digest::unlimited(),
        }
    }

    /// Enable request dumps (builder style, so the optional debug feature
    /// doesn't add yet another `new` parameter).
    pub fn with_request_dump(mut self, dump: RequestDump) -> Self {
        self.dump = Some(dump);
        self
    }

    /// Send long documents to the LLM as a [`Digest`] (start + outline)
    /// instead of whole.
    pub fn with_digest(mut self, digest: Digest) -> Self {
        self.digest = digest;
        self
    }

    /// Process one Markdown file: duplicate check, LLM call, staging.
    ///
    /// The duplicate check runs **before** the LLM call, the slow and
    /// costly step, so re-running a batch over unchanged sources is nearly
    /// instant and never creates `_2` copies.
    pub fn process(&mut self, path: &Path) -> Result<Outcome> {
        let md = fs::read_to_string(path).with_context(|| format!("Failed to read {:?}", path))?;

        if !self.force
            && let Some(existing) = self.stage.find_source(&md)
        {
            return Ok(Outcome::AlreadyStaged(existing.to_path_buf()));
        }

        // No vocabulary in the prompt: small models copy such lists instead
        // of describing the document, and `CompiledVocab::classify` maps
        // every spelling to the canonical tag anyway.
        let system_prompt = self.base_prompt.trim().to_string();

        // What the LLM gets: the full document, or a digest of a long one.
        // Everything else (evidence checks, duplicate check, staged body)
        // uses the full `md`.
        let llm_doc = self.digest.apply(&md);
        if let Cow::Owned(short) = &llm_doc
            && !matches!(self.engine, Engine::Reply)
        {
            println!(
                "[CUT]  {}: {} -> {} chars sent to the LLM",
                path.display(),
                md.chars().count(),
                short.chars().count()
            );
        }

        // Dump before the call, so the request is on disk even if the call
        // fails. A dump error is only a warning: debug output must never
        // cost the user a processed file.
        if let (Some(dump), Engine::Llama(llama)) = (&self.dump, &self.engine) {
            match dump.write(path, llama, &system_prompt, &llm_doc, &self.schema) {
                Ok(p) => println!("[REQ]  {} -> {}", path.display(), p.display()),
                Err(e) => eprintln!("[WARN] request dump failed for {}: {:#}", path.display(), e),
            }
        }

        let raw_json =
            self.engine
                .generate_metadata(path, &system_prompt, &llm_doc, &self.schema)?;
        self.stage
            .ingest(&raw_json, &md, &self.compiled)
            .map(Outcome::Staged)
    }
}

/// List the Markdown files to process, sorted for a stable order.
///
/// * `input` is a file: just that file (whatever its extension, since the
///   user named it explicitly).
/// * `input` is a folder: every `*.md` below it, **excluding** any `.kb-meta`
///   folder and the folders in `exclude` (stage, archive, dumps). Without this, running on `.`
///   with the default `./stage` would feed the tool's own output back in as
///   input on the next run. Folders are compared by canonical path, so `./stage`,
///   `stage` and an absolute path all match. Excluded folders that don't
///   exist are ignored. The `input` folder itself is never excluded: if the
///   user points `--input` at it explicitly, that wins.
pub fn collect_markdown(input: &Path, exclude: &[&Path]) -> Vec<PathBuf> {
    if !input.is_dir() {
        return vec![input.to_path_buf()];
    }
    let excluded: Vec<PathBuf> = exclude
        .iter()
        .filter_map(|p| p.canonicalize().ok())
        .collect();
    let is_excluded = |dir: &Path| {
        dir.canonicalize()
            .map(|c| excluded.contains(&c))
            .unwrap_or(false)
    };

    let mut found: Vec<PathBuf> = WalkDir::new(input)
        .into_iter()
        // `filter_entry` prunes a whole excluded subtree without walking it.
        // `.kb-meta/` (prompts, review requests, dumps) is never input.
        .filter_entry(|e| {
            e.depth() == 0
                || !e.file_type().is_dir()
                || (e.file_name() != META_DIR && !is_excluded(e.path()))
        })
        .filter_map(Result::ok)
        .filter(|e| e.file_type().is_file())
        .filter(|e| e.path().extension().and_then(|s| s.to_str()) == Some("md"))
        .map(|e| e.into_path())
        .collect();
    found.sort();
    found
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_util::TempDir;
    use std::time::Duration;

    #[test]
    fn collect_markdown_skips_stage_and_archive_folders() {
        let tmp = TempDir::new("collect");
        let root = tmp.path();
        tmp.write("a.md", "");
        tmp.write("sub/b.md", "");
        tmp.write("sub/ignore.txt", "");
        tmp.write("stage/staged.md", "");
        tmp.write("archive/old/done.md", "");

        // Pass the excluded folders through a non-canonical spelling on purpose.
        let stage = root.join("sub/../stage");
        let archive = root.join("archive");
        let files = collect_markdown(root, &[&stage, &archive, Path::new("/does/not/exist")]);

        assert_eq!(files, vec![root.join("a.md"), root.join("sub/b.md")]);
    }

    #[test]
    fn collect_markdown_never_reads_kb_meta() {
        // `run -i .` from the KB root must not send prompts, the tag-audit
        // request or dumps to the LLM as notes.
        let tmp = TempDir::new("collect-meta");
        tmp.write("a.md", "");
        tmp.write(".kb-meta/pipeline/prompt.md", "");
        tmp.write(".kb-meta/vocab/tag_audit_request.md", "");
        assert_eq!(
            collect_markdown(tmp.path(), &[]),
            vec![tmp.path().join("a.md")]
        );
    }

    #[test]
    fn collect_markdown_returns_explicit_file_as_is() {
        let files = collect_markdown(Path::new("notes/x.txt"), &[]);
        assert_eq!(files, vec![PathBuf::from("notes/x.txt")]);
    }

    /// A pipeline whose LLM endpoint is unreachable (port 9, "discard"), so
    /// any test that reaches the LLM call fails with a connection error.
    fn offline_pipeline(tmp: &TempDir, force: bool) -> Pipeline {
        let dir = tmp.path().join("stage");
        let stage = Stage::open(&dir, &dir.join("q.jsonl")).unwrap();
        let llama = LlamaServer::new(
            "http://127.0.0.1:9",
            None,
            "m",
            Some(Duration::from_secs(2)),
        )
        .unwrap();
        Pipeline::new(
            VocabFile::default(),
            "prompt".into(),
            serde_json::json!({}),
            Engine::Llama(llama),
            stage,
            force,
        )
    }

    fn stage_existing(tmp: &TempDir, doc: &str) -> PathBuf {
        let dir = tmp.path().join("stage");
        let mut stage = Stage::open(&dir, &dir.join("q.jsonl")).unwrap();
        let reply = r#"{"type":"Note","title":"T","description":"D","filename":"seen"}"#;
        stage
            .ingest(reply, doc, &VocabFile::default().compile())
            .unwrap()
    }

    #[test]
    fn already_staged_source_is_skipped_without_calling_llm() {
        let tmp = TempDir::new("skip");
        let src = tmp.write("inbox/doc.md", "# Same content\n");
        let existing = stage_existing(&tmp, "# Same content\n");

        let outcome = offline_pipeline(&tmp, false).process(&src).unwrap();

        assert_eq!(outcome, Outcome::AlreadyStaged(existing));
    }

    #[test]
    fn force_reprocesses_already_staged_source() {
        let tmp = TempDir::new("force");
        let src = tmp.write("inbox/doc.md", "# Same content\n");
        stage_existing(&tmp, "# Same content\n");

        // With --force the duplicate check is bypassed and the (offline) LLM
        // is called, which proves the skip did not happen.
        let err = offline_pipeline(&tmp, true).process(&src).unwrap_err();
        assert!(
            format!("{err:#}").contains("Failed to reach llama-server"),
            "{err:#}"
        );
    }

    fn dumps_in(tmp: &TempDir) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(tmp.path().join("stage"))
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n.starts_with("req"))
            .collect();
        names.sort();
        names
    }

    #[test]
    fn request_is_dumped_even_when_llm_call_fails() {
        let tmp = TempDir::new("dump-fail");
        let src = tmp.write("inbox/doc.md", "# Doc\n");
        let dump = RequestDump::new(&tmp.path().join("stage"));

        let err = offline_pipeline(&tmp, false)
            .with_request_dump(dump)
            .process(&src)
            .unwrap_err();

        assert!(format!("{err:#}").contains("Failed to reach llama-server"));
        assert_eq!(dumps_in(&tmp).len(), 1, "{:?}", dumps_in(&tmp));
    }

    #[test]
    fn skipped_source_makes_no_request_and_no_dump() {
        let tmp = TempDir::new("dump-skip");
        let src = tmp.write("inbox/doc.md", "# Same\n");
        stage_existing(&tmp, "# Same\n");
        let dump = RequestDump::new(&tmp.path().join("stage"));

        let outcome = offline_pipeline(&tmp, false)
            .with_request_dump(dump)
            .process(&src)
            .unwrap();

        assert!(matches!(outcome, Outcome::AlreadyStaged(_)));
        assert!(dumps_in(&tmp).is_empty());
    }

    #[test]
    fn no_dump_without_opt_in() {
        let tmp = TempDir::new("dump-off");
        let src = tmp.write("inbox/doc.md", "# Doc\n");
        let _ = offline_pipeline(&tmp, false).process(&src);
        assert!(dumps_in(&tmp).is_empty());
    }

    #[test]
    fn long_document_is_sent_as_digest() {
        let tmp = TempDir::new("digest");
        let tail = "UNIQUE-TAIL-SENTENCE";
        let doc = format!(
            "# Title\n{}\n## Late heading\n{tail}\n",
            "line\n".repeat(500)
        );
        let src = tmp.write("inbox/doc.md", &doc);
        let dump = RequestDump::new(&tmp.path().join("stage"));

        // The LLM call fails (offline), but the dump shows what was sent.
        let _ = offline_pipeline(&tmp, false)
            .with_digest(Digest::new(300))
            .with_request_dump(dump)
            .process(&src);

        let name = &dumps_in(&tmp)[0];
        let sent = fs::read_to_string(tmp.path().join("stage").join(name)).unwrap();
        assert!(sent.contains("[document shortened for metadata"), "{sent}");
        assert!(sent.contains("## Late heading"), "outline kept: {sent}");
        assert!(!sent.contains(tail), "body after the head is not sent");
    }

    /// Text of the single request dump written for `doc` by `pipeline`.
    fn dumped_request(tmp: &TempDir, pipeline: Pipeline, doc: &str) -> String {
        let src = tmp.write("inbox/doc.md", doc);
        let dump = RequestDump::new(&tmp.path().join("stage"));
        let _ = pipeline.with_request_dump(dump).process(&src);
        let name = &dumps_in(tmp)[0];
        fs::read_to_string(tmp.path().join("stage").join(name)).unwrap()
    }

    #[test]
    fn vocab_is_not_sent_to_the_model() {
        // Small models copy vocab lists verbatim instead of describing the
        // document; the code maps spellings itself.
        let tmp = TempDir::new("nohint");
        let sent = dumped_request(&tmp, offline_pipeline(&tmp, false), "# Doc\n");
        assert!(!sent.contains("VOCABULARY"), "{sent}");
    }

    #[test]
    fn changed_source_is_not_skipped() {
        let tmp = TempDir::new("changed");
        let src = tmp.write("inbox/doc.md", "# Edited content\n");
        stage_existing(&tmp, "# Original content\n");

        let err = offline_pipeline(&tmp, false).process(&src).unwrap_err();
        assert!(format!("{err:#}").contains("Failed to reach llama-server"));
    }

    fn reply_pipeline(tmp: &TempDir) -> Pipeline {
        let dir = tmp.path().join("stage");
        let stage = Stage::open(&dir, &dir.join("q.jsonl")).unwrap();
        Pipeline::new(
            VocabFile::default(),
            "prompt".into(),
            serde_json::json!({}),
            Engine::Reply,
            stage,
            false,
        )
    }

    #[test]
    fn reply_engine_stages_note_from_sibling_json() {
        let tmp = TempDir::new("reply");
        let src = tmp.write("inbox/doc.md", "# Doc\n");
        tmp.write(
            "inbox/doc.json",
            "```json\n{\"type\":\"Note\",\"title\":\"T\",\"description\":\"D\",\"filename\":\"from-reply\"}\n```",
        );

        let outcome = reply_pipeline(&tmp).process(&src).unwrap();

        assert_eq!(
            outcome,
            Outcome::Staged(tmp.path().join("stage/from-reply.md"))
        );
    }

    #[test]
    fn reply_engine_names_missing_reply_file() {
        let tmp = TempDir::new("reply-missing");
        let src = tmp.write("inbox/doc.md", "# Doc\n");

        let err = reply_pipeline(&tmp).process(&src).unwrap_err();

        let msg = format!("{err:#}");
        assert!(
            msg.contains("no reply file") && msg.contains("doc.json"),
            "{msg}"
        );
    }
}
