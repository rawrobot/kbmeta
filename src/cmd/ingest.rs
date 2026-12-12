//! `ingest`: stage a document using an LLM response obtained elsewhere
//! (pasted from a chat UI, produced by another tool, a test fixture...).

use crate::stage::Stage;
use crate::vocab::VocabFile;
use anyhow::{Context, Result};
use clap::Args;
use std::fs;
use std::io::{self, Read};
use std::path::PathBuf;

#[derive(Args)]
pub struct Ingest {
    /// Source Markdown document the response describes
    #[arg(short, long)]
    doc: PathBuf,

    /// File with the LLM's JSON response; read from stdin when omitted
    #[arg(short, long)]
    response: Option<PathBuf>,

    /// Output directory for processed Markdown notes
    #[arg(short, long, default_value = "./stage")]
    stage_dir: PathBuf,

    /// JSONL queue file for proposed new vocabulary terms
    #[arg(long, default_value = "./stage/new_terms.jsonl")]
    new_terms_queue: PathBuf,

    /// Stage the document even if identical source text is already staged
    #[arg(long)]
    force: bool,
}

impl Ingest {
    pub fn run(self, vocab: VocabFile) -> Result<()> {
        let md = fs::read_to_string(&self.doc)
            .with_context(|| format!("Failed to read {:?}", self.doc))?;
        let mut stage = Stage::open(&self.stage_dir, &self.new_terms_queue)?;

        // Same duplicate rule as `run`: identical source text is staged once.
        // Checked before the response is read, and the message names the
        // existing note so the user can inspect it or rerun with --force.
        if !self.force
            && let Some(existing) = stage.find_source(&md)
        {
            println!(
                "Already staged: {} (use --force to stage again)",
                existing.display()
            );
            return Ok(());
        }

        let raw_json = self.read_response()?;
        let out = stage.ingest(&raw_json, &md, &vocab.compile())?;
        println!("Staged: {}", out.display());
        Ok(())
    }

    /// The LLM response from `--response`, or all of stdin if not given.
    fn read_response(&self) -> Result<String> {
        match &self.response {
            Some(path) => {
                fs::read_to_string(path).with_context(|| format!("Failed to read {:?}", path))
            }
            None => {
                let mut buf = String::new();
                io::stdin()
                    .read_to_string(&mut buf)
                    .context("Failed to read LLM response from stdin")?;
                Ok(buf)
            }
        }
    }
}
