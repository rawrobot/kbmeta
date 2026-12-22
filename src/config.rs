//! Knowledge-base root and its settings file `<root>/.kb-meta/config.toml`.
//!
//! Every durable file of a knowledge base (KB) lives in `<root>/.kb-meta/`.
//! The root is `--root`, else `KB_META_ROOT`, else the current directory;
//! without a `.kb-meta/` folder there every command except `init` fails.
//!
//! Every setting a command flag can set may also live in `config.toml`, so a
//! batch run is reproducible from the KB alone. Precedence, highest first:
//! **CLI flag > env var > config file > built-in default**. Clap already folds
//! "flag or env var" into one `Option`; [`pick`] then falls back to the file
//! and finally to the default from [`defaults`], made root-relative with
//! [`ConfigFile::at`].
//!
//! Relative paths in the file and the built-in defaults are resolved against
//! the KB root (not the `.kb-meta/` folder). Paths given on the command line
//! stay relative to the current directory.
//!
//! `[prompts]` lists the system prompts of `run` as `alias = "path"`;
//! `run --prompt <alias>` (else `run.prompt`, else `default`) picks one.
//!
//! The API key is never stored here: `[llm] api_key_env` names the
//! environment variable that holds it.

use crate::search::Exclude;
use anyhow::{Context, Result, bail};
use serde::Deserialize;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

/// Folder in the KB root holding every durable file of the KB.
pub const META_DIR: &str = ".kb-meta";
/// Settings file inside [`META_DIR`].
pub const CONFIG_FILE: &str = "config.toml";

/// Built-in defaults, one place per key. Path defaults are relative to the KB
/// root (see [`ConfigFile::at`]). Used by the commands and by the `config`
/// subcommand that prints the effective settings.
pub mod defaults {
    pub const VOCAB: &str = ".kb-meta/vocab/vocab.yaml";
    pub const ENGINE: &str = "llama";
    pub const ENDPOINT: &str = "http://127.0.0.1:8080";
    pub const MODEL: &str = "local-model";
    pub const TIMEOUT: u64 = 600;
    pub const INBOX: &str = "inbox";
    pub const STAGE: &str = "stage";
    pub const SCHEMA: &str = ".kb-meta/pipeline/schema.yaml";
    /// Path of the built-in prompt alias [`PROMPT_ALIAS`].
    pub const PROMPT: &str = ".kb-meta/pipeline/prompt.md";
    /// Alias `run` uses when neither `--prompt` nor `run.prompt` is given.
    pub const PROMPT_ALIAS: &str = "default";
    pub const DUMPS: &str = ".kb-meta/pipeline/dumps";
    pub const QUEUE: &str = ".kb-meta/vocab/new_terms.jsonl";
    pub const BACKUPS: &str = ".kb-meta/vocab/backups";
    pub const RUN_MAX_CHARS: usize = 8000;
    pub const TAG_AUDIT_MAX_CHARS: usize = 30000;
    pub const TAG_AUDIT_PROMPT: &str = ".kb-meta/vocab/tag_audit_prompt.md";
    pub const TAG_AUDIT_OUTPUT: &str = ".kb-meta/vocab/tag_audit_request.md";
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
    #[serde(default)]
    pub search: SearchSection,
    /// `[prompts]`: system prompts for `run`, by alias. Empty = the built-in
    /// list (see [`ConfigFile::prompt_list`]).
    #[serde(default)]
    pub prompts: BTreeMap<String, PathBuf>,
    /// The file these settings came from; `None` when no file was found.
    #[serde(skip)]
    pub origin: Option<PathBuf>,
    /// The KB root every relative path is resolved against.
    #[serde(skip)]
    pub root: PathBuf,
}

/// `[llm]`: how to reach the model server.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LlmSection {
    /// `llama`, `codex`, `opencode` or `reply`.
    pub engine: Option<String>,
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
    pub inbox: Option<PathBuf>,
    pub stage: Option<PathBuf>,
    pub archive: Option<PathBuf>,
    pub schema: Option<PathBuf>,
    pub queue: Option<PathBuf>,
    pub dumps: Option<PathBuf>,
    pub backups: Option<PathBuf>,
}

/// `[run]`: options of the batch command.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RunSection {
    pub max_chars: Option<usize>,
    pub dump_requests: Option<bool>,
    /// Alias from `[prompts]` used when `run` gets no `--prompt`.
    pub prompt: Option<String>,
}

