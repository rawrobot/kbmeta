mod cmd;
mod config;
mod pipeline;
mod search;
#[cfg(test)]
mod test_util;
mod vocab;

use anyhow::Result;
use clap::Parser;
use config::{ConfigFile, pick};
use std::path::PathBuf;
use vocab::VocabFile;

#[derive(Parser)]
#[command(name = "kb-meta", version, about = "Knowledge-base metadata CLI")]
struct Cli {
    /// Path to human-readable controlled vocabulary YAML
    /// [config: vocab; default: .kb-meta/vocab/vocab.yaml]
    #[arg(short, long, global = true)]
    vocab: Option<PathBuf>,

    /// Knowledge-base root holding .kb-meta/
    /// [env: KB_META_ROOT; default: current directory]
    #[arg(long, global = true, env = "KB_META_ROOT", default_value = ".")]
    root: PathBuf,

    #[command(subcommand)]
    command: cmd::Command,
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    // `init` creates `.kb-meta/`, so it must run without config or vocabulary.
    if let cmd::Command::Init(init) = cli.command {
        return init.run(&cli.root);
    }
    let cfg = ConfigFile::load(&cli.root)?;
    let vocab_path = pick(
        cli.vocab,
        cfg.vocab.clone(),
        cfg.at(config::defaults::VOCAB),
    );
    let vocab = VocabFile::load(&vocab_path)?;
    cli.command.run(vocab, &vocab_path, &cfg)
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::CommandFactory;

    #[test]
    fn cli_definition_is_valid() {
        // Catches clap misconfiguration (duplicate short flags, bad defaults...)
        // at test time instead of at the user's first invocation.
        Cli::command().debug_assert();
    }

    #[test]
    fn every_subcommand_parses() {
        for args in [
            &["kb-meta", "prepare", "-s", "schema.yaml"][..],
            &["kb-meta", "vocab-apply", "reply.yaml", "--dry-run"],
            &[
                "kb-meta",
                "ingest",
                "-d",
                "a.md",
                "-r",
                "resp.json",
                "--force",
            ],
            &[
                "kb-meta",
                "run",
                "-i",
                "inbox",
                "--archive-dir",
                "done",
                "--force",
                "--dump-requests",
                "--no-think",
                "--max-chars",
                "4000",
            ],
            &["kb-meta", "-v", "v.yaml", "config"],
            &["kb-meta", "--root", "/kb", "run", "-i", "inbox"],
            &["kb-meta", "config"],
            &["kb-meta", "run", "--prompt", "tech"],
            &["kb-meta", "init"],
            &["kb-meta", "--root", "/kb", "init"],
            &["kb-meta", "search", "+shell linux -windows", "kb", "stage"],
            &["kb-meta", "tag-audit", "--dump", "--max-chars", "5000"],
        ] {
            if let Err(e) = Cli::try_parse_from(args) {
                panic!("{args:?} failed to parse: {e}");
            }
        }
    }

    #[test]
    fn root_defaults_to_current_dir_and_flag_works_after_subcommand() {
        if std::env::var_os("KB_META_ROOT").is_none() {
            let cli = Cli::try_parse_from(["kb-meta", "config"]).unwrap();
            assert_eq!(cli.root, PathBuf::from("."));
        }
        let cli = Cli::try_parse_from(["kb-meta", "config", "--root", "/kb"]).unwrap();
        assert_eq!(cli.root, PathBuf::from("/kb"));
    }

    #[test]
    fn config_flag_is_gone() {
        assert!(Cli::try_parse_from(["kb-meta", "--config", "c.toml", "config"]).is_err());
    }

    #[test]
    fn global_vocab_flag_works_after_subcommand() {
        let cli = Cli::try_parse_from(["kb-meta", "config", "-v", "custom.yaml"]).unwrap();
        assert_eq!(cli.vocab, Some(PathBuf::from("custom.yaml")));
    }
}
