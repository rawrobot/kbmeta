//! `run`: the main batch command. Send each Markdown file to llama-server,
//! stage the result, optionally archive the source.

use crate::archive::Archive;
use crate::digest::Digest;
use crate::dump::RequestDump;
use crate::llama::LlamaServer;
use crate::pipeline::{self, Outcome, Pipeline};
use crate::stage::Stage;
use crate::vocab::VocabFile;
use anyhow::{Context, Result};
use clap::Args;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

#[derive(Args)]
pub struct Run {
    /// Path to a single .md file OR a folder containing .md files
    #[arg(short, long)]
    input: PathBuf,

    /// Base system prompt file
    #[arg(short, long, default_value = "prompt.md")]
    prompt: PathBuf,

    /// Readable YAML schema template
    #[arg(short, long, default_value = "schema.yaml")]
    schema: PathBuf,

    /// llama.cpp server base URL (also reads LLAMA_ENDPOINT env var)
    #[arg(long, env = "LLAMA_ENDPOINT", default_value = "http://127.0.0.1:8080")]
    endpoint: String,

    /// Optional API key if llama-server was started with --api-key
    #[arg(long, env = "LLAMA_API_KEY")]
    api_key: Option<String>,

    /// Max seconds to wait for one LLM answer, generation included; 0 = no limit
    /// (also reads LLAMA_TIMEOUT)
    #[arg(long, env = "LLAMA_TIMEOUT", default_value_t = 600)]
    timeout: u64,

    /// Model identifier sent in request payload
    #[arg(short, long, default_value = "local-model")]
    model: String,

    /// Output directory for processed Markdown notes
    #[arg(long, default_value = "./stage")]
    stage_dir: PathBuf,

    /// JSONL queue file for proposed new vocabulary terms
    #[arg(long, default_value = "./stage/new_terms.jsonl")]
    new_terms_queue: PathBuf,

    /// Move processed source files into an archive folder (optional)
    #[arg(long)]
    archive_dir: Option<PathBuf>,

    /// Re-process files whose exact content is already staged
    #[arg(long)]
    force: bool,

    /// Debug: write each full LLM request to <stage-dir>/reqYYMMDD_HHMMSS.md
    #[arg(long)]
    dump_requests: bool,

    /// Send documents longer than this many characters to the LLM as a digest
    /// (start of the text + outline of all later headings); 0 = always whole.
    /// The staged note always keeps the full text.
    #[arg(long, default_value_t = 8000)]
    max_chars: usize,

    /// Also send the vocabulary as a spelling hint in the system prompt. Off by
    /// default: small models tend to copy its lists instead of describing the
    /// document; spellings are mapped to the vocabulary in code either way
    #[arg(long)]
    vocab_hint: bool,

    /// Switch off thinking of hybrid reasoning models like Qwen3 (much faster);
    /// sends enable_thinking=false in both mistral.rs and llama.cpp spelling
    #[arg(long)]
    no_think: bool,
}

impl Run {
    /// `--timeout` as the client wants it: `0` means no limit.
    ///
    /// The 600 s default fits a CPU-only machine on typical notes. Very long
    /// documents or big models may need more, or `0`.
    fn response_timeout(&self) -> Option<Duration> {
        (self.timeout > 0).then(|| Duration::from_secs(self.timeout))
    }

    /// Set up everything once, then process the files one by one. A failure
    /// on one file is reported and counted, and the batch goes on. Only
    /// setup errors (missing prompt/schema, unwritable stage...) abort the
    /// command.
    pub fn run(self, vocab: VocabFile) -> Result<()> {
        let base_prompt = fs::read_to_string(&self.prompt)
            .with_context(|| format!("Failed to read {:?}", self.prompt))?;
        let schema = vocab.load_llm_schema(&self.schema)?;
        let timeout = self.response_timeout();
        let llama = LlamaServer::new(&self.endpoint, self.api_key, self.model, timeout)?
            .with_no_think(self.no_think);
        let stage = Stage::open(&self.stage_dir, &self.new_terms_queue)?;
        let archive = self
            .archive_dir
            .as_deref()
            .map(|dir| Archive::new(dir, &self.input))
            .transpose()?;

        // Never read our own output folders back in as input.
        let mut excluded = vec![stage.dir()];
        if let Some(a) = &archive {
            excluded.push(a.dir());
        }
        let files = pipeline::collect_markdown(&self.input, &excluded);
        if files.is_empty() {
            println!("No .md files found to process.");
            return Ok(());
        }

        let mut pipeline = Pipeline::new(vocab, base_prompt, schema, llama, stage, self.force)
            .with_digest(Digest::new(self.max_chars))
            .with_vocab_hint(self.vocab_hint);
        if self.dump_requests {
            // Dumps go next to the staged notes. `Stage::open` ignores them
            // (no `source_hash`), and `collect_markdown` never reads the
            // stage folder as input.
            pipeline = pipeline.with_request_dump(RequestDump::new(&self.stage_dir));
        }
        let mut stats = BatchStats::default();
        for file in &files {
            let result = pipeline.process(file);
            stats.record(file, result, archive.as_ref());
        }
        stats.print_summary(files.len());
        Ok(())
    }
}

