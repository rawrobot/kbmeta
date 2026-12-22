//! `run`: the main batch command. Get metadata for each Markdown file from
//! the selected engine, stage the result, optionally archive the source.

use crate::config::{ConfigFile, defaults, pick};
use crate::pipeline::archive::Archive;
use crate::pipeline::codex::Codex;
use crate::pipeline::digest::Digest;
use crate::pipeline::dump::RequestDump;
use crate::pipeline::llama::LlamaServer;
use crate::pipeline::opencode::OpenCode;
use crate::pipeline::stage::Stage;
use crate::pipeline::{self, Engine, Outcome, Pipeline};
use crate::vocab::VocabFile;
use anyhow::{Context, Result, bail};
use clap::{Args, ValueEnum};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Flags of `run`. Every setting is optional here: a missing flag falls back
/// to `.kb-meta/config.toml`, then to the built-in default (see [`Run::settings`]).
#[derive(Args)]
pub struct Run {
    /// Path to a single .md file OR a folder containing .md files
    /// [config: paths.inbox; default: inbox]
    #[arg(short, long)]
    input: Option<PathBuf>,

    /// Prompt alias from [prompts] [config: run.prompt; default: default]
    #[arg(short, long, value_name = "ALIAS")]
    prompt: Option<String>,

    /// Readable YAML schema template
    /// [config: paths.schema; default: .kb-meta/pipeline/schema.yaml]
    #[arg(short, long)]
    schema: Option<PathBuf>,

    /// LLM backend: llama (llama-server over HTTP), codex (`codex exec`,
    /// its own default model unless --model is given), opencode (`opencode run`,
    /// its own default model unless --model is given, e.g.
    /// -m opencode/deepseek-v4.1-flash-free) or reply (no LLM: read
    /// the saved JSON reply note.json next to each note.md)
    /// [config: llm.engine; default: llama]
    #[arg(long, value_name = "ENGINE", value_enum)]
    engine: Option<LlmEngine>,

    /// LLM server base URL [env: LLAMA_ENDPOINT; config: llm.endpoint;
    /// default: http://127.0.0.1:8080]
    #[arg(long, env = "LLAMA_ENDPOINT")]
    endpoint: Option<String>,

    /// Optional API key if the server was started with --api-key
    /// [env: LLAMA_API_KEY; config: llm.api_key_env names another variable]
    #[arg(long, env = "LLAMA_API_KEY")]
    api_key: Option<String>,

    /// Max seconds to wait for one LLM answer, generation included; 0 = no limit
    /// [env: LLAMA_TIMEOUT; config: llm.timeout; default: 600]
    #[arg(long, env = "LLAMA_TIMEOUT")]
    timeout: Option<u64>,

    /// Model identifier sent in request payload [config: llm.model; default: local-model]
    #[arg(short, long)]
    model: Option<String>,

    /// Output directory for processed Markdown notes [config: paths.stage; default: stage]
    #[arg(long)]
    stage_dir: Option<PathBuf>,

    /// JSONL queue file for proposed new vocabulary terms
    /// [config: paths.queue; default: .kb-meta/vocab/new_terms.jsonl]
    #[arg(long)]
    new_terms_queue: Option<PathBuf>,

    /// Move processed source files into an archive folder [config: paths.archive]
    #[arg(long)]
    archive_dir: Option<PathBuf>,

    /// Re-process files whose exact content is already staged
    #[arg(long)]
    force: bool,

    /// Debug: write each full LLM request to <dumps>/reqYYMMDD_HHMMSS.md
    /// [config: run.dump_requests, paths.dumps; default dumps: .kb-meta/pipeline/dumps]
    #[arg(long)]
    dump_requests: bool,

    /// Send documents longer than this many characters to the LLM as a digest
    /// (start of the text + outline of all later headings); 0 = always whole.
    /// The staged note always keeps the full text. [config: run.max_chars; default: 8000]
    #[arg(long)]
    max_chars: Option<usize>,

    /// Switch off thinking of hybrid reasoning models like Qwen3 (much faster);
    /// sends enable_thinking=false in both mistral.rs and llama.cpp spelling
    /// [config: llm.no_think]
    #[arg(long)]
    no_think: bool,
}

