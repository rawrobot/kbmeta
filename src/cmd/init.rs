//! `init`: set up a knowledge base: `.kb-meta/` with a fully commented
//! example `config.toml`, and the `inbox/` folder. Never overwrites.
//!
//! No prompts, schema or vocabulary are shipped: copy them from an existing
//! knowledge base.

use crate::config::{CONFIG_FILE, META_DIR, defaults, example_config};
use anyhow::{Context, Result};
use clap::Args;
use std::fs;
use std::io::{self, Write};
use std::path::Path;

#[derive(Args)]
pub struct Init {}

impl Init {
    pub fn run(self, root: &Path) -> Result<()> {
        self.execute(root, &mut io::stdout())
    }

    /// The command with its output injected (testable).
    fn execute(self, root: &Path, out: &mut dyn Write) -> Result<()> {
        let meta = root.join(META_DIR);
        fs::create_dir_all(&meta).with_context(|| format!("Failed to create {:?}", meta))?;

        let config = meta.join(CONFIG_FILE);
        let shown = format!("{META_DIR}/{CONFIG_FILE}");
        if config.exists() {
            writeln!(out, "skipped {shown} (exists)")?;
        } else {
            fs::write(&config, example_config())
                .with_context(|| format!("Failed to write {:?}", config))?;
            writeln!(out, "created {shown}")?;
        }

        let inbox = root.join(defaults::INBOX);
        if inbox.exists() {
            writeln!(out, "skipped {}/ (exists)", defaults::INBOX)?;
        } else {
            fs::create_dir_all(&inbox).with_context(|| format!("Failed to create {:?}", inbox))?;
            writeln!(out, "created {}/", defaults::INBOX)?;
        }

        writeln!(
            out,
            "copy prompt.md and schema.yaml into {META_DIR}/pipeline/, \
             vocab.yaml and tag_audit_prompt.md into {META_DIR}/vocab/"
        )?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::ConfigFile;
    use crate::test_util::TempDir;

    #[test]
    fn creates_meta_config_and_inbox() {
        let tmp = TempDir::new("init");
        let mut out = Vec::new();
        Init {}.execute(tmp.path(), &mut out).unwrap();
        assert_eq!(
            fs::read_to_string(tmp.path().join(".kb-meta/config.toml")).unwrap(),
            example_config()
        );
        assert!(tmp.path().join("inbox").is_dir());
        ConfigFile::load(tmp.path()).unwrap();
    }

    #[test]
    fn never_overwrites() {
        let tmp = TempDir::new("init-twice");
        tmp.write(".kb-meta/config.toml", "[llm]\nmodel = \"mine\"\n");
        let mut out = Vec::new();
        Init {}.execute(tmp.path(), &mut out).unwrap();
        assert_eq!(
            fs::read_to_string(tmp.path().join(".kb-meta/config.toml")).unwrap(),
            "[llm]\nmodel = \"mine\"\n"
        );
        let out = String::from_utf8(out).unwrap();
        assert!(
            out.contains("skipped") && out.contains("config.toml"),
            "{out}"
        );
    }
}
