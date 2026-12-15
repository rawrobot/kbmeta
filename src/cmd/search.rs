//! `search`: find notes by metadata, e.g. `okf-meta search "+shell linux -windows" ~/kb`.

use crate::config::ConfigFile;
use crate::search::{Query, search};
use crate::vocab::VocabFile;
use anyhow::{Result, bail};
use clap::Args;
use std::io::{self, Write};
use std::path::PathBuf;

#[derive(Args)]
pub struct Search {
    /// `+tag` required, `-tag` excluded (tags and candidates only); bare
    /// words rank results by their best field: tag 4, title word 2,
    /// candidate 2, description word 1, plus 1 if another field matches too
    /// (with no `+tag`, at least one bare word must match). `word~` also
    /// accepts prefixes (`kube~` finds `kubernetes`) for fewer points.
    /// Synonyms from the vocabulary work: `bash` finds `shell`.
    query: String,

    /// Folders to search recursively [default: .]
    dirs: Vec<PathBuf>,
}

impl Search {
    pub fn run(self, vocab: VocabFile, _cfg: &ConfigFile) -> Result<()> {
        self.execute(&vocab, &mut io::stdout())
    }

    /// Print one line per hit, `path — title  [tags]`, then a count line.
    fn execute(self, vocab: &VocabFile, out: &mut dyn Write) -> Result<()> {
        let compiled = vocab.compile();
        let query = Query::parse(&self.query, &compiled);
        if query.is_empty() {
            bail!("Empty query: give tags like \"+shell linux -windows\"");
        }
        let dirs = if self.dirs.is_empty() {
            vec![PathBuf::from(".")]
        } else {
            self.dirs
        };
        if let Some(missing) = dirs.iter().find(|d| !d.is_dir()) {
            bail!(
                "Folder not found: {} (the whole query, +tag and -tag included, \
                 goes in one quoted argument)",
                missing.display()
            );
        }
        let result = search(&query, &dirs, &compiled);
        for hit in &result.hits {
            let title = hit.title.as_deref().unwrap_or("(no title)");
            writeln!(
                out,
                "{}  {} — {}  [{}]",
                hit.score,
                hit.path.display(),
                title,
                hit.matches.join(" ")
            )?;
        }
        writeln!(
            out,
            "{} of {} notes matched",
            result.hits.len(),
            result.scanned
        )?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_util::TempDir;

    #[test]
    fn prints_hits_and_count() {
        let tmp = TempDir::new("search-cmd");
        tmp.write("n.md", "---\ntitle: Note\ntags: [bash]\n---\n");
        tmp.write("m.md", "---\ntitle: Other\ntags: [go]\n---\n");
        let vocab: VocabFile =
            serde_yaml::from_str("tags:\n  - canonical: shell\n    aliases: [bash]\n").unwrap();
        let cmd = Search {
            query: "+shell note".into(),
            dirs: vec![tmp.path().into()],
        };
        let mut out = Vec::new();
        cmd.execute(&vocab, &mut out).unwrap();
        let out = String::from_utf8(out).unwrap();
        assert!(out.starts_with("2  "), "{out}");
        assert!(out.contains("n.md — Note  [tag:shell title:note]"), "{out}");
        assert!(out.ends_with("1 of 2 notes matched\n"), "{out}");
    }

    #[test]
    fn missing_folder_is_an_error_naming_it() {
        let tmp = TempDir::new("search-missing");
        let cmd = Search {
            query: "systemd".into(),
            dirs: vec![tmp.path().into(), "+tag:systemd".into()],
        };
        let err = cmd
            .execute(&VocabFile::default(), &mut Vec::new())
            .unwrap_err()
            .to_string();
        assert!(err.contains("+tag:systemd"), "{err}");
        assert!(err.contains("one quoted argument"), "{err}");
    }

    #[test]
    fn empty_query_is_an_error() {
        let cmd = Search {
            query: " + - ".into(),
            dirs: vec![],
        };
        assert!(cmd.execute(&VocabFile::default(), &mut Vec::new()).is_err());
    }
}