#[derive(Clone, Copy, Debug, ValueEnum)]
enum LlmEngine {
    Llama,
    Codex,
    Opencode,
    Reply,
}

impl LlmEngine {
    fn as_str(self) -> &'static str {
        match self {
            Self::Llama => "llama",
            Self::Codex => "codex",
            Self::Opencode => "opencode",
            Self::Reply => "reply",
        }
    }
}

/// Every `run` setting after merging flag/env, config file and default.
/// The command body reads only this, never the raw flags.
#[derive(Debug, PartialEq, Eq)]
pub struct RunSettings {
    pub input: PathBuf,
    pub prompt: PathBuf,
    pub schema: PathBuf,
    /// `llama`, `codex`, `opencode` or `reply`.
    pub engine: String,
    /// `--model` from the command line only, for codex/opencode:
    /// llm.model belongs to llama.
    pub agent_model: Option<String>,
    pub endpoint: String,
    pub api_key: Option<String>,
    pub timeout: u64,
    pub model: String,
    pub stage_dir: PathBuf,
    pub new_terms_queue: PathBuf,
    pub archive_dir: Option<PathBuf>,
    pub dumps_dir: PathBuf,
    pub force: bool,
    pub dump_requests: bool,
    pub max_chars: usize,
    pub no_think: bool,
}

impl Run {
    /// Merge flags (and env vars, already folded in by clap) with the config
    /// file and the defaults. A boolean flag can only switch a feature on;
    /// the file can set it either way. Fails on an unknown prompt alias.
    pub fn settings(self, cfg: &ConfigFile) -> Result<RunSettings> {
        let api_key = self.api_key.or_else(|| {
            cfg.llm
                .api_key_env
                .as_deref()
                .and_then(|var| std::env::var(var).ok())
        });
        let engine = pick(
            self.engine.map(|engine| engine.as_str().to_owned()),
            cfg.llm.engine.clone(),
            defaults::ENGINE.into(),
        );
        if !matches!(engine.as_str(), "llama" | "codex" | "opencode" | "reply") {
            bail!("unknown engine \"{engine}\"; known: codex, llama, opencode, reply");
        }
        Ok(RunSettings {
            engine,
            agent_model: self.model.clone(),
            input: pick(self.input, cfg.paths.inbox.clone(), cfg.at(defaults::INBOX)),
            prompt: cfg.prompt_path(&pick(
                self.prompt,
                cfg.run.prompt.clone(),
                defaults::PROMPT_ALIAS.into(),
            ))?,
            schema: pick(
                self.schema,
                cfg.paths.schema.clone(),
                cfg.at(defaults::SCHEMA),
            ),
            endpoint: pick(
                self.endpoint,
                cfg.llm.endpoint.clone(),
                defaults::ENDPOINT.into(),
            ),
            api_key,
            timeout: pick(self.timeout, cfg.llm.timeout, defaults::TIMEOUT),
            model: pick(self.model, cfg.llm.model.clone(), defaults::MODEL.into()),
            stage_dir: pick(
                self.stage_dir,
                cfg.paths.stage.clone(),
                cfg.at(defaults::STAGE),
            ),
            new_terms_queue: pick(
                self.new_terms_queue,
                cfg.paths.queue.clone(),
                cfg.at(defaults::QUEUE),
            ),
            archive_dir: self.archive_dir.or_else(|| cfg.paths.archive.clone()),
            dumps_dir: pick(None, cfg.paths.dumps.clone(), cfg.at(defaults::DUMPS)),
            force: self.force,
            dump_requests: pick(
                self.dump_requests.then_some(true),
                cfg.run.dump_requests,
                false,
            ),
            max_chars: pick(self.max_chars, cfg.run.max_chars, defaults::RUN_MAX_CHARS),
            no_think: pick(self.no_think.then_some(true), cfg.llm.no_think, false),
        })
    }

    /// Resolve the settings, then run the batch.
    pub fn run(self, vocab: VocabFile, cfg: &ConfigFile) -> Result<()> {
        self.settings(cfg)?.run(vocab)
    }
}

