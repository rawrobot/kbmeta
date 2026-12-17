//! `retag`: sort existing notes' tag terms against the current vocabulary.
//!
//! Run it after `vocab-apply` (candidates the vocabulary now knows become
//! tags) or on notes from older tools (their `topics`, `technologies` and
//! `languages` lists become tags or candidates, and the keys go away).
//!
//! Per note:
//! - `tags` hold vocabulary terms only: known spellings become canonical
//!   (no evidence check: a tag on the note is a past decision), unknown
//!   tags become `x-candidates`, rejected ones go. Run the vocabulary
//!   review (`tag-audit --from`) first, or free-form tags all turn into
//!   candidates.
//! - `x-candidates` and the legacy lists are classified like a fresh `run`
//!   reply ([`CompiledVocab::classify`], evidence from the body, no caps):
//!   known terms join `tags`, the rest become `x-candidates`. Terms already
//!   in `tags` and rejected terms are dropped.
//! - Web clipper keys (`url`/`source_url`, `author`, `date_published`)
//!   become an OKF `sources` entry, as `run` makes for new notes, unless
//!   the note already has `sources`. Clipper keys with no OKF home
//!   ([`CLIPPER_KEYS`]: `source`, `filename`, `word_count`...) are removed.
//!
//! The review queue is not touched. A second run changes nothing.

use crate::pipeline::collect_markdown;
use crate::pipeline::stage::{CLIPPER_KEYS, clip_from_mapping, split_frontmatter};
use crate::vocab::mention::MentionText;
use crate::vocab::{CompiledVocab, VocabFile};
use anyhow::{Context, Result, bail};
use clap::Args;
use serde_yaml::{Mapping, Value};
use std::collections::HashSet;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

#[derive(Args)]
pub struct Retag {
    /// Notes to retag; folders are searched recursively for *.md
    #[arg(required = true)]
    paths: Vec<PathBuf>,

    /// Report what would change without writing
    #[arg(long)]
    dry_run: bool,
}

/// Keys whose terms are (re)classified. The first one found in a note is
/// where `x-candidates` is written; the others are removed.
const TERM_KEYS: [&str; 5] = [
    "x-candidates",
    "candidates",
    "topics",
    "technologies",
    "languages",
];

/// What happened to one note.
#[derive(Debug, PartialEq)]
enum Outcome {
    Retagged,
    Unchanged,
    NoFrontmatter,
}

impl Retag {
    pub fn run(self, vocab: VocabFile) -> Result<()> {
        self.execute(&vocab.compile(), &mut io::stdout())
    }

    /// Retag every note under `paths`; report changed notes and a count line.
    fn execute(self, vocab: &CompiledVocab, out: &mut dyn Write) -> Result<()> {
        let (mut changed, mut unchanged, mut skipped, mut failed) = (0, 0, 0, 0);
        let verb = if self.dry_run {
            "would retag"
        } else {
            "retagged"
        };
        for root in &self.paths {
            if !root.exists() {
                writeln!(out, "error  {}: not found", root.display())?;
                failed += 1;
                continue;
            }
            for note in collect_markdown(root, &[]) {
                match retag(&note, vocab, !self.dry_run) {
                    Ok(Outcome::Retagged) => {
                        changed += 1;
                        writeln!(out, "{verb}  {}", note.display())?;
                    }
                    Ok(Outcome::Unchanged) => unchanged += 1,
                    Ok(Outcome::NoFrontmatter) => skipped += 1,
                    Err(e) => {
                        failed += 1;
                        writeln!(out, "error  {}: {e:#}", note.display())?;
                    }
                }
            }
        }
        writeln!(
            out,
            "{changed} {verb}, {unchanged} unchanged, {skipped} without frontmatter, {failed} failed"
        )?;
        if failed > 0 {
            bail!("{failed} note(s) could not be retagged");
        }
        Ok(())
    }
}

/// Retag one note; write it back only if `write` and something changed.
fn retag(path: &Path, vocab: &CompiledVocab, write: bool) -> Result<Outcome> {
    let text = fs::read_to_string(path).context("cannot read")?;
    let Some((fm, body)) = split_frontmatter(&text) else {
        return Ok(Outcome::NoFrontmatter);
    };
    let header: Mapping = serde_yaml::from_str(fm).context("invalid frontmatter")?;
    let new = retag_header(&header, vocab, &MentionText::new(body));
    if new == header {
        return Ok(Outcome::Unchanged);
    }
    if write {
        let yaml = serde_yaml::to_string(&new)?;
        fs::write(path, format!("---\n{yaml}---\n{body}")).context("cannot write")?;
    }
    Ok(Outcome::Retagged)
}

