//! Optional settings file `okf-meta.toml`.
//!
//! Every setting a command flag can set may also live here, so a batch run is
//! reproducible from one file kept next to the knowledge base. Precedence,
//! highest first: **CLI flag > env var > config file > built-in default**.
//! Clap already folds "flag or env var" into one `Option`; [`pick`] then falls
//! back to the file and finally to the default from [`defaults`].
//!
//! Relative paths in the file are resolved against the file's own folder, so
//! `okf-meta --config ~/kb/okf-meta.toml run ...` works from any directory.
//! Paths given on the command line stay relative to the current directory.
//!
//! The API key is never stored here: `[llm] api_key_env` names the
//! environment variable that holds it.

use anyhow::{Context, Result, bail};
use serde::Deserialize;
use std::fs;
use std::path::{Path, PathBuf};

/// File looked up in the current directory when `--config` is not given.
pub const DEFAULT_CONFIG: &str = "okf-meta.toml";

/// Built-in defaults, one place per key. Used by the commands and by the
/// `config` subcommand that prints the effective settings.
pub mod defaults {
    pub const VOCAB: &str = "vocab.yaml";
    pub const ENDPOINT: &str = "http://127.0.0.1:8080";
    pub const MODEL: &str = "local-model";
    pub const TIMEOUT: u64 = 600;
    pub const SCHEMA: &str = "schema.yaml";
    pub const PROMPT: &str = "prompt.md";
    pub const STAGE: &str = "./stage";
    pub const QUEUE: &str = "./stage/new_terms.jsonl";
    pub const RUN_MAX_CHARS: usize = 8000;
    pub const TAG_AUDIT_MAX_CHARS: usize = 30000;
    pub const TAG_AUDIT_PROMPT: &str = "tag_audit_prompt.md";
    pub const TAG_AUDIT_OUTPUT: &str = "./stage/tag_audit_request.md";
}

/// The whole file. Every key is optional; unknown keys are an error so a
/// typo (`endpont`) is reported instead of silently ignored.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConfigFile {
    pub vocab: Option<PathBuf>,
    #[serde(default)]
    pub llm: LlmSection,
    #[serde(default)]
    pub paths: PathsSection,
    #[serde(default)]
    pub run: RunSection,
    #[serde(default)]
    pub tag_audit: TagAuditSection,
    /// The file these settings came from; `None` when no file was found.
    #[serde(skip)]
    pub origin: Option<PathBuf>,
}

/// `[llm]`: how to reach the model server.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LlmSection {
    pub endpoint: Option<String>,
    pub model: Option<String>,
    /// Seconds to wait for one answer; 0 = no limit.
    pub timeout: Option<u64>,
    pub no_think: Option<bool>,
    /// Name of the environment variable holding the API key (never the key).
    pub api_key_env: Option<String>,
}

/// `[paths]`: files and folders shared by several commands.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PathsSection {
    pub schema: Option<PathBuf>,
    pub prompt: Option<PathBuf>,
    pub stage: Option<PathBuf>,
    pub queue: Option<PathBuf>,
    pub archive: Option<PathBuf>,
}

/// `[run]`: options of the batch command.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RunSection {
    pub max_chars: Option<usize>,
    pub vocab_hint: Option<bool>,
    pub dump_requests: Option<bool>,
}

/// `[tag_audit]`: options of the vocabulary review request builder.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TagAuditSection {
    pub max_chars: Option<usize>,
    pub prompt: Option<PathBuf>,
    pub output: Option<PathBuf>,
}

impl ConfigFile {
    /// Load the settings: `explicit` (from `--config`) must exist; without it
    /// `./okf-meta.toml` is used if present, otherwise all keys are unset.
    pub fn load(explicit: Option<&Path>) -> Result<Self> {
        Self::load_from(Path::new(""), explicit)
    }

    /// [`ConfigFile::load`] with the folder searched for the default file
    /// given explicitly (testable without changing the process's cwd).
    fn load_from(dir: &Path, explicit: Option<&Path>) -> Result<Self> {
        let path = match explicit {
            Some(p) if !p.is_file() => bail!("Config file {:?} not found", p),
            Some(p) => p.to_path_buf(),
            None => {
                let p = dir.join(DEFAULT_CONFIG);
                if !p.is_file() {
                    return Ok(Self::default());
                }
                p
            }
        };
        let text =
            fs::read_to_string(&path).with_context(|| format!("Failed to read {:?}", path))?;
        let base = path.parent().unwrap_or(Path::new(""));
        let mut cfg =
            Self::parse(&text, base).with_context(|| format!("Invalid config {:?}", path))?;
        cfg.origin = Some(path);
        Ok(cfg)
    }

