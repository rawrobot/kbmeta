//! `prepare`: print the JSON Schema that would be sent to the LLM, without
//! calling it.

use crate::config::{ConfigFile, defaults, pick};
use crate::vocab::VocabFile;
use anyhow::Result;
use clap::Args;
use std::path::PathBuf;

#[derive(Args)]
pub struct Prepare {
    /// Readable YAML schema template [config: paths.schema; default: schema.yaml]
    #[arg(short, long)]
    schema: Option<PathBuf>,
}

impl Prepare {
    /// Print the schema template as the JSON Schema the server receives.
    pub fn run(self, cfg: &ConfigFile) -> Result<()> {
        let path = pick(
            self.schema,
            cfg.paths.schema.clone(),
            defaults::SCHEMA.into(),
        );
        let schema = VocabFile::load_llm_schema(&path)?;
        println!("{}", serde_json::to_string_pretty(&schema)?);
        Ok(())
    }
}
