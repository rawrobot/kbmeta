//! `vocab-apply`: apply a reviewed tag-audit reply to the vocabulary.
//!
//! Reads the reply, validates every line ([`crate::vocab::apply`]), then
//! rewrites `vocab.yaml` in its fixed layout, keeping the old file as
//! `<backups>/vocab-YYMMDD_HHMMSS.yaml` (`paths.backups`, default
//! `.kb-meta/vocab/backups`). Any invalid line stops the command before
//! anything is written. `--dry-run` prints the changes and a line diff
//! instead.

use crate::config::{ConfigFile, defaults, pick};
use crate::pipeline::stage::unique_path;
use crate::vocab::VocabFile;
use crate::vocab::apply::advice::parse_reply;
use crate::vocab::apply::plan::ApplyPlan;
use anyhow::{Context, Result, bail};
use chrono::Local;
use clap::Args;
use std::fs;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

#[derive(Args)]
pub struct VocabApply {
    /// Reply file from the reviewing LLM; `-` reads stdin
    reply: PathBuf,

    /// Show the changes and a diff of vocab.yaml without writing it
    #[arg(long)]
    dry_run: bool,
}

impl VocabApply {
    pub fn run(self, vocab: VocabFile, vocab_path: &Path, cfg: &ConfigFile) -> Result<()> {
        let backups = pick(None, cfg.paths.backups.clone(), cfg.at(defaults::BACKUPS));
        self.execute(
            vocab,
            vocab_path,
            &backups,
            &mut io::stdin(),
            &mut io::stdout(),
        )
    }

    /// The command with its streams injected (testable). `input` is read
    /// only when the reply is `-`. The old vocabulary is kept in `backups`.
    fn execute(
        self,
        vocab: VocabFile,
        vocab_path: &Path,
        backups: &Path,
        input: &mut dyn Read,
        out: &mut dyn Write,
    ) -> Result<()> {
        let reply = if self.reply.as_os_str() == "-" {
            let mut text = String::new();
            input
                .read_to_string(&mut text)
                .context("Failed to read stdin")?;
            text
        } else {
            fs::read_to_string(&self.reply)
                .with_context(|| format!("Failed to read reply {:?}", self.reply))?
        };
        let advice = match parse_reply(&reply) {
            Ok(advice) => advice,
            Err(errors) => {
                let lines: Vec<String> = errors.iter().map(ToString::to_string).collect();
                bail!(
                    "reply has invalid lines, nothing written:\n{}",
                    lines.join("\n")
                );
            }
        };
        let plan = match ApplyPlan::build(&vocab, &advice) {
            Ok(plan) => plan,
            Err(errors) => bail!("reply rejected, nothing written:\n{}", errors.join("\n")),
        };
        for change in &plan.changes {
            writeln!(out, "{change}")?;
        }

        let old_text = fs::read_to_string(vocab_path)
            .with_context(|| format!("Failed to read {:?}", vocab_path))?;
        let new = plan.apply(vocab);
        let new_text = new.render();
        // Self-check: what we write must load again.
        serde_yaml::from_str::<VocabFile>(&new_text)
            .context("internal error: rendered vocabulary does not parse")?;

        if self.dry_run {
            write!(out, "{}", line_diff(&old_text, &new_text))?;
        } else {
            let bak = backup_vocab(backups, &old_text)?;
            new.save(vocab_path)?;
            writeln!(
                out,
                "Written {} (old file: {})",
                vocab_path.display(),
                bak.display()
            )?;
        }
        writeln!(out, "{}", plan.summary())?;
        Ok(())
    }
}

/// Keep `old_text` as `<backups>/vocab-YYMMDD_HHMMSS.yaml` (local time;
/// `_2`, `_3`... when two writes share a second), creating the folder.
fn backup_vocab(backups: &Path, old_text: &str) -> Result<PathBuf> {
    fs::create_dir_all(backups)
        .with_context(|| format!("Failed to create backup folder {:?}", backups))?;
    let stem = format!("vocab-{}", Local::now().format("%y%m%d_%H%M%S"));
    let path = unique_path(backups, &stem, "yaml");
    fs::write(&path, old_text).with_context(|| format!("Failed to write {:?}", path))?;
    Ok(path)
}

