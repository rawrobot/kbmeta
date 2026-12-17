//! Reading the review queue `new_terms.jsonl`.

use crate::pipeline::collect_markdown;
use crate::pipeline::stage::split_frontmatter;
use crate::vocab::{CompiledVocab, tag_slug};
use anyhow::{Context, Result};
use serde::Deserialize;
use serde_json::Value;
use std::fs;
use std::path::Path;

/// One document's candidates, as the latest queue line for it says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueueEntry {
    /// `source_hash`, or `legacy:<line number>` for old lines without one.
    pub key: String,
    /// Staged note's file name (legacy lines: `source_doc`).
    pub note: String,
    pub title: Option<String>,
    pub description: Option<String>,
    /// Candidate tags as slugs, deduped, in line order.
    pub candidates: Vec<String>,
}

/// The queue after reading: one entry per document, plus counters for the
/// stats line.
#[derive(Debug, Default)]
pub struct ReviewQueue {
    /// Documents in the order of their last queue line.
    pub entries: Vec<QueueEntry>,
    /// Non-blank lines read.
    pub lines: usize,
    /// Lines replaced by a later line for the same document (`run --force`).
    pub superseded: usize,
    /// 1-based numbers of lines that could not be parsed (skipped).
    pub bad_lines: Vec<usize>,
}

/// Every key any line shape can have. Which shape a line is gets decided in
/// code, so a half-broken line is reported instead of guessed.
#[derive(Deserialize)]
struct RawLine {
    source_hash: Option<String>,
    note: Option<String>,
    title: Option<String>,
    description: Option<String>,
    /// A list (tags-only lines) or a per-field object (four-field lines).
    candidates: Option<Value>,
    // Oldest shape (before candidates).
    source_doc: Option<String>,
    new_terms: Option<Value>,
}

/// Title or description as one display line: whitespace runs (newlines
/// included) become one space; blank text becomes `None`, so the note name
/// stands in for an empty title.
fn one_line(text: Option<String>) -> Option<String> {
    let joined = text?.split_whitespace().collect::<Vec<_>>().join(" ");
    (!joined.is_empty()).then_some(joined)
}

/// Every string in `value`: the value itself if it is a list, or the lists
/// under each key of an object (`{"tags":[…],"topics":[…]}`), in key order
/// tags, topics, technologies, languages. `None` for any other shape.
fn flatten(value: &Value) -> Option<Vec<String>> {
    let strings = |v: &Value| -> Option<Vec<String>> {
        v.as_array()?
            .iter()
            .map(|x| x.as_str().map(str::to_string))
            .collect()
    };
    match value {
        Value::Array(_) => strings(value),
        Value::Object(map) => {
            let mut out = Vec::new();
            for key in ["tags", "topics", "technologies", "languages"] {
                if let Some(list) = map.get(key) {
                    out.extend(strings(list)?);
                }
            }
            Some(out)
        }
        _ => None,
    }
}

impl RawLine {
    /// Turn into an entry, or `None` if the line matches no shape.
    fn into_entry(self, line_no: usize) -> Option<QueueEntry> {
        let (key, note, terms) = match (self.source_hash, &self.candidates) {
            (Some(hash), Some(c)) => (hash, self.note.unwrap_or_default(), flatten(c)?),
            _ => (
                format!("legacy:{line_no}"),
                self.source_doc?,
                flatten(self.new_terms.as_ref()?)?,
            ),
        };
        let mut candidates: Vec<String> = Vec::new();
        for slug in terms.iter().map(|t| tag_slug(t)) {
            if !slug.is_empty() && !candidates.contains(&slug) {
                candidates.push(slug);
            }
        }
        Some(QueueEntry {
            key,
            note,
            title: one_line(self.title),
            description: one_line(self.description),
            candidates,
        })
    }
}

impl ReviewQueue {
    /// Read the queue file. A missing file is an error naming the path.
    pub fn load(path: &Path, vocab: &CompiledVocab) -> Result<Self> {
        let text = fs::read_to_string(path)
            .with_context(|| format!("Failed to read review queue {:?}", path))?;
        Ok(Self::parse(&text, vocab))
    }

