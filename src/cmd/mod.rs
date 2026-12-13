//! Subcommands. Each one is its own type holding its parsed arguments, with
//! a `run()` method containing its logic. `main` only parses the CLI and
//! dispatches, so adding a command means a new file here plus one enum variant.

mod audit;
mod config;
mod ingest;
mod prepare;
mod run;
mod tag_audit;

pub use audit::Audit;
pub use config::ShowConfig;
pub use ingest::Ingest;
pub use prepare::Prepare;
pub use run::Run;
pub use tag_audit::TagAudit;

use crate::config::ConfigFile;
use crate::vocab::VocabFile;
use anyhow::Result;
use clap::Subcommand;

#[derive(Subcommand)]
pub enum Command {
    /// Print compact vocab prompt or dynamic JSON Schema for a Markdown file
    Prepare(Prepare),

    /// Normalize an existing LLM JSON response and write staged Markdown + YAML frontmatter
    Ingest(Ingest),

    /// Process a single Markdown file or an entire input folder via llama-server
    Run(Run),

    /// Scan KB directory for frequent new terms and near-duplicate aliases
    Audit(Audit),

    /// Build a request asking a powerful LLM for vocabulary advice on the
    /// candidates in the review queue
    TagAudit(TagAudit),

    /// Print the effective settings (okf-meta.toml, env vars, defaults)
    Config(ShowConfig),
}

impl Command {
    /// Execute the selected subcommand. Every command needs the controlled
    /// vocabulary, so `main` loads it once and hands it over here, together
    /// with the settings file each command falls back to for missing flags.
    pub fn run(self, vocab: VocabFile, cfg: &ConfigFile) -> Result<()> {
        match self {
            Command::Prepare(cmd) => cmd.run(vocab, cfg),
            Command::Ingest(cmd) => cmd.run(vocab, cfg),
            Command::Run(cmd) => cmd.run(vocab, cfg),
            Command::Audit(cmd) => cmd.run(vocab, cfg),
            Command::TagAudit(cmd) => cmd.run(vocab, cfg),
            Command::Config(cmd) => cmd.run(cfg),
        }
    }
}