/// Lines removed (`-`) and added (`+`) between `old` and `new`, in file
/// order; unchanged lines are left out.
fn line_diff(old: &str, new: &str) -> String {
    let old: Vec<&str> = old.lines().collect();
    let new: Vec<&str> = new.lines().collect();
    // lcs[i][j] = longest common subsequence of old[i..] and new[j..].
    let mut lcs = vec![vec![0usize; new.len() + 1]; old.len() + 1];
    for i in (0..old.len()).rev() {
        for j in (0..new.len()).rev() {
            lcs[i][j] = if old[i] == new[j] {
                lcs[i + 1][j + 1] + 1
            } else {
                lcs[i + 1][j].max(lcs[i][j + 1])
            };
        }
    }
    let mut out = String::new();
    let (mut i, mut j) = (0, 0);
    while i < old.len() || j < new.len() {
        if i < old.len() && j < new.len() && old[i] == new[j] {
            i += 1;
            j += 1;
        } else if i < old.len() && (j == new.len() || lcs[i + 1][j] >= lcs[i][j + 1]) {
            // Removals before additions on a tie, like diff(1).
            out.push_str(&format!("-{}\n", old[i]));
            i += 1;
        } else {
            out.push_str(&format!("+{}\n", new[j]));
            j += 1;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_util::TempDir;

    const VOCAB: &str = "tags:\n  - canonical: rust\n    kind: language\n";

    fn setup() -> (TempDir, PathBuf) {
        let dir = TempDir::new("vocab-apply");
        let path = dir.path().join("vocab.yaml");
        fs::write(&path, VOCAB).unwrap();
        (dir, path)
    }

    fn run(path: &Path, reply: &str, stdin: &str, dry_run: bool) -> Result<String> {
        let reply_path = if reply == "-" {
            PathBuf::from("-")
        } else {
            let p = path.with_file_name("reply.yaml");
            fs::write(&p, reply).unwrap();
            p
        };
        let cmd = VocabApply {
            reply: reply_path,
            dry_run,
        };
        let mut out = Vec::new();
        cmd.execute(
            VocabFile::load(path).unwrap(),
            path,
            &path.with_file_name("backups"),
            &mut stdin.as_bytes(),
            &mut out,
        )?;
        Ok(String::from_utf8(out).unwrap())
    }

    /// File names in the backups folder next to `path`; empty if absent.
    fn backups(path: &Path) -> Vec<String> {
        let Ok(dir) = fs::read_dir(path.with_file_name("backups")) else {
            return vec![];
        };
        let mut names: Vec<String> = dir
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn dry_run_writes_nothing() {
        let (_dir, path) = setup();
        let out = run(
            &path,
            "{action: add, canonical: rauc, kind: tool}",
            "",
            true,
        )
        .unwrap();
        assert!(out.contains("+  - canonical: rauc"), "{out}");
        assert!(out.contains("[VOCAB-APPLY] 1 added"), "{out}");
        assert_eq!(fs::read_to_string(&path).unwrap(), VOCAB);
        assert!(!path.with_file_name("backups").exists());
    }

    #[test]
    fn apply_writes_timestamped_backup_and_new_file() {
        let (_dir, path) = setup();
        let out = run(
            &path,
            "- {action: add, canonical: rauc, kind: tool}",
            "",
            false,
        )
        .unwrap();
        assert!(out.contains("add rauc [tool]"), "{out}");
        let names = backups(&path);
        assert_eq!(names.len(), 1, "{names:?}");
        let name = &names[0];
        assert!(
            name.starts_with("vocab-")
                && name.ends_with(".yaml")
                && name.len() == "vocab-YYMMDD_HHMMSS.yaml".len(),
            "{name}"
        );
        let backup = path.with_file_name("backups").join(name);
        assert_eq!(fs::read_to_string(backup).unwrap(), VOCAB);
        let v = VocabFile::load(&path).unwrap().compile();
        assert_eq!(v.resolve("rauc"), Some("rauc"));
        assert_eq!(v.resolve("rust"), Some("rust"));
    }

    #[test]
    fn invalid_reply_writes_nothing() {
        let (_dir, path) = setup();
        let err = run(
            &path,
            "{action: add, canonical: rauc, kind: tool}\n{action: alias, term: x, to: nope}",
            "",
            false,
        )
        .unwrap_err();
        assert!(format!("{err:#}").contains("line 2"), "{err:#}");
        assert_eq!(fs::read_to_string(&path).unwrap(), VOCAB);
        assert!(backups(&path).is_empty());
    }

    #[test]
    fn two_writes_in_one_second_keep_both_backups() {
        let (_dir, path) = setup();
        run(
            &path,
            "{action: add, canonical: rauc, kind: tool}",
            "",
            false,
        )
        .unwrap();
        run(
            &path,
            "{action: add, canonical: yocto, kind: tool}",
            "",
            false,
        )
        .unwrap();
        assert_eq!(backups(&path).len(), 2);
    }

    #[test]
    fn unparseable_reply_writes_nothing() {
        let (_dir, path) = setup();
        let err = run(&path, "{action: frob}", "", false).unwrap_err();
        assert!(format!("{err:#}").contains("line 1"), "{err:#}");
        assert_eq!(fs::read_to_string(&path).unwrap(), VOCAB);
    }

    #[test]
    fn reads_stdin_dash() {
        let (_dir, path) = setup();
        let out = run(&path, "-", "{action: skip, term: x}\n", true).unwrap();
        assert!(
            out.contains("[VOCAB-APPLY] 0 added, 0 aliases, 0 rejected, 1 skipped, 0 ignored"),
            "{out}"
        );
    }

    #[test]
    fn line_diff_marks_changes() {
        let d = line_diff("a\nb\nc\n", "a\nx\nc\nd\n");
        assert_eq!(d, "-b\n+x\n+d\n");
    }
}