/// `[tag_audit]`: options of the vocabulary review request builder.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TagAuditSection {
    pub max_chars: Option<usize>,
    pub prompt: Option<PathBuf>,
    pub output: Option<PathBuf>,
}

/// `[search]`: what recursive searches skip.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SearchSection {
    /// Glob patterns, relative ones against the KB root (see [`Exclude`]).
    #[serde(default)]
    pub exclude: Vec<String>,
}

impl ConfigFile {
    /// Load the settings of the KB at `root`: `<root>/.kb-meta/` must exist;
    /// `config.toml` in it is optional (missing = every key unset).
    pub fn load(root: &Path) -> Result<Self> {
        if !root.join(META_DIR).is_dir() {
            bail!(
                "no {META_DIR}/ in {}; run 'kb-meta init' or pass --root",
                root.display()
            );
        }
        let path = root.join(META_DIR).join(CONFIG_FILE);
        if !path.is_file() {
            return Ok(Self {
                root: root.to_path_buf(),
                ..Self::default()
            });
        }
        let text =
            fs::read_to_string(&path).with_context(|| format!("Failed to read {:?}", path))?;
        let mut cfg =
            Self::parse(&text, root).with_context(|| format!("Invalid config {:?}", path))?;
        cfg.origin = Some(path);
        Ok(cfg)
    }

    /// Parse TOML text and resolve every relative path against the KB
    /// `root`. An empty `root` leaves paths as written.
    pub fn parse(text: &str, root: &Path) -> Result<Self> {
        let mut cfg: Self = toml::from_str(text)?;
        cfg.root = root.to_path_buf();
        let p = &mut cfg.paths;
        let r = &mut cfg.tag_audit;
        for slot in [
            &mut cfg.vocab,
            &mut p.inbox,
            &mut p.stage,
            &mut p.archive,
            &mut p.schema,
            &mut p.queue,
            &mut p.dumps,
            &mut p.backups,
            &mut r.prompt,
            &mut r.output,
        ]
        .into_iter()
        .flatten()
        .chain(cfg.prompts.values_mut())
        {
            if slot.is_relative() {
                *slot = root.join(&*slot);
            }
        }
        cfg.search_exclude()?; // report a bad glob at load time
        Ok(cfg)
    }

    /// `[search].exclude` compiled against the KB root.
    pub fn search_exclude(&self) -> Result<Exclude> {
        Exclude::new(&self.root, &self.search.exclude)
    }

    /// A root-relative path such as a built-in default, resolved against the
    /// KB root.
    pub fn at(&self, rel: &str) -> PathBuf {
        self.root.join(rel)
    }

    /// The prompt aliases in effect: the file's `[prompts]` if non-empty
    /// (no merging), else the single built-in alias `default`.
    pub fn prompt_list(&self) -> BTreeMap<String, PathBuf> {
        if self.prompts.is_empty() {
            BTreeMap::from([(
                defaults::PROMPT_ALIAS.to_string(),
                self.at(defaults::PROMPT),
            )])
        } else {
            self.prompts.clone()
        }
    }

    /// Path of the prompt named `alias`; an unknown alias lists the known ones.
    pub fn prompt_path(&self, alias: &str) -> Result<PathBuf> {
        let list = self.prompt_list();
        match list.get(alias) {
            Some(path) => Ok(path.clone()),
            None => {
                let known: Vec<&str> = list.keys().map(String::as_str).collect();
                bail!(
                    "prompt \"{alias}\" not in [prompts]; known: {}",
                    known.join(", ")
                )
            }
        }
    }
}

/// The value that wins: the command line (flag or env var, already merged by
/// clap), else the config file, else the built-in default.
pub fn pick<T>(cli: Option<T>, file: Option<T>, default: T) -> T {
    cli.or(file).unwrap_or(default)
}

