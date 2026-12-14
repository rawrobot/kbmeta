//! Subcommands. Each one is its own type holding its parsed arguments, with
//! a `run()` method containing its logic. `main` only parses the CLI and
//! dispatches, so adding a command means a new file here plus one enum variant.

mod config;
mod ingest;
mod init;
mod prepare;
mod run;
mod search;
mod tag_audit;
mod vocab_apply;

pub use config::ShowConfig;
pub use ingest::Ingest;
pub use init::Init;
pub use prepare::Prepare;
pub use run::Run;
pub use search::Search;
pub use tag_audit::TagAudit;
pub use vocab_apply::VocabApply;

use crate::config::ConfigFile;
use crate::vocab::VocabFile;
use anyhow::Result;
use clap::Subcommand;
use std::path::Path;

#[derive(Subcommand)]
pub enum Command {
    /// Create .kb-meta/ with an example config.toml, and inbox/
    Init(Init),

    /// Print the JSON Schema sent to the LLM
    Prepare(Prepare),

    /// Normalize an existing LLM JSON response and write staged Markdown + YAML frontmatter
    Ingest(Ingest),

    /// Process a single Markdown file or an entire input folder via llama-server
    Run(Run),

    /// Find notes by tags: "+required -excluded optional"
    Search(Search),

    /// Build a request asking a powerful LLM for vocabulary advice on the
    /// candidates in the review queue
    TagAudit(TagAudit),

    /// Apply a tag-audit reply (add / alias / reject / skip lines) to the
    /// vocabulary; nothing is written if any line is invalid
    VocabApply(VocabApply),

    /// Print the effective settings (.kb-meta/config.toml, env vars, defaults)
    Config(ShowConfig),
}

impl Command {
    /// Execute the selected subcommand. Every command needs the controlled
    /// vocabulary, so `main` loads it once and hands it over here, together
    /// with its path (for `vocab-apply`, which rewrites it) and the settings
    /// file each command falls back to for missing flags.
    pub fn run(self, vocab: VocabFile, vocab_path: &Path, cfg: &ConfigFile) -> Result<()> {
        match self {
            Command::Init(_) => unreachable!("init runs before config and vocabulary load"),
            Command::Prepare(cmd) => cmd.run(cfg),
            Command::Ingest(cmd) => cmd.run(vocab, cfg),
            Command::Run(cmd) => cmd.run(vocab, cfg),
            Command::Search(cmd) => cmd.run(vocab, cfg),
            Command::TagAudit(cmd) => cmd.run(vocab, cfg),
            Command::VocabApply(cmd) => cmd.run(vocab, vocab_path, cfg),
            Command::Config(cmd) => cmd.run(cfg),
        }
    }
}
