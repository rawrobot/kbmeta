//! `prepare`: inspect what would be sent to the LLM, without calling it.

use crate::config::{ConfigFile, defaults, pick};
use crate::vocab::VocabFile;
use anyhow::{Context, Result};
use clap::Args;
use std::fs;
use std::path::PathBuf;

#[derive(Args)]
pub struct Prepare {
    /// Markdown document to build the compact vocabulary prompt for
    #[arg(short, long)]
    doc: PathBuf,

    /// Readable YAML schema template [config: paths.schema; default: schema.yaml]
    #[arg(short, long)]
    schema: Option<PathBuf>,

    /// Print the vocab-filled JSON Schema instead of the prompt
    #[arg(long)]
    json_schema: bool,
}

impl Prepare {
    /// Print either the filled JSON Schema (`--json-schema`) or the compact
    /// vocabulary block that `run` would add to the system prompt for `--doc`.
    /// Handy for checking prompt size and vocab matches by hand.
    pub fn run(self, vocab: VocabFile, cfg: &ConfigFile) -> Result<()> {
        if self.json_schema {
            let path = pick(
                self.schema,
                cfg.paths.schema.clone(),
                defaults::SCHEMA.into(),
            );
            let schema = vocab.load_llm_schema(&path)?;
            println!("{}", serde_json::to_string_pretty(&schema)?);
        } else {
            let md = fs::read_to_string(&self.doc)
                .with_context(|| format!("Failed to read {:?}", self.doc))?;
            println!("{}", vocab.compact_prompt(&md));
        }
        Ok(())
    }
}