/// The commented example `config.toml` written by `kb-meta init`: every key
/// with its built-in default, commented out, under a one-line explanation.
/// Built from the same key list as `kb-meta config`, so it can't drift.
pub fn example_config() -> String {
    let mut out = String::from(
        "# kb-meta settings for this knowledge base.\n\
         # Every key is optional; the values shown are the built-in defaults.\n\
         # Precedence: command-line flag > env var > this file > default.\n\
         # Relative paths are relative to the knowledge-base root (the folder\n\
         # holding .kb-meta/), not to this file.\n",
    );
    let mut section = "";
    for e in ConfigFile::default().effective_with(|_| None) {
        let (sec, name) = e.key.split_once('.').unwrap_or(("", e.key));
        if sec != section {
            out.push_str(&format!("\n[{sec}]\n"));
            section = sec;
        }
        let value = e.value.as_deref().unwrap_or("(unset)");
        out.push_str(&format!("\n# {}\n# {name} = {value}\n", e.help));
    }
    out.push_str(
        "\n[prompts]\n\
         # System prompts for run, one per alias: name = \"path\". Pick one with\n\
         # run --prompt <alias>. Without entries here the only alias is\n\
         # default, pointing to .kb-meta/pipeline/prompt.md. Entries replace\n\
         # that list, so keep a default line if run.prompt is not set.\n\
         # default = \".kb-meta/pipeline/prompt.md\"\n\
         # tech = \".kb-meta/pipeline/prompts/tech.md\"\n\
         # article = \".kb-meta/pipeline/prompts/article.md\"\n",
    );
    out
}

/// Where an effective setting came from, for `kb-meta config`.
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

