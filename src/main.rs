mod archive;
mod cmd;
mod config;
mod digest;
mod dump;
mod llama;
mod mention;
mod pipeline;
mod search;
mod stage;
mod tag_audit;
#[cfg(test)]
mod test_util;
mod vocab;
mod vocab_apply;

use anyhow::Result;
use clap::Parser;
use config::{ConfigFile, pick};
use std::path::PathBuf;
use vocab::VocabFile;

#[derive(Parser)]
#[command(name = "okf-meta", version, about = "OKF & Tolaria metadata CLI")]
struct Cli {
    /// Path to human-readable controlled vocabulary YAML
    /// [config: vocab; default: vocab.yaml]
    #[arg(short, long, global = true)]
    vocab: Option<PathBuf>,

    /// Settings file; without it ./okf-meta.toml is used when present
    #[arg(long, global = true)]
    config: Option<PathBuf>,

    #[command(subcommand)]
    command: cmd::Command,
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    let cfg = ConfigFile::load(cli.config.as_deref())?;
    let vocab_path = pick(cli.vocab, cfg.vocab.clone(), config::defaults::VOCAB.into());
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
            &["okf-meta", "prepare", "-s", "schema.yaml"][..],
            &["okf-meta", "vocab-apply", "reply.yaml", "--dry-run"],
            &[
                "okf-meta",
                "ingest",
                "-d",
                "a.md",
                "-r",
                "resp.json",
                "--force",
            ],
            &[
                "okf-meta",
                "run",
                "-i",
                "raw",
                "--archive-dir",
                "done",
                "--force",
                "--dump-requests",
                "--no-think",
                "--max-chars",
                "4000",
            ],
            &["okf-meta", "-v", "v.yaml", "config"],
            &["okf-meta", "--config", "c.toml", "run", "-i", "raw"],
            &["okf-meta", "config"],
            &["okf-meta", "search", "+shell linux -windows", "kb", "stage"],
            &["okf-meta", "tag-audit", "--dump", "--max-chars", "5000"],
        ] {
            if let Err(e) = Cli::try_parse_from(args) {
                panic!("{args:?} failed to parse: {e}");
            }
        }
    }

    #[test]
    fn global_vocab_flag_works_after_subcommand() {
        let cli = Cli::try_parse_from(["okf-meta", "config", "-v", "custom.yaml"]).unwrap();
        assert_eq!(cli.vocab, Some(PathBuf::from("custom.yaml")));
    }
}