/// The frontmatter with `tags` and `x-candidates` recomputed and the legacy
/// term keys removed. Other keys keep their order; `x-candidates` takes the
/// place of the first term key (else goes last), and `tags`, if the note had
/// none, goes after `description` (else after `title`, else last).
fn retag_header(header: &Mapping, vocab: &CompiledVocab, body: &MentionText) -> Mapping {
    // Existing tags: canonical if known. Unknown ones are classified with
    // the candidates below: they become candidates (rejected ones go),
    // and known tags inside a compound (`petalinux-cache`) are
    // found as `run` finds them.
    let mut tags: Vec<String> = Vec::new();
    let mut terms: Vec<String> = Vec::new();
    for tag in strings(header.get("tags")) {
        match vocab.resolve(&tag) {
            Some(canonical) if !tags.iter().any(|t| t == canonical) => {
                tags.push(canonical.to_string())
            }
            Some(_) => {}
            None => terms.push(tag), // rejected ones are dropped by classify
        }
    }
    terms.extend(TERM_KEYS.iter().flat_map(|k| strings(header.get(*k))));
    let sorted = vocab.classify(&terms, body, usize::MAX, usize::MAX);
    let mut have: HashSet<String> = tags.iter().cloned().collect();
    for tag in sorted.known {
        if have.insert(tag.clone()) {
            tags.push(tag);
        }
    }
    let candidates: Vec<String> = sorted
        .candidates
        .into_iter()
        .filter(|c| !have.contains(c))
        .collect();

    let had_tags = header.contains_key("tags");
    let tags_after = ["description", "title"]
        .into_iter()
        .find(|k| header.contains_key(*k));
    let as_list =
        |v: &[String]| Value::Sequence(v.iter().map(|s| Value::from(s.as_str())).collect());

    // Clipper keys: url + author become `sources` (unless the note has
    // one), placed after `verified`, else `generated`, else where the
    // first clipper key was. All clipper keys are removed.
    let mut sources = match header.contains_key("sources") {
        true => None,
        false => clip_from_mapping(header)
            .source
            .map(|s| serde_yaml::to_value([s]).expect("a source serializes")),
    };
    let sources_after = ["verified", "generated"]
        .into_iter()
        .find(|k| header.contains_key(*k));

    let mut out = Mapping::new();
    let mut candidates_done = false;
    for (key, value) in header {
        let name = key.as_str().unwrap_or_default();
        if CLIPPER_KEYS.contains(&name) {
            if sources_after.is_none()
                && let Some(s) = sources.take()
            {
                out.insert("sources".into(), s);
            }
            continue;
        }
        if TERM_KEYS.contains(&name) {
            if !candidates_done && !candidates.is_empty() {
                out.insert("x-candidates".into(), as_list(&candidates));
            }
            candidates_done = true;
            continue;
        }
        if name == "tags" {
            out.insert(key.clone(), as_list(&tags));
            continue;
        }
        out.insert(key.clone(), value.clone());
        if !had_tags && !tags.is_empty() && tags_after == Some(name) {
            out.insert("tags".into(), as_list(&tags));
        }
        if sources_after == Some(name)
            && let Some(s) = sources.take()
        {
            out.insert("sources".into(), s);
        }
    }
    if !had_tags && !tags.is_empty() && tags_after.is_none() {
        out.insert("tags".into(), as_list(&tags));
    }
    if !candidates_done && !candidates.is_empty() {
        out.insert("x-candidates".into(), as_list(&candidates));
    }
    out
}

