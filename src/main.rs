mod archive;
mod llama;
mod pipeline;
mod stage;
#[cfg(test)]
mod test_util;
mod vocab;

use anyhow::{Context, Result};
use archive::Archive;
use clap::{Parser, Subcommand};
use llama::LlamaServer;
use pipeline::{Outcome, Pipeline};
use stage::Stage;
use std::fs;
use std::io::{self, Read};
use std::path::PathBuf;
use std::time::Duration;
use vocab::VocabFile;

/// Whole-request timeout for one llama-server call, generation included.
const LLAMA_TIMEOUT: Duration = Duration::from_secs(120);

#[derive(Parser)]
#[command(name = "okf-meta", version, about = "OKF & Tolaria metadata CLI")]
struct Cli {
    /// Path to human-readable controlled vocabulary YAML
    #[arg(short, long, default_value = "vocab.yaml", global = true)]
    vocab: PathBuf,

    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// Print compact vocab prompt or dynamic JSON Schema for a Markdown file
    Prepare {
        #[arg(short, long)]
        doc: PathBuf,
        #[arg(short, long, default_value = "schema.yaml")]
        schema: PathBuf,
        #[arg(long)]
        json_schema: bool,
    },

    /// Normalize an existing LLM JSON response and write staged Markdown + YAML frontmatter
    Ingest {
        #[arg(short, long)]
        doc: PathBuf,
        #[arg(short, long)]
        response: Option<PathBuf>,
        #[arg(short, long, default_value = "./stage")]
        stage_dir: PathBuf,
        #[arg(long, default_value = "./stage/new_terms.jsonl")]
        new_terms_queue: PathBuf,
        /// Stage the document even if identical source text is already staged
        #[arg(long)]
        force: bool,
    },

    /// Process a single Markdown file or an entire input folder via llama-server
    Run {
        /// Path to a single .md file OR a folder containing .md files
        #[arg(short, long)]
        input: PathBuf,

        /// Base system prompt file
        #[arg(short, long, default_value = "prompt.md")]
        prompt: PathBuf,

        /// Readable YAML schema template
        #[arg(short, long, default_value = "schema.yaml")]
        schema: PathBuf,

        /// llama.cpp server base URL (also reads LLAMA_ENDPOINT env var)
        #[arg(long, env = "LLAMA_ENDPOINT", default_value = "http://127.0.0.1:8080")]
        endpoint: String,

        /// Optional API key if llama-server was started with --api-key
        #[arg(long, env = "LLAMA_API_KEY")]
        api_key: Option<String>,

        /// Model identifier sent in request payload
        #[arg(short, long, default_value = "local-model")]
        model: String,

        /// Output directory for processed Markdown notes
        #[arg(long, default_value = "./stage")]
        stage_dir: PathBuf,

        /// JSONL queue file for proposed new vocabulary terms
        #[arg(long, default_value = "./stage/new_terms.jsonl")]
        new_terms_queue: PathBuf,

        /// Move processed source files into an archive folder (optional)
        #[arg(long)]
        archive_dir: Option<PathBuf>,

        /// Re-process files whose exact content is already staged
        #[arg(long)]
        force: bool,
    },

    /// Scan KB directory for frequent new terms and near-duplicate aliases
    Audit {
        #[arg(short, long, default_value = "./kb")]
        kb_dir: PathBuf,
        #[arg(short, long, default_value_t = 3)]
        min_count: usize,
    },
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    let vocab_file = VocabFile::load(&cli.vocab)?;

