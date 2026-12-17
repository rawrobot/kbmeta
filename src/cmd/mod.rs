//! Subcommands. Each one is its own type holding its parsed arguments, with
//! a `run()` method containing its logic. `main` only parses the CLI and
//! dispatches, so adding a command means a new file here plus one enum variant.

mod config;
mod init;
mod mark_verified;
mod retag;
mod run;
mod search;
mod tag_audit;
mod vocab_apply;

pub use config::ShowConfig;
pub use init::Init;
pub use mark_verified::MarkVerified;
pub use retag::Retag;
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

    /// Process a single Markdown file or an entire input folder through an LLM
    /// engine (or saved replies) into staged notes
    Run(Run),

    /// Find notes by tags: "+required -excluded optional"
    Search(Search),

    /// Build a request asking a powerful LLM for vocabulary advice on the
    /// candidates in the review queue
    TagAudit(TagAudit),

    /// Apply a tag-audit reply (add / alias / reject / skip lines) to the
    /// vocabulary; nothing is written if any line is invalid
    VocabApply(VocabApply),

    /// Sort notes' candidates (and legacy topics/technologies/languages)
    /// against the current vocabulary: known terms become tags
    Retag(Retag),

    /// Record that you reviewed notes: append an OKF `verified` event
    /// (`by: human:<name>`, `at: now`) to each note's frontmatter
    MarkVerified(MarkVerified),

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
            Command::Run(cmd) => cmd.run(vocab, cfg),
            Command::Search(cmd) => cmd.run(vocab, cfg),
            Command::TagAudit(cmd) => cmd.run(vocab, cfg),
            Command::VocabApply(cmd) => cmd.run(vocab, vocab_path, cfg),
            Command::Retag(cmd) => cmd.run(vocab),
            Command::MarkVerified(cmd) => cmd.run(cfg),
            Command::Config(cmd) => cmd.run(cfg),
        }
    }
}