/// A frontmatter list of strings; a single string counts as one item.
/// Non-string items are ignored.
fn strings(v: Option<&Value>) -> Vec<String> {
    match v {
        Some(Value::Sequence(items)) => items
            .iter()
            .filter_map(Value::as_str)
            .map(str::to_string)
            .collect(),
        Some(Value::String(s)) => vec![s.clone()],
        _ => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_util::TempDir;

    fn vocab() -> CompiledVocab {
        let v: VocabFile = serde_yaml::from_str(
            r#"
tags:
  - canonical: sqlite
    kind: tool
    aliases: [SQLite, sqlite3]
  - canonical: version-control
    aliases: [git-workflow]
  - canonical: rust
    kind: language
rejected:
  - term: misc
    reason: too vague
"#,
        )
        .unwrap();
        v.compile()
    }

    fn header(yaml: &str) -> Mapping {
        serde_yaml::from_str(yaml).unwrap()
    }

    fn keys(m: &Mapping) -> Vec<&str> {
        m.keys().map(|k| k.as_str().unwrap()).collect()
    }

    #[test]
    fn legacy_lists_become_tags_or_candidates_and_go_away() {
        let h = header(
            "type: Note\ntitle: T\ndescription: D\ntags:\n- old-tag\n- sqlite3\n\
             topics:\n- git-workflow\n- old-tag\n- misc\ntechnologies:\n- rust\n- tokio\n\
             languages:\n- rust\ngenerated:\n  by: x\n  at: y\n",
        );
        // Body mentions no Rust: the `rust` language term has no evidence.
        let out = retag_header(&h, &vocab(), &MentionText::new("plain text"));
        assert_eq!(
            keys(&out),
            [
                "type",
                "title",
                "description",
                "tags",
                "x-candidates",
                "generated"
            ]
        );
        // sqlite3 canonicalized (existing tag: no evidence needed);
        // version-control known with no evidence needed (no kind).
        assert_eq!(strings(out.get("tags")), ["sqlite", "version-control"]);
        // old-tag: unknown tag demoted (once); misc: rejected; rust: no
        // evidence.
        assert_eq!(strings(out.get("x-candidates")), ["old-tag", "tokio"]);
    }

    #[test]
    fn candidate_the_vocab_now_knows_is_promoted() {
        let h = header("title: T\ntags:\n- a\nx-candidates:\n- rust\n- tokio\n");
        let out = retag_header(&h, &vocab(), &MentionText::new("```rust\nfn x() {}\n```"));
        assert_eq!(strings(out.get("tags")), ["rust"]);
        assert_eq!(strings(out.get("x-candidates")), ["a", "tokio"]);
    }

    #[test]
    fn unknown_tags_demoted_rejected_dropped_compound_split() {
        let h = header("title: T\ntags:\n- Misc\n- Free Form\n- sqlite-cache\n- sqlite\n");
        let out = retag_header(&h, &vocab(), &MentionText::new("uses SQLite"));
        // sqlite once (existing + found inside sqlite-cache).
        assert_eq!(strings(out.get("tags")), ["sqlite"]);
        assert_eq!(
            strings(out.get("x-candidates")),
            ["free-form", "sqlite-cache"]
        );
    }

    #[test]
    fn tags_key_added_after_description_and_empty_candidates_dropped() {
        let h = header("title: T\ndescription: D\ntopics:\n- version-control\nstatus: draft\n");
        let out = retag_header(&h, &vocab(), &MentionText::new(""));
        assert_eq!(keys(&out), ["title", "description", "tags", "status"]);
        assert_eq!(strings(out.get("tags")), ["version-control"]);
    }

    #[test]
    fn clipper_keys_become_sources_after_generated_and_go_away() {
        let h = header(
            "title: T\nurl: https://a.b\nauthor: Arham Ali\nsource: Medium\n\
             filename: x.md\nword_count: '9'\ngenerated:\n  by: p\n  at: t\nx-source_hash: h\n",
        );
        let out = retag_header(&h, &vocab(), &MentionText::new(""));
        assert_eq!(
            keys(&out),
            ["title", "generated", "sources", "x-source_hash"]
        );
        assert_eq!(out["sources"][0]["resource"], "https://a.b");
        assert_eq!(out["sources"][0]["title"], "T");
        assert_eq!(out["sources"][0]["author"], "human:arham-ali");
    }

    #[test]
    fn sources_go_where_clipper_keys_were_without_generated() {
        let h = header("title: T\nsource_url: https://a.b\nstatus: draft\n");
        let out = retag_header(&h, &vocab(), &MentionText::new(""));
        assert_eq!(keys(&out), ["title", "sources", "status"]);
    }

    #[test]
    fn existing_sources_kept_clipper_keys_still_dropped() {
        let h = header("title: T\nsources:\n- resource: r\nurl: https://other\nauthor: A\n");
        let out = retag_header(&h, &vocab(), &MentionText::new(""));
        assert_eq!(keys(&out), ["title", "sources"]);
        assert_eq!(out["sources"][0]["resource"], "r");
        // Author without url: nothing to attach it to, dropped.
        let out = retag_header(
            &header("title: T\nauthor: A\n"),
            &vocab(),
            &MentionText::new(""),
        );
        assert_eq!(keys(&out), ["title"]);
    }

    #[test]
    fn writes_once_then_unchanged_and_keeps_body() {
        let tmp = TempDir::new("retag");
        let note = "---\ntitle: T\ntags:\n- a\ntopics: [tokio]\n---\n\n# T\n\nbody\n";
        let p = tmp.write("kb/a.md", note);
        tmp.write("kb/plain.md", "# no frontmatter\n");
        let run = |dry_run| {
            let mut out = Vec::new();
            Retag {
                paths: vec![tmp.path().join("kb")],
                dry_run,
            }
            .execute(&vocab(), &mut out)
            .unwrap();
            String::from_utf8(out).unwrap()
        };

        let out = run(true);
        assert!(out.ends_with("1 would retag, 0 unchanged, 1 without frontmatter, 0 failed\n"));
        assert_eq!(
            fs::read_to_string(&p).unwrap(),
            note,
            "dry run writes nothing"
        );

        run(false);
        let text = fs::read_to_string(&p).unwrap();
        assert_eq!(
            text,
            "---\ntitle: T\ntags: []\nx-candidates:\n- a\n- tokio\n---\n\n# T\n\nbody\n"
        );

        let out = run(false);
        assert!(out.starts_with("0 retagged, 1 unchanged"), "{out}");
    }

    #[test]
    fn invalid_frontmatter_fails_others_still_retagged() {
        let tmp = TempDir::new("retag-bad");
        tmp.write("a.md", "---\ntitle: T\ntopics: [tokio]\n---\n");
        tmp.write("b.md", "---\n: : [\n---\n");
        let mut out = Vec::new();
        let r = Retag {
            paths: vec![tmp.path().into()],
            dry_run: false,
        }
        .execute(&vocab(), &mut out);
        let out = String::from_utf8(out).unwrap();
        assert!(r.is_err());
        assert!(out.contains("b.md: invalid frontmatter"), "{out}");
        assert!(out.contains("1 retagged"), "{out}");
    }
}