    /// Parse queue text.
    ///
    /// * Blank lines are ignored; unparseable lines are counted in
    ///   `bad_lines` and skipped.
    /// * Old line shapes (per-field `candidates`, `new_terms`) are flattened
    ///   into one list of slugs.
    /// * Several lines for one `source_hash`: the last one wins and takes
    ///   the position of that last line.
    /// * Candidates the vocabulary knows or rejects by now (it grew since
    ///   the line was written) are dropped; documents left with nothing are
    ///   dropped too.
    pub fn parse(text: &str, vocab: &CompiledVocab) -> Self {
        let mut queue = Self::default();
        for (i, line) in text.lines().enumerate() {
            if line.trim().is_empty() {
                continue;
            }
            queue.lines += 1;
            let entry = serde_json::from_str::<RawLine>(line)
                .ok()
                .and_then(|raw| raw.into_entry(i + 1));
            let Some(entry) = entry else {
                queue.bad_lines.push(i + 1);
                continue;
            };
            if let Some(pos) = queue.entries.iter().position(|e| e.key == entry.key) {
                queue.entries.remove(pos);
                queue.superseded += 1;
            }
            queue.entries.push(entry);
        }
        queue.drop_settled(vocab);
        queue
    }

    /// Build the queue from the notes under `dir` instead of the queue file
    /// (`tag-audit --from`). Each note with frontmatter is one document;
    /// its terms are `x-candidates` (or legacy `candidates`) plus the `tags`
    /// the vocabulary does not know, so free-form tags get reviewed too.
    /// `lines` counts the notes read. Notes without (valid) frontmatter are
    /// skipped.
    pub fn from_notes(dir: &Path, vocab: &CompiledVocab) -> Self {
        let mut queue = Self::default();
        for path in collect_markdown(dir, &[]) {
            let Ok(text) = fs::read_to_string(&path) else {
                continue;
            };
            let Some(header) = split_frontmatter(&text)
                .and_then(|(fm, _)| serde_yaml::from_str::<serde_yaml::Mapping>(fm).ok())
            else {
                continue;
            };
            queue.lines += 1;
            let text_of = |key: &str| header.get(key).and_then(|v| v.as_str()).map(str::to_string);
            let mut candidates: Vec<String> = Vec::new();
            for key in ["x-candidates", "candidates", "tags"] {
                let Some(serde_yaml::Value::Sequence(items)) = header.get(key) else {
                    continue;
                };
                for slug in items.iter().filter_map(|v| v.as_str()).map(tag_slug) {
                    if !slug.is_empty() && !candidates.contains(&slug) {
                        candidates.push(slug);
                    }
                }
            }
            let note = path
                .strip_prefix(dir)
                .unwrap_or(&path)
                .display()
                .to_string();
            queue.entries.push(QueueEntry {
                key: text_of("x-source_hash").unwrap_or_else(|| note.clone()),
                note,
                title: one_line(text_of("title")),
                description: one_line(text_of("description")),
                candidates,
            });
        }
        queue.drop_settled(vocab);
        queue
    }

