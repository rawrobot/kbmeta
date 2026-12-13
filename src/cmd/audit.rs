//! `audit`: report unknown and near-duplicate terms used across the KB.

use crate::config::ConfigFile;
use crate::vocab::VocabFile;
use anyhow::Result;
use clap::Args;
use std::path::PathBuf;

#[derive(Args)]
pub struct Audit {
    /// Knowledge-base folder to scan (recursively) for Markdown notes
    #[arg(short, long, default_value = "./kb")]
    kb_dir: PathBuf,

    /// Occurrences at which an unknown term is flagged [PROMOTE] instead of [WATCH]
    #[arg(short, long, default_value_t = 3)]
    min_count: usize,
}

impl Audit {
    pub fn run(self, vocab: VocabFile, _cfg: &ConfigFile) -> Result<()> {
        vocab.audit(&self.kb_dir, self.min_count)
    }
}