    /// Parse TOML text and resolve every relative path against `base_dir`
    /// (the folder of the file). An empty `base_dir` leaves paths as written.
    pub fn parse(text: &str, base_dir: &Path) -> Result<Self> {
        let mut cfg: Self = toml::from_str(text)?;
        let p = &mut cfg.paths;
        let r = &mut cfg.tag_audit;
        for slot in [
            &mut cfg.vocab,
            &mut p.schema,
            &mut p.prompt,
            &mut p.stage,
            &mut p.queue,
            &mut p.archive,
            &mut r.prompt,
            &mut r.output,
        ] {
            if let Some(path) = slot.as_mut()
                && path.is_relative()
            {
                *path = base_dir.join(&*path);
            }
        }
        Ok(cfg)
    }
}

/// The value that wins: the command line (flag or env var, already merged by
/// clap), else the config file, else the built-in default.
pub fn pick<T>(cli: Option<T>, file: Option<T>, default: T) -> T {
    cli.or(file).unwrap_or(default)
}

/// Where an effective setting came from, for `okf-meta config`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    Env,
    File,
    Default,
}

impl Source {
    pub fn as_str(self) -> &'static str {
        match self {
            Source::Env => "env",
            Source::File => "file",
            Source::Default => "default",
        }
    }
}

/// One line of `okf-meta config`: key (`section.name`), value as TOML text
/// (`None` = unset optional key) and its source.
#[derive(Debug, PartialEq, Eq)]
pub struct Effective {
    pub key: &'static str,
    pub value: Option<String>,
    pub source: Source,
}

impl ConfigFile {
    /// Every key with the value a command would use when no flag is given:
    /// env var (only for keys clap reads from one), else file, else default.
    pub fn effective(&self) -> Vec<Effective> {
        self.effective_with(|var| std::env::var(var).ok())
    }

