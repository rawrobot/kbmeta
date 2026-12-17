//! `search`: find notes by metadata, e.g. `kb-meta search "+shell linux -windows" ~/kb`.

use crate::config::ConfigFile;
use crate::search::{Exclude, Query, search_excluding};
use crate::vocab::VocabFile;
use anyhow::{Result, bail};
use clap::Args;
use std::io::{self, Write};
use std::path::PathBuf;

#[derive(Args)]
pub struct Search {
    /// `+tag` required, `-tag` excluded (tags and candidates only); bare
    /// words rank results: most words matched first, then points for each
    /// word's best field: tag 4, title word 2,
    /// candidate 2, description word 1, plus 1 if another field matches too
    /// (with no `+tag`, at least one bare word must match). `word~` also
    /// accepts prefixes (`kube~` finds `kubernetes`) for fewer points.
    /// Synonyms from the vocabulary work: `bash` finds `shell`.
    query: String,

    /// Folders to search recursively [default: kb; [search].exclude globs always apply]
    dirs: Vec<PathBuf>,
}

impl Search {
    pub fn run(self, vocab: VocabFile, cfg: &ConfigFile) -> Result<()> {
        self.execute(&vocab, &cfg.search_exclude()?, &mut io::stdout())
    }

    /// Print one line per hit, `path — title  [tags]`, then a count line.
    fn execute(self, vocab: &VocabFile, exclude: &Exclude, out: &mut dyn Write) -> Result<()> {
        let compiled = vocab.compile();
        let query = Query::parse(&self.query, &compiled);
        if query.is_empty() {
            bail!("Empty query: give tags like \"+shell linux -windows\"");
        }
        let dirs = if self.dirs.is_empty() {
            vec![PathBuf::from("kb")]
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
        let result = search_excluding(&query, &dirs, exclude, &compiled);
        let total = query.optional.len();
        for hit in &result.hits {
            let title = hit.title.as_deref().unwrap_or("(no title)");
            // `2/3  8`: bare terms matched of all, then points.
            let rank = if total > 0 {
                format!("{}/{total}  {}", hit.terms, hit.score)
            } else {
                hit.score.to_string()
            };
            writeln!(
                out,
                "{rank}  {} — {}  [{}]",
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
        if result.unreadable > 0 || result.invalid_frontmatter > 0 {
            writeln!(
                out,
                "Skipped {} unreadable file(s), {} file(s) with missing or invalid frontmatter",
                result.unreadable, result.invalid_frontmatter
            )?;
        }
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
        cmd.execute(&vocab, &Exclude::default(), &mut out).unwrap();
        let out = String::from_utf8(out).unwrap();
        assert!(out.starts_with("1/1  2  "), "{out}");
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
            .execute(&VocabFile::default(), &Exclude::default(), &mut Vec::new())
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
        assert!(
            cmd.execute(&VocabFile::default(), &Exclude::default(), &mut Vec::new())
                .is_err()
        );
    }
}