/// Per-batch counters, plus the per-file console reporting that goes with them.
#[derive(Debug, Default, PartialEq, Eq)]
struct BatchStats {
    /// New notes written.
    staged: usize,
    /// Skipped because the identical source was already staged.
    skipped: usize,
    /// Errors (read, LLM, invalid response, write...). The source stays in place.
    failed: usize,
    /// Handled fine, but the source could not be moved to the archive.
    archive_warnings: usize,
}

impl BatchStats {
    /// Print one status line for `file`, update the counters and, if an
    /// archive is configured, archive the source.
    ///
    /// Both freshly staged and already-staged files are archived. The second
    /// case covers a source whose archiving failed in an earlier run: it is
    /// cleaned up now instead of lingering forever. Failed files are never
    /// archived, so a retry can find them. Archive errors are warnings, never
    /// propagated: one unmovable file must not abort the rest of the batch.
    fn record(&mut self, file: &Path, result: Result<Outcome>, archive: Option<&Archive>) {
        match result {
            Ok(Outcome::Staged(out)) => {
                self.staged += 1;
                println!("[OK]   {} -> {}", file.display(), out.display());
            }
            Ok(Outcome::AlreadyStaged(existing)) => {
                self.skipped += 1;
                println!(
                    "[SKIP] {} (already staged as {})",
                    file.display(),
                    existing.display()
                );
            }
            Err(e) => {
                self.failed += 1;
                eprintln!("[ERR]  {}: {:#}", file.display(), e);
                return;
            }
        }

        if let Some(archive) = archive
            && let Err(e) = archive.store(file)
        {
            self.archive_warnings += 1;
            eprintln!("[WARN] not archived {}: {:#}", file.display(), e);
        }
    }

    fn print_summary(&self, total: usize) {
        println!(
            "\nBatch complete: {} staged, {} skipped (already staged), {} failed (total: {})",
            self.staged, self.skipped, self.failed, total
        );
        if self.archive_warnings > 0 {
            println!(
                "Archive warnings: {} file(s) could not be moved to the archive",
                self.archive_warnings
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_util::TempDir;

    fn stats(staged: usize, skipped: usize, failed: usize, archive_warnings: usize) -> BatchStats {
        BatchStats {
            staged,
            skipped,
            failed,
            archive_warnings,
        }
    }

    fn parse_run(extra: &[&str]) -> Run {
        use clap::Parser;
        #[derive(Parser)]
        struct Wrapper {
            #[command(flatten)]
            run: Run,
        }
        let args = [&["test", "--input", "raw"][..], extra].concat();
        Wrapper::try_parse_from(args).unwrap().run
    }

    #[test]
    fn timeout_flag_default_custom_and_unlimited() {
        // Default assumes LLAMA_TIMEOUT is not set in the test environment.
        if std::env::var_os("LLAMA_TIMEOUT").is_none() {
            assert_eq!(
                parse_run(&[]).response_timeout(),
                Some(Duration::from_secs(600))
            );
        }
        assert_eq!(
            parse_run(&["--timeout", "1800"]).response_timeout(),
            Some(Duration::from_secs(1800))
        );
        assert_eq!(parse_run(&["--timeout", "0"]).response_timeout(), None);
    }

    #[test]
    fn record_counts_each_outcome() {
        let mut s = BatchStats::default();
        let f = Path::new("x.md");
        s.record(f, Ok(Outcome::Staged("stage/x.md".into())), None);
        s.record(f, Ok(Outcome::AlreadyStaged("stage/x.md".into())), None);
        s.record(f, Err(anyhow::anyhow!("boom")), None);
        assert_eq!(s, stats(1, 1, 1, 0));
    }

    #[test]
    fn staged_and_skipped_files_are_archived_failed_ones_are_not() {
        let tmp = TempDir::new("batch-archive");
        let input = tmp.path().join("raw");
        let ok = tmp.write("raw/ok.md", "");
        let skip = tmp.write("raw/skip.md", "");
        let bad = tmp.write("raw/bad.md", "");
        let archive = Archive::new(&tmp.path().join("archive"), &input).unwrap();

        let mut s = BatchStats::default();
        s.record(&ok, Ok(Outcome::Staged("s/ok.md".into())), Some(&archive));
        s.record(
            &skip,
            Ok(Outcome::AlreadyStaged("s/skip.md".into())),
            Some(&archive),
        );
        s.record(&bad, Err(anyhow::anyhow!("llm down")), Some(&archive));

        assert!(!ok.exists() && tmp.path().join("archive/ok.md").exists());
        assert!(!skip.exists() && tmp.path().join("archive/skip.md").exists());
        assert!(bad.exists(), "failed source must stay for a retry");
        assert_eq!(s, stats(1, 1, 1, 0));
    }

    #[test]
    fn archive_failure_is_counted_as_warning_not_error() {
        let tmp = TempDir::new("batch-archive-fail");
        let archive = Archive::new(&tmp.path().join("archive"), tmp.path()).unwrap();
        let missing = tmp.path().join("gone.md"); // nothing to move

        let mut s = BatchStats::default();
        s.record(
            &missing,
            Ok(Outcome::Staged("s/gone.md".into())),
            Some(&archive),
        );

        assert_eq!(s, stats(1, 0, 0, 1));
    }
}