impl RunSettings {
    /// `timeout` as the client wants it: `0` means no limit.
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
        if !self.input.exists() {
            bail!("Input {:?} not found", self.input);
        }
        let base_prompt = fs::read_to_string(&self.prompt)
            .with_context(|| format!("Failed to read {:?}", self.prompt))?;
        let schema = VocabFile::load_llm_schema(&self.schema)?;
        let timeout = self.response_timeout();
        let engine = match self.engine.as_str() {
            "codex" => Engine::Codex(Codex::new(self.agent_model)),
            "opencode" => Engine::OpenCode(OpenCode::new(self.agent_model)),
            "reply" => Engine::Reply,
            _ => Engine::Llama(
                LlamaServer::new(&self.endpoint, self.api_key, self.model, timeout)?
                    .with_no_think(self.no_think),
            ),
        };
        let stage = Stage::open(&self.stage_dir, &self.new_terms_queue)?;
        let archive = self
            .archive_dir
            .as_deref()
            .map(|dir| Archive::new(dir, &self.input))
            .transpose()?;

        // Never read our own output folders back in as input.
        let mut excluded = vec![stage.dir(), self.dumps_dir.as_path()];
        if let Some(a) = &archive {
            excluded.push(a.dir());
        }
        let files = pipeline::collect_markdown(&self.input, &excluded);
        if files.is_empty() {
            println!("No .md files found to process.");
            return Ok(());
        }

        let mut pipeline = Pipeline::new(vocab, base_prompt, schema, engine, stage, self.force)
            .with_digest(Digest::new(self.max_chars));
        if self.dump_requests {
            // Dumps go to their own folder (`.kb-meta/pipeline/dumps` by
            // default), which `collect_markdown` never reads as input.
            pipeline = pipeline.with_request_dump(RequestDump::new(&self.dumps_dir));
        }
        let mut stats = BatchStats::default();
        let started = std::time::Instant::now();
        for file in &files {
            let t = std::time::Instant::now();
            let result = pipeline.process(file);
            stats.record(file, result, archive.as_ref());
            println!("       {:.1}s", t.elapsed().as_secs_f64());
        }
        stats.print_summary(files.len());
        println!("Elapsed: {:.1}s", started.elapsed().as_secs_f64());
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

    fn try_parse_run(extra: &[&str]) -> std::result::Result<Run, clap::Error> {
        use clap::Parser;
        #[derive(Parser)]
        struct Wrapper {
            #[command(flatten)]
            run: Run,
        }
        let args = [&["test"][..], extra].concat();
        Wrapper::try_parse_from(args).map(|parsed| parsed.run)
    }

    fn parse_run(extra: &[&str]) -> Run {
        try_parse_run(extra).unwrap()
    }

    #[test]
    fn timeout_flag_default_custom_and_unlimited() {
        // Default assumes LLAMA_TIMEOUT is not set in the test environment.
        if std::env::var_os("LLAMA_TIMEOUT").is_none() {
            assert_eq!(
                parse_run(&[])
                    .settings(&ConfigFile::default())
                    .unwrap()
                    .response_timeout(),
                Some(Duration::from_secs(600))
            );
        }
        assert_eq!(
            parse_run(&["--timeout", "1800"])
                .settings(&ConfigFile::default())
                .unwrap()
                .response_timeout(),
            Some(Duration::from_secs(1800))
        );
        assert_eq!(
            parse_run(&["--timeout", "0"])
                .settings(&ConfigFile::default())
                .unwrap()
                .response_timeout(),
            None
        );
    }

    #[test]
    fn config_values_used_when_no_flags() {
        let cfg = ConfigFile::parse(
            "[llm]\nendpoint = \"http://h:1\"\nmodel = \"m\"\nno_think = true\n\
             [run]\nmax_chars = 4000\n[paths]\nstage = \"st\"\n",
            Path::new(""),
        )
        .unwrap();
        let s = parse_run(&[]).settings(&cfg).unwrap();
        if std::env::var_os("LLAMA_ENDPOINT").is_none() {
            assert_eq!(s.endpoint, "http://h:1");
        }
        assert_eq!(s.model, "m");
        assert!(s.no_think);
        assert_eq!(s.max_chars, 4000);
        assert_eq!(s.stage_dir, PathBuf::from("st"));
    }