/// One line of `kb-meta config`: key (`section.name`), value as TOML text
/// (`None` = unset optional key) and its source.
#[derive(Debug, PartialEq, Eq)]
pub struct Effective {
    pub key: &'static str,
    pub value: Option<String>,
    pub source: Source,
    /// One-line explanation, used by the example config.
    pub help: &'static str,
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
        let one =
            |key, env_var: Option<&str>, file: Option<String>, default: Option<String>, help| {
                let from_env = env_var.and_then(&env);
                let (value, source) = match (from_env, file) {
                    (Some(v), _) => (Some(text(&v)), Source::Env),
                    (None, Some(v)) => (Some(v), Source::File),
                    (None, None) => (default, Source::Default),
                };
                Effective {
                    key,
                    value,
                    source,
                    help,
                }
            };
        let path = |p: &Option<PathBuf>| p.as_ref().map(|p| text(&p.display().to_string()));
        let def = |s: &str| Some(text(&s));
        vec![
            one(
                "vocab",
                None,
                path(&self.vocab),
                def(defaults::VOCAB),
                "controlled vocabulary (tags, aliases, rejected terms)",
            ),
            one(
                "llm.engine",
                None,
                self.llm.engine.as_ref().map(text),
                def(defaults::ENGINE),
                "LLM backend for run: llama (llama-server), codex (codex exec), opencode (opencode run) or reply (saved note.json)",
            ),
            one(
                "llm.endpoint",
                Some("LLAMA_ENDPOINT"),
                self.llm.endpoint.as_ref().map(text),
                def(defaults::ENDPOINT),
                "LLM server base URL (env LLAMA_ENDPOINT wins)",
            ),
            one(
                "llm.model",
                None,
                self.llm.model.as_ref().map(text),
                def(defaults::MODEL),
                "model identifier sent in the request",
            ),
            one(
                "llm.timeout",
                Some("LLAMA_TIMEOUT"),
                self.llm.timeout.map(|v| v.to_string()),
                Some(defaults::TIMEOUT.to_string()),
                "seconds to wait for one answer; 0 = no limit (env LLAMA_TIMEOUT wins)",
            ),
            one(
                "llm.no_think",
                None,
                self.llm.no_think.map(|v| v.to_string()),
                Some("false".into()),
                "switch off thinking of hybrid reasoning models (much faster)",
            ),
            one(
                "llm.api_key_env",
                None,
                self.llm.api_key_env.as_ref().map(text),
                None,
                "name of the env variable holding the API key (never the key itself)",
            ),
            one(
                "paths.inbox",
                None,
                path(&self.paths.inbox),
                def(defaults::INBOX),
                "input notes read by run",
            ),
            one(
                "paths.stage",
                None,
                path(&self.paths.stage),
                def(defaults::STAGE),
                "staged notes; disposable output",
            ),
            one(
                "paths.archive",
                None,
                path(&self.paths.archive),
                None,
                "move processed inbox notes here; unset = leave them in place",
            ),
            one(
                "paths.schema",
                None,
                path(&self.paths.schema),
                def(defaults::SCHEMA),
                "readable YAML schema of the metadata",
            ),
            one(
                "paths.queue",
                None,
                path(&self.paths.queue),
                def(defaults::QUEUE),
                "queue of proposed new vocabulary terms",
            ),
            one(
                "paths.dumps",
                None,
                path(&self.paths.dumps),
                def(defaults::DUMPS),
                "request dumps written by run --dump-requests",
            ),
            one(
                "paths.backups",
                None,
                path(&self.paths.backups),
                def(defaults::BACKUPS),
                "vocabulary backups, one file per write",
            ),
            one(
                "run.max_chars",
                None,
                self.run.max_chars.map(|v| v.to_string()),
                Some(defaults::RUN_MAX_CHARS.to_string()),
                "send longer documents as a digest; 0 = always whole",
            ),
            one(
                "run.dump_requests",
                None,
                self.run.dump_requests.map(|v| v.to_string()),
                Some("false".into()),
                "write each full LLM request to the dumps folder",
            ),
            one(
                "run.prompt",
                None,
                self.run.prompt.as_ref().map(text),
                def(defaults::PROMPT_ALIAS),
                "alias from [prompts] used when run gets no --prompt",
            ),
            one(
                "tag_audit.max_chars",
                None,
                self.tag_audit.max_chars.map(|v| v.to_string()),
                Some(defaults::TAG_AUDIT_MAX_CHARS.to_string()),
                "character budget of the whole review request; 0 = unlimited",
            ),
            one(
                "tag_audit.prompt",
                None,
                path(&self.tag_audit.prompt),
                def(defaults::TAG_AUDIT_PROMPT),
                "rules template placed at the top of the review request",
            ),
            one(
                "tag_audit.output",
                None,
                path(&self.tag_audit.output),
                def(defaults::TAG_AUDIT_OUTPUT),
                "where tag-audit writes the review request",
            ),
            one(
                "search.exclude",
                None,
                Some(text(&self.search.exclude)),
                Some("[]".into()),
                "glob patterns search skips (relative to KB root), e.g. \"**/index.md\"",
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
stage = "./st"
queue = "q.jsonl"
archive = "/abs/arch"
inbox = "in"
dumps = "d"
backups = "b"
[run]
max_chars = 4000
dump_requests = false
prompt = "tech"
[tag_audit]
max_chars = 9000
prompt = "tp.md"
output = "out.md"
[prompts]
tech = "t.md"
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
        assert_eq!(c.run.prompt.as_deref(), Some("tech"));
        assert_eq!(c.prompt_path("tech").unwrap(), PathBuf::from("/kb/t.md"));
        assert_eq!(c.paths.queue, Some(PathBuf::from("/kb/q.jsonl")));
        assert_eq!(c.paths.inbox, Some(PathBuf::from("/kb/in")));
        assert_eq!(c.paths.dumps, Some(PathBuf::from("/kb/d")));
        assert_eq!(c.paths.backups, Some(PathBuf::from("/kb/b")));
        assert_eq!(c.root, PathBuf::from("/kb"));
        assert_eq!(c.run.max_chars, Some(4000));
        assert_eq!(c.run.dump_requests, Some(false));
        assert_eq!(c.tag_audit.max_chars, Some(9000));
        assert_eq!(c.tag_audit.prompt, Some(PathBuf::from("/kb/tp.md")));
        assert_eq!(c.tag_audit.output, Some(PathBuf::from("/kb/out.md")));
    }

    #[test]
    fn relative_paths_resolve_against_root() {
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
    fn missing_meta_dir_is_error() {
        let dir = TempDir::new("cfg-nometa");
        let err = ConfigFile::load(dir.path()).unwrap_err().to_string();
        assert_eq!(
            err,
            format!(
                "no .kb-meta/ in {}; run 'kb-meta init' or pass --root",
                dir.path().display()
            )
        );
    }

    #[test]
    fn meta_dir_without_config_is_all_defaults() {
        let dir = TempDir::new("cfg-empty");
        fs::create_dir(dir.path().join(META_DIR)).unwrap();
        let c = ConfigFile::load(dir.path()).unwrap();
        assert!(c.origin.is_none());
        assert_eq!(c.root, dir.path());
        assert_eq!(
            c.prompt_path("default").unwrap(),
            dir.path().join(".kb-meta/pipeline/prompt.md")
        );
    }

    #[test]
    fn prompts_default_to_builtin_alias() {
        let c = ConfigFile::parse("", Path::new("/kb")).unwrap();
        assert_eq!(
            c.prompt_path("default").unwrap(),
            PathBuf::from("/kb/.kb-meta/pipeline/prompt.md")
        );
    }

    #[test]
    fn prompts_section_replaces_builtin_and_resolves_against_root() {
        let c = ConfigFile::parse(
            "[prompts]\ntech = \"p/tech.md\"\nabs = \"/x/a.md\"\n",
            Path::new("/kb"),
        )
        .unwrap();
        assert_eq!(
            c.prompt_path("tech").unwrap(),
            PathBuf::from("/kb/p/tech.md")
        );
        assert_eq!(c.prompt_path("abs").unwrap(), PathBuf::from("/x/a.md"));
        assert_eq!(
            c.prompt_path("default").unwrap_err().to_string(),
            "prompt \"default\" not in [prompts]; known: abs, tech"
        );
    }

    #[test]
    fn paths_prompt_key_is_rejected() {
        assert!(ConfigFile::parse("[paths]\nprompt = \"p.md\"\n", Path::new("")).is_err());
    }

    #[test]
    fn config_paths_resolve_against_root_not_meta_dir() {
        let dir = TempDir::new("cfg-root");
        dir.write(
            ".kb-meta/config.toml",
            "[paths]\ninbox = \"in\"\n[prompts]\nmine = \".kb-meta/p.md\"\n",
        );
        let c = ConfigFile::load(dir.path()).unwrap();
        assert_eq!(c.paths.inbox, Some(dir.path().join("in")));
        assert_eq!(
            c.prompt_path("mine").unwrap(),
            dir.path().join(".kb-meta/p.md")
        );
        assert_eq!(c.origin, Some(dir.path().join(".kb-meta/config.toml")));
    }

    #[test]
    fn invalid_file_error_names_the_file() {
        let dir = TempDir::new("cfg-bad");
        dir.write(".kb-meta/config.toml", "[llm]\nendpont = 1\n");
        let err = format!("{:#}", ConfigFile::load(dir.path()).unwrap_err());
        assert!(err.contains("config.toml"), "{err}");
    }

    #[test]
    fn bad_search_exclude_glob_fails_at_load() {
        let err = ConfigFile::parse("[search]\nexclude = [\"a/[b\"]\n", Path::new("/kb"))
            .unwrap_err()
            .to_string();
        assert!(err.contains("a/[b"), "{err}");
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
        assert_eq!(get("paths.inbox").value.as_deref(), Some("\"inbox\""));
        assert_eq!(
            get("paths.queue").value.as_deref(),
            Some("\".kb-meta/vocab/new_terms.jsonl\"")
        );
        assert_eq!(get("run.prompt").value.as_deref(), Some("\"default\""));
        assert!(eff.iter().all(|e| e.key != "paths.prompt"));
        assert!(eff.iter().all(|e| !e.help.is_empty()));
    }

    #[test]
    fn pick_prefers_cli_then_file_then_default() {
        assert_eq!(pick(Some(1), Some(2), 3), 1);
        assert_eq!(pick(None, Some(2), 3), 2);
        assert_eq!(pick(None, None, 3), 3);
    }

    #[test]
    fn example_config_parses_and_names_every_key() {
        let text = example_config();
        // All keys commented out: parses to an empty config.
        let c = ConfigFile::parse(&text, Path::new("/kb")).unwrap();
        assert!(c.paths.inbox.is_none() && c.llm.endpoint.is_none());
        for e in ConfigFile::default().effective_with(|_| None) {
            let name = e.key.rsplit('.').next().unwrap();
            assert!(text.contains(&format!("# {name} =")), "missing {}", e.key);
        }
        assert!(text.contains("# inbox = \"inbox\""), "{text}");
    }

    #[test]
    fn example_config_uncommented_is_valid() {
        // Uncommenting every key line must give a file the parser accepts
        // (catches a typo in a key or a badly quoted default).
        let text: String = example_config()
            .lines()
            .map(|l| match l.strip_prefix("# ") {
                Some(kv)
                    if kv.split_once(" = ").is_some_and(|(k, v)| {
                        k.chars().all(|c| c.is_ascii_lowercase() || c == '_') && v != "(unset)"
                    }) =>
                {
                    kv.to_string()
                }
                _ => l.to_string(),
            })
            .collect::<Vec<_>>()
            .join("\n");
        let c = ConfigFile::parse(&text, Path::new("/kb")).unwrap();
        assert_eq!(c.paths.inbox, Some(PathBuf::from("/kb/inbox")));
        assert_eq!(c.run.max_chars, Some(defaults::RUN_MAX_CHARS));
        assert_eq!(
            c.prompt_path("tech").unwrap(),
            PathBuf::from("/kb/.kb-meta/pipeline/prompts/tech.md")
        );
        // The alias `run` uses by default must survive uncommenting.
        assert_eq!(
            c.prompt_path(c.run.prompt.as_deref().unwrap()).unwrap(),
            PathBuf::from("/kb/.kb-meta/pipeline/prompt.md")
        );
    }
}