    match cli.command {
        Commands::Prepare {
            doc,
            schema,
            json_schema,
        } => {
            if json_schema {
                let compiled = vocab_file.load_llm_schema(&schema)?;
                println!("{}", serde_json::to_string_pretty(&compiled)?);
            } else {
                let md = fs::read_to_string(&doc)
                    .with_context(|| format!("Failed to read {:?}", doc))?;
                println!("{}", vocab_file.compact_prompt(&md));
            }
        }

        Commands::Ingest {
            doc,
            response,
            stage_dir,
            new_terms_queue,
            force,
        } => {
            let md =
                fs::read_to_string(&doc).with_context(|| format!("Failed to read {:?}", doc))?;
            let mut stage = Stage::open(&stage_dir, &new_terms_queue)?;

            // Same duplicate rule as `run`: identical source text is staged once.
            // Checked before the response is read, and the message names the
            // existing note so the user can inspect it or rerun with --force.
            if !force && let Some(existing) = stage.find_source(&md) {
                println!(
                    "Already staged: {} (use --force to stage again)",
                    existing.display()
                );
                return Ok(());
            }

            let raw_json = match response {
                Some(path) => fs::read_to_string(&path)
                    .with_context(|| format!("Failed to read {:?}", path))?,
                None => {
                    let mut buf = String::new();
                    io::stdin().read_to_string(&mut buf)?;
                    buf
                }
            };
            let out = stage.ingest(&raw_json, &md, &vocab_file.compile())?;
            println!("Staged: {}", out.display());
        }

        Commands::Run {
            input,
            prompt,
            schema,
            endpoint,
            api_key,
            model,
            stage_dir,
            new_terms_queue,
            archive_dir,
            force,
        } => {
            let base_prompt = fs::read_to_string(&prompt)
                .with_context(|| format!("Failed to read {:?}", prompt))?;
            let json_schema = vocab_file.load_llm_schema(&schema)?;
            let llama = LlamaServer::new(&endpoint, api_key, model, LLAMA_TIMEOUT)?;
            let stage = Stage::open(&stage_dir, &new_terms_queue)?;
            let archive = archive_dir
                .as_deref()
                .map(|dir| Archive::new(dir, &input))
                .transpose()?;

            // Never read our own output folders back in as input.
            let mut excluded = vec![stage.dir()];
            if let Some(a) = &archive {
                excluded.push(a.dir());
            }
            let files = pipeline::collect_markdown(&input, &excluded);

            if files.is_empty() {
                println!("No .md files found to process.");
                return Ok(());
            }

            let mut pipeline =
                Pipeline::new(vocab_file, base_prompt, json_schema, llama, stage, force);

            let mut staged = 0usize;
            let mut skipped = 0usize;
            let mut failed = 0usize;
            // Files that were handled fine but could not be moved to the archive.
            let mut archive_warnings = 0usize;

            for file in &files {
                match pipeline.process(file) {
                    Ok(Outcome::Staged(out)) => {
                        staged += 1;
                        println!("[OK]   {} -> {}", file.display(), out.display());
                    }
                    Ok(Outcome::AlreadyStaged(existing)) => {
                        skipped += 1;
                        println!(
                            "[SKIP] {} (already staged as {})",
                            file.display(),
                            existing.display()
                        );
                    }
                    Err(e) => {
                        failed += 1;
                        eprintln!("[ERR]  {}: {:#}", file.display(), e);
                        continue; // failed files stay in the input folder for a retry
                    }
                }

                // Archive both freshly staged and already-staged files. The
                // second case covers a source whose archiving failed in an
                // earlier run: it is cleaned up now instead of lingering forever.
                // Archive errors are warnings, never `?`: one unmovable file
                // must not abort the rest of the batch.
                if let Some(archive) = &archive
                    && let Err(e) = archive.store(file)
                {
                    archive_warnings += 1;
                    eprintln!("[WARN] not archived {}: {:#}", file.display(), e);
                }
            }

            println!(
                "\nBatch complete: {} staged, {} skipped (already staged), {} failed (total: {})",
                staged,
                skipped,
                failed,
                files.len()
            );
            if archive_warnings > 0 {
                println!(
                    "Archive warnings: {} file(s) could not be moved to the archive",
                    archive_warnings
                );
            }
        }

        Commands::Audit { kb_dir, min_count } => {
            vocab_file.audit(&kb_dir, min_count)?;
        }
    }

    Ok(())
}