    #[test]
    fn every_config_key_reaches_settings() {
        // `api_key_env` names a variable that surely exists: PATH.
        let cfg = ConfigFile::parse(
            "[llm]\nendpoint = \"http://h:1\"\nmodel = \"m\"\ntimeout = 7\nno_think = true\n\
             api_key_env = \"PATH\"\n\
             [paths]\nschema = \"s.yaml\"\nstage = \"st\"\n\
             queue = \"q.jsonl\"\narchive = \"ar\"\n\
             [run]\nmax_chars = 4000\ndump_requests = true\nprompt = \"t\"\n\
             [prompts]\nt = \"p.md\"\n",
            Path::new("/kb"),
        )
        .unwrap();
        let s = parse_run(&[]).settings(&cfg).unwrap();
        if std::env::var_os("LLAMA_ENDPOINT").is_none() {
            assert_eq!(s.endpoint, "http://h:1");
        }
        if std::env::var_os("LLAMA_TIMEOUT").is_none() {
            assert_eq!(s.timeout, 7);
        }
        if std::env::var_os("LLAMA_API_KEY").is_none() {
            assert_eq!(s.api_key, std::env::var("PATH").ok());
        }
        assert_eq!(s.model, "m");
        assert!(s.no_think && s.dump_requests);
        assert_eq!(s.schema, PathBuf::from("/kb/s.yaml"));
        assert_eq!(s.prompt, PathBuf::from("/kb/p.md"));
        assert_eq!(s.stage_dir, PathBuf::from("/kb/st"));
        assert_eq!(s.new_terms_queue, PathBuf::from("/kb/q.jsonl"));
        assert_eq!(s.archive_dir, Some(PathBuf::from("/kb/ar")));
        assert_eq!(s.max_chars, 4000);
    }

    #[test]
    fn flag_beats_config() {
        let cfg = ConfigFile::parse(
            "[llm]\nmodel = \"file-model\"\n[run]\nmax_chars = 4000\n",
            Path::new(""),
        )
        .unwrap();
        let s = parse_run(&["--max-chars", "100", "--model", "cli-model"])
            .settings(&cfg)
            .unwrap();
        assert_eq!(s.max_chars, 100);
        assert_eq!(s.model, "cli-model");
    }

    #[test]
    fn defaults_without_config() {
        let s = parse_run(&[]).settings(&ConfigFile::default()).unwrap();
        if std::env::var_os("LLAMA_ENDPOINT").is_none() {
            assert_eq!(s.endpoint, "http://127.0.0.1:8080");
        }
        assert_eq!(s.model, "local-model");
        assert_eq!(s.max_chars, 8000);
        assert_eq!(s.prompt, PathBuf::from(".kb-meta/pipeline/prompt.md"));
        assert_eq!(s.schema, PathBuf::from(".kb-meta/pipeline/schema.yaml"));
        assert_eq!(s.stage_dir, PathBuf::from("stage"));
        assert_eq!(
            s.new_terms_queue,
            PathBuf::from(".kb-meta/vocab/new_terms.jsonl")
        );
        assert_eq!(s.archive_dir, None);
        assert!(!s.no_think && !s.dump_requests);
    }

    #[test]
    fn cli_paths_stay_cwd_relative_defaults_follow_root() {
        let cfg = ConfigFile::parse("", Path::new("/kb")).unwrap();
        let s = parse_run(&["--stage-dir", "out"]).settings(&cfg).unwrap();
        assert_eq!(s.stage_dir, PathBuf::from("out"));
        assert_eq!(s.prompt, PathBuf::from("/kb/.kb-meta/pipeline/prompt.md"));
        assert_eq!(
            s.new_terms_queue,
            PathBuf::from("/kb/.kb-meta/vocab/new_terms.jsonl")
        );
    }

    #[test]
    fn input_defaults_to_inbox_and_dumps_to_meta() {
        let cfg = ConfigFile::parse("", Path::new("/kb")).unwrap();
        let s = parse_run(&[]).settings(&cfg).unwrap();
        assert_eq!(s.input, PathBuf::from("/kb/inbox"));
        assert_eq!(s.dumps_dir, PathBuf::from("/kb/.kb-meta/pipeline/dumps"));
        let cfg = ConfigFile::parse("[paths]\ninbox = \"in\"\ndumps = \"d\"\n", Path::new("/kb"))
            .unwrap();
        let s = parse_run(&[]).settings(&cfg).unwrap();
        assert_eq!(s.input, PathBuf::from("/kb/in"));
        assert_eq!(s.dumps_dir, PathBuf::from("/kb/d"));
        let s = parse_run(&["-i", "x.md"]).settings(&cfg).unwrap();
        assert_eq!(s.input, PathBuf::from("x.md"));
    }