    /// [`ConfigFile::effective`] with the environment injected (testable).
    fn effective_with(&self, env: impl Fn(&str) -> Option<String>) -> Vec<Effective> {
        fn text<T: std::fmt::Debug>(v: &T) -> String {
            format!("{v:?}") // strings and paths come out quoted, numbers/bools bare
        }
        let one = |key, env_var: Option<&str>, file: Option<String>, default: Option<String>| {
            let from_env = env_var.and_then(&env);
            let (value, source) = match (from_env, file) {
                (Some(v), _) => (Some(text(&v)), Source::Env),
                (None, Some(v)) => (Some(v), Source::File),
                (None, None) => (default, Source::Default),
            };
            Effective { key, value, source }
        };
        let path = |p: &Option<PathBuf>| p.as_ref().map(|p| text(&p.display().to_string()));
        let def = |s: &str| Some(text(&s));
        vec![
            one("vocab", None, path(&self.vocab), def(defaults::VOCAB)),
            one(
                "llm.endpoint",
                Some("LLAMA_ENDPOINT"),
                self.llm.endpoint.as_ref().map(text),
                def(defaults::ENDPOINT),
            ),
            one(
                "llm.model",
                None,
                self.llm.model.as_ref().map(text),
                def(defaults::MODEL),
            ),
            one(
                "llm.timeout",
                Some("LLAMA_TIMEOUT"),
                self.llm.timeout.map(|v| v.to_string()),
                Some(defaults::TIMEOUT.to_string()),
            ),
            one(
                "llm.no_think",
                None,
                self.llm.no_think.map(|v| v.to_string()),
                Some("false".into()),
            ),
            one(
                "llm.api_key_env",
                None,
                self.llm.api_key_env.as_ref().map(text),
                None,
            ),
            one(
                "paths.schema",
                None,
                path(&self.paths.schema),
                def(defaults::SCHEMA),
            ),
            one(
                "paths.prompt",
                None,
                path(&self.paths.prompt),
                def(defaults::PROMPT),
            ),
            one(
                "paths.stage",
                None,
                path(&self.paths.stage),
                def(defaults::STAGE),
            ),
            one(
                "paths.queue",
                None,
                path(&self.paths.queue),
                def(defaults::QUEUE),
            ),
            one("paths.archive", None, path(&self.paths.archive), None),
            one(
                "run.max_chars",
                None,
                self.run.max_chars.map(|v| v.to_string()),
                Some(defaults::RUN_MAX_CHARS.to_string()),
            ),
            one(
                "run.vocab_hint",
                None,
                self.run.vocab_hint.map(|v| v.to_string()),
                Some("false".into()),
            ),
            one(
                "run.dump_requests",
                None,
                self.run.dump_requests.map(|v| v.to_string()),
                Some("false".into()),
            ),
            one(
                "tag_audit.max_chars",
                None,
                self.tag_audit.max_chars.map(|v| v.to_string()),
                Some(defaults::TAG_AUDIT_MAX_CHARS.to_string()),
            ),
            one(
                "tag_audit.prompt",
                None,
                path(&self.tag_audit.prompt),
                def(defaults::TAG_AUDIT_PROMPT),
            ),
            one(
                "tag_audit.output",
                None,
                path(&self.tag_audit.output),
                def(defaults::TAG_AUDIT_OUTPUT),
            ),
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_util::TempDir;

    const FULL: &str = r#"
vocab = "v.yaml"
[llm]
endpoint = "http://h:1"
model = "m"
timeout = 5
no_think = true
api_key_env = "MY_KEY"
[paths]
schema = "s.yaml"
prompt = "p.md"
stage = "./st"
queue = "q.jsonl"
archive = "/abs/arch"
[run]
max_chars = 4000
vocab_hint = true
dump_requests = false
[tag_audit]
max_chars = 9000
prompt = "tp.md"
output = "out.md"
"#;

    #[test]
    fn full_file_sets_every_key() {
        let c = ConfigFile::parse(FULL, Path::new("/kb")).unwrap();
        assert_eq!(c.vocab, Some(PathBuf::from("/kb/v.yaml")));
        assert_eq!(c.llm.endpoint.as_deref(), Some("http://h:1"));
        assert_eq!(c.llm.model.as_deref(), Some("m"));
        assert_eq!(c.llm.timeout, Some(5));
        assert_eq!(c.llm.no_think, Some(true));
        assert_eq!(c.llm.api_key_env.as_deref(), Some("MY_KEY"));
        assert_eq!(c.paths.schema, Some(PathBuf::from("/kb/s.yaml")));
        assert_eq!(c.paths.prompt, Some(PathBuf::from("/kb/p.md")));
        assert_eq!(c.paths.queue, Some(PathBuf::from("/kb/q.jsonl")));
        assert_eq!(c.run.max_chars, Some(4000));
        assert_eq!(c.run.vocab_hint, Some(true));
        assert_eq!(c.run.dump_requests, Some(false));
        assert_eq!(c.tag_audit.max_chars, Some(9000));
        assert_eq!(c.tag_audit.prompt, Some(PathBuf::from("/kb/tp.md")));
        assert_eq!(c.tag_audit.output, Some(PathBuf::from("/kb/out.md")));
    }

    #[test]
    fn relative_paths_resolve_against_file_dir() {
        let c = ConfigFile::parse(FULL, Path::new("../kb")).unwrap();
        assert_eq!(c.paths.stage, Some(PathBuf::from("../kb/st")));
        // Absolute paths are kept as written.
        assert_eq!(c.paths.archive, Some(PathBuf::from("/abs/arch")));
        // An empty base (file in the current directory) changes nothing.
        let c = ConfigFile::parse(FULL, Path::new("")).unwrap();
        assert_eq!(c.paths.stage, Some(PathBuf::from("./st")));
    }

    #[test]
    fn unknown_key_is_error() {
        let err = ConfigFile::parse("[llm]\nendpont = \"x\"\n", Path::new(""))
            .unwrap_err()
            .to_string();
        assert!(err.contains("endpont"), "{err}");
        assert!(ConfigFile::parse("[nope]\n", Path::new("")).is_err());
    }

    #[test]
    fn missing_default_file_is_empty() {
        let dir = TempDir::new("cfg-none");
        let c = ConfigFile::load_from(dir.path(), None).unwrap();
        assert!(c.origin.is_none());
        assert!(c.llm.endpoint.is_none());
    }

    #[test]
    fn default_file_is_found_and_resolved() {
        let dir = TempDir::new("cfg-default");
        dir.write(DEFAULT_CONFIG, "[paths]\nstage = \"st\"\n");
        let c = ConfigFile::load_from(dir.path(), None).unwrap();
        assert_eq!(c.paths.stage, Some(dir.path().join("st")));
        assert_eq!(c.origin, Some(dir.path().join(DEFAULT_CONFIG)));
    }

    #[test]
    fn missing_explicit_file_is_error() {
        let dir = TempDir::new("cfg-explicit");
        let missing = dir.path().join("nope.toml");
        assert!(ConfigFile::load_from(dir.path(), Some(&missing)).is_err());
    }

    #[test]
    fn invalid_file_error_names_the_file() {
        let dir = TempDir::new("cfg-bad");
        let p = dir.write("bad.toml", "[llm]\nendpont = 1\n");
        let err = format!(
            "{:#}",
            ConfigFile::load_from(dir.path(), Some(&p)).unwrap_err()
        );
        assert!(err.contains("bad.toml"), "{err}");
    }

    #[test]
    fn effective_reports_source() {
        let c = ConfigFile::parse(
            "[run]
max_chars = 4000
",
            Path::new(""),
        )
        .unwrap();
        let eff = c.effective_with(|var| (var == "LLAMA_TIMEOUT").then(|| "9".to_string()));
        let get = |k: &str| eff.iter().find(|e| e.key == k).unwrap();
        assert_eq!(get("run.max_chars").value.as_deref(), Some("4000"));
        assert_eq!(get("run.max_chars").source, Source::File);
        assert_eq!(get("llm.model").value.as_deref(), Some("\"local-model\""));
        assert_eq!(get("llm.model").source, Source::Default);
        assert_eq!(get("llm.timeout").source, Source::Env);
        assert_eq!(get("paths.archive").value, None);
    }

    #[test]
    fn pick_prefers_cli_then_file_then_default() {
        assert_eq!(pick(Some(1), Some(2), 3), 1);
        assert_eq!(pick(None, Some(2), 3), 2);
        assert_eq!(pick(None, None, 3), 3);
    }
}