    /// Drop candidates the vocabulary knows or rejects by now, then
    /// documents left with nothing to review.
    fn drop_settled(&mut self, vocab: &CompiledVocab) {
        for entry in &mut self.entries {
            entry
                .candidates
                .retain(|t| !vocab.knows(t) && !vocab.is_rejected(t));
        }
        self.entries.retain(|e| !e.candidates.is_empty());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vocab::VocabFile;

    fn vocab() -> CompiledVocab {
        let v: VocabFile =
            serde_yaml::from_str("tags:\n  - canonical: sqlite\n    aliases: [SQLite, sqlite3]\n")
                .unwrap();
        v.compile()
    }

    const CURRENT: &str = r#"{"timestamp":"t","source_hash":"h1","note":"a.md","title":"A","description":"About A","candidates":["x","tokio"]}"#;
    const FOUR_FIELD: &str = r#"{"source_hash":"h0","note":"f.md","candidates":{"tags":["Fault Tolerance"],"topics":["fault-tolerance"],"technologies":["Tokio"],"languages":["c"]}}"#;
    const LEGACY: &str = r#"{"new_terms":{"tags":["y"],"technologies":["SQLite (sqlite3)"],"topics":[]},"source_doc":"old_doc","timestamp":"t"}"#;

    #[test]
    fn reads_all_line_shapes() {
        let q = ReviewQueue::parse(&format!("{LEGACY}\n{FOUR_FIELD}\n{CURRENT}\n"), &vocab());
        assert_eq!(q.lines, 3);
        assert_eq!(q.entries.len(), 3);
        let legacy = &q.entries[0];
        assert_eq!(legacy.key, "legacy:1");
        assert_eq!(legacy.note, "old_doc");
        assert_eq!(legacy.candidates, ["y"]); // SQLite (sqlite3) is known
        let four = &q.entries[1];
        assert_eq!(four.candidates, ["fault-tolerance", "tokio", "c"]);
        let cur = &q.entries[2];
        assert_eq!(cur.key, "h1");
        assert_eq!(cur.title.as_deref(), Some("A"));
        assert_eq!(cur.description.as_deref(), Some("About A"));
        assert_eq!(cur.candidates, ["x", "tokio"]);
    }

    #[test]
    fn rejected_terms_are_dropped() {
        let v: VocabFile =
            serde_yaml::from_str("rejected:\n  - {term: x, reason: generic}\n").unwrap();
        let q = ReviewQueue::parse(CURRENT, &v.compile());
        assert_eq!(q.entries[0].candidates, ["tokio"]);
    }

    #[test]
    fn same_hash_last_line_wins() {
        let second = CURRENT.replace(r#"["x","tokio"]"#, r#"["z"]"#);
        let other = CURRENT.replace("h1", "h2");
        let q = ReviewQueue::parse(&format!("{CURRENT}\n{other}\n{second}\n"), &vocab());
        assert_eq!(q.superseded, 1);
        assert_eq!(q.entries.len(), 2);
        // The replaced document moves to the position of its last line.
        assert_eq!(q.entries[0].key, "h2");
        assert_eq!(q.entries[1].candidates, ["z"]);
    }

    #[test]
    fn bad_line_reported_and_skipped() {
        let q = ReviewQueue::parse(
            &format!(
                "{CURRENT}\nnot json\n{{\"timestamp\":\"t\"}}\n{{\"source_hash\":\"h\",\"candidates\":5}}\n"
            ),
            &vocab(),
        );
        assert_eq!(q.bad_lines, [2, 3, 4]);
        assert_eq!(q.entries.len(), 1);
        assert_eq!(q.lines, 4);
    }

    #[test]
    fn blank_lines_ignored() {
        let q = ReviewQueue::parse(&format!("\n   \n{CURRENT}\n\n"), &vocab());
        assert_eq!(q.lines, 1);
        assert!(q.bad_lines.is_empty());
        assert_eq!(q.entries.len(), 1);
    }

    #[test]
    fn known_now_candidates_dropped() {
        let sqlite_only = r#"{"source_hash":"h3","note":"s.md","candidates":["SQLite"]}"#;
        let q = ReviewQueue::parse(&format!("{CURRENT}\n{sqlite_only}\n"), &vocab());
        assert_eq!(q.entries.len(), 1, "{:?}", q.entries);
        assert_eq!(q.entries[0].key, "h1");
    }

    #[test]
    fn blank_title_is_none_and_whitespace_collapsed() {
        let line = r#"{"source_hash":"h","note":"n.md","title":"  ","description":"line1\n  line2\tend ","candidates":["x"]}"#;
        let q = ReviewQueue::parse(line, &vocab());
        assert_eq!(q.entries[0].title, None);
        assert_eq!(q.entries[0].description.as_deref(), Some("line1 line2 end"));
    }

    #[test]
    fn missing_file_is_error_naming_path() {
        let err = ReviewQueue::load(Path::new("/nope/q.jsonl"), &vocab())
            .unwrap_err()
            .to_string();
        assert!(err.contains("/nope/q.jsonl"), "{err}");
    }
}