    #[test]
    fn prompt_flag_beats_run_prompt_beats_default() {
        let cfg = ConfigFile::parse(
            "[run]\nprompt = \"a\"\n[prompts]\na = \"a.md\"\nb = \"b.md\"\n",
            Path::new("/kb"),
        )
        .unwrap();
        assert_eq!(
            parse_run(&[]).settings(&cfg).unwrap().prompt,
            PathBuf::from("/kb/a.md")
        );
        assert_eq!(
            parse_run(&["--prompt", "b"]).settings(&cfg).unwrap().prompt,
            PathBuf::from("/kb/b.md")
        );
    }

    #[test]
    fn engine_defaults_to_llama_flag_beats_config_unknown_is_error() {
        let d = ConfigFile::default();
        assert_eq!(parse_run(&[]).settings(&d).unwrap().engine, "llama");
        let cfg = ConfigFile::parse(
            "[llm]\nengine = \"codex\"\nmodel = \"local\"\n",
            Path::new(""),
        )
        .unwrap();
        let s = parse_run(&[]).settings(&cfg).unwrap();
        assert_eq!(s.engine, "codex");
        assert_eq!(s.agent_model, None, "llm.model is llama's, not codex's");
        let s = parse_run(&["--engine", "llama", "-m", "x"])
            .settings(&cfg)
            .unwrap();
        assert_eq!(
            (s.engine.as_str(), s.agent_model.as_deref()),
            ("llama", Some("x"))
        );
        let cfg = ConfigFile::parse("[llm]\nengine = \"opencode\"\n", Path::new("")).unwrap();
        let s = parse_run(&["-m", "opencode/x-free"]).settings(&cfg).unwrap();
        assert_eq!(
            (s.engine.as_str(), s.agent_model.as_deref()),
            ("opencode", Some("opencode/x-free"))
        );
        assert_eq!(
            parse_run(&["--engine", "opencode"])
                .settings(&ConfigFile::default())
                .unwrap()
                .engine,
            "opencode"
        );
        let err = try_parse_run(&["--engine", "gpt"])
            .err()
            .unwrap()
            .to_string();
        assert!(err.contains("invalid value 'gpt'"), "{err}");
        assert!(
            err.contains("possible values: llama, codex, opencode, reply"),
            "{err}"
        );
    }

    #[test]
    fn unknown_prompt_alias_is_error() {
        let cfg = ConfigFile::parse("[prompts]\na = \"a.md\"\n", Path::new("/kb")).unwrap();
        let err = parse_run(&["-p", "zz"])
            .settings(&cfg)
            .unwrap_err()
            .to_string();
        assert_eq!(err, "prompt \"zz\" not in [prompts]; known: a");
    }

    #[test]
    fn run_prompt_naming_unknown_alias_is_error() {
        let cfg = ConfigFile::parse("[run]\nprompt = \"zz\"\n", Path::new("/kb")).unwrap();
        let err = parse_run(&[]).settings(&cfg).unwrap_err().to_string();
        assert_eq!(err, "prompt \"zz\" not in [prompts]; known: default");
    }

    #[test]
    fn missing_input_is_error_naming_path() {
        let tmp = TempDir::new("run-noinbox");
        let cfg = ConfigFile::parse("", tmp.path()).unwrap();
        let vocab = VocabFile {
            tags: vec![],
            rejected: vec![],
        };
        let err = parse_run(&[])
            .settings(&cfg)
            .unwrap()
            .run(vocab)
            .unwrap_err()
            .to_string();
        assert!(err.contains("inbox") && err.contains("not found"), "{err}");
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
        let input = tmp.path().join("inbox");
        let ok = tmp.write("inbox/ok.md", "");
        let skip = tmp.write("inbox/skip.md", "");
        let bad = tmp.write("inbox/bad.md", "");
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
