mod pipeline;
mod vocab;

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use reqwest::blocking::Client;
use std::fs;
use std::io::{self, Read};
use std::path::PathBuf;
use std::time::Duration;
use vocab::{CompiledVocab, VocabFile};
use walkdir::WalkDir;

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
                let compiled = pipeline::load_llm_schema(&schema, &vocab_file)?;
                println!("{}", serde_json::to_string_pretty(&compiled)?);
            } else {
                let md = fs::read_to_string(&doc)
                    .with_context(|| format!("Failed to read {:?}", doc))?;
                println!("{}", pipeline::build_compact_prompt(&vocab_file, &md));
            }
        }

        Commands::Ingest {
            doc,
            response,
            stage_dir,
            new_terms_queue,
        } => {
            let md =
                fs::read_to_string(&doc).with_context(|| format!("Failed to read {:?}", doc))?;
            let raw_json = match response {
                Some(path) => fs::read_to_string(&path)
                    .with_context(|| format!("Failed to read {:?}", path))?,
                None => {
                    let mut buf = String::new();
                    io::stdin().read_to_string(&mut buf)?;
                    buf
                }
            };
            let compiled = CompiledVocab::new(&vocab_file);
            let out =
                pipeline::ingest_response(&raw_json, &md, &compiled, &stage_dir, &new_terms_queue)?;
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
        } => {
            let base_prompt = fs::read_to_string(&prompt)
                .with_context(|| format!("Failed to read {:?}", prompt))?;
            let json_schema = pipeline::load_llm_schema(&schema, &vocab_file)?;
            let compiled_vocab = CompiledVocab::new(&vocab_file);

            let client = Client::builder()
                .timeout(Duration::from_secs(120))
                .build()?;

            let files: Vec<PathBuf> = if input.is_dir() {
                let mut found: Vec<PathBuf> = WalkDir::new(&input)
                    .into_iter()
                    .filter_map(Result::ok)
                    .filter(|e| e.file_type().is_file())
                    .filter(|e| e.path().extension().and_then(|s| s.to_str()) == Some("md"))
                    .map(|e| e.into_path())
                    .collect();
                found.sort();
                found
            } else {
                vec![input.clone()]
            };

            if files.is_empty() {
                println!("No .md files found to process.");
                return Ok(());
            }

            if let Some(ref arch) = archive_dir {
                fs::create_dir_all(arch)?;
            }

            let mut ok_count = 0usize;
            let mut err_count = 0usize;
            // Files that were staged successfully but could not be archived.
            let mut archive_err_count = 0usize;

            for file_path in &files {
                let result: Result<PathBuf> = (|| {
                    let md = fs::read_to_string(file_path)
                        .with_context(|| format!("Failed to read {:?}", file_path))?;
                    let compact_vocab = pipeline::build_compact_prompt(&vocab_file, &md);

                    let raw_json = pipeline::call_llama_server(
                        &client,
                        &endpoint,
                        api_key.as_deref(),
                        &model,
                        &base_prompt,
                        &compact_vocab,
                        &md,
                        &json_schema,
                    )?;

                    pipeline::ingest_response(
                        &raw_json,
                        &md,
                        &compiled_vocab,
                        &stage_dir,
                        &new_terms_queue,
                    )
                })();

                match result {
                    Ok(out_path) => {
                        ok_count += 1;
                        println!("[OK]  {} -> {}", file_path.display(), out_path.display());

                        // Archiving is best-effort and happens only after the note is
                        // safely staged. A failure here must NOT use `?`: that used
                        // to abort the whole batch, skip the remaining files and drop
                        // the summary. Now it's reported per file and counted
                        // separately, because the note itself was produced fine. The
                        // source stays in the input folder, so the next run
                        // reprocesses it and creates a `_2` duplicate in the stage
                        // folder. The user should be aware of that.
                        if let Some(ref arch) = archive_dir {
                            let dest = pipeline::archive_destination(file_path, &input, arch);
                            if let Err(e) = pipeline::move_file(file_path, &dest) {
                                archive_err_count += 1;
                                eprintln!(
                                    "[WARN] staged but not archived {}: {:#}",
                                    file_path.display(),
                                    e
                                );
                            }
                        }
                    }
                    Err(e) => {
                        err_count += 1;
                        eprintln!("[ERR] {}: {:#}", file_path.display(), e);
                    }
                }
            }

            println!(
                "\nBatch complete: {} succeeded, {} failed (total: {})",
                ok_count,
                err_count,
                files.len()
            );
            if archive_err_count > 0 {
                println!(
                    "Archive warnings: {} staged file(s) could not be moved to the archive",
                    archive_err_count
                );
            }
        }

        Commands::Audit { kb_dir, min_count } => {
            vocab::run_audit(&kb_dir, &vocab_file, min_count)?;
        }
    }

    Ok(())
}
