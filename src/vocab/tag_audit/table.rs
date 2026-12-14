//! Counting candidate tags over the documents in the queue.

use super::queue::ReviewQueue;
use crate::vocab::{VocabEntry, VocabFile, tag_slug};
use std::collections::HashMap;

/// Similarity (normalized Levenshtein, 0..1) from which a vocab entry is
/// shown as `near` a candidate: catches typos and small spelling variants
/// (`concurency` / `concurrency`) without pairing unrelated short words.
const NEAR_THRESHOLD: f64 = 0.8;

/// A document in the queue: listed once in the request, as context for
/// the LLM, which never sees the documents themselves.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Example {
    /// Document title, or the note name for old queue lines without one.
    pub title: String,
    pub description: Option<String>,
}

/// One candidate tag, aggregated over all documents.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CandidateRow {
    /// The candidate (a slug).
    pub term: String,
    /// Distinct documents using it (= `doc_ids.len()`).
    pub docs: usize,
    /// 1-based numbers of those documents in [`CandidateTable::documents`],
    /// ascending.
    pub doc_ids: Vec<usize>,
    /// Closest vocabulary canonical, if similar enough.
    pub near: Option<String>,
}

/// All rows, sorted: most documents first, then term.
#[derive(Debug, Default)]
pub struct CandidateTable {
    pub rows: Vec<CandidateRow>,
    /// Documents in the queue that still have candidates, in queue order;
    /// document number `n` is `documents[n - 1]`.
    pub documents: Vec<Example>,
}

impl CandidateTable {
    /// Aggregate the queue (candidates there are already slugs, deduped per
    /// document).
    pub fn build(queue: &ReviewQueue, vocab: &VocabFile) -> Self {
        let mut ids: HashMap<&str, Vec<usize>> = HashMap::new();
        let mut documents = Vec::with_capacity(queue.entries.len());
        for (i, entry) in queue.entries.iter().enumerate() {
            documents.push(Example {
                title: entry.title.clone().unwrap_or_else(|| entry.note.clone()),
                description: entry.description.clone(),
            });
            for term in &entry.candidates {
                ids.entry(term).or_default().push(i + 1);
            }
        }
        let mut rows: Vec<CandidateRow> = ids
            .into_iter()
            .map(|(term, doc_ids)| CandidateRow {
                term: term.to_string(),
                docs: doc_ids.len(),
                near: nearest(term, &vocab.tags),
                doc_ids,
            })
            .collect();
        rows.sort_by(|a, b| b.docs.cmp(&a.docs).then_with(|| a.term.cmp(&b.term)));
        Self { rows, documents }
    }
}

/// Canonical of the entry most similar to `term` (over the slugs of its
/// canonical and aliases), if at least [`NEAR_THRESHOLD`]. Ties go to the
/// first entry, so the result is deterministic.
fn nearest(term: &str, entries: &[VocabEntry]) -> Option<String> {
    let mut best: Option<(f64, &str)> = None;
    for e in entries {
        let score = std::iter::once(&e.canonical)
            .chain(&e.aliases)
            .map(|n| strsim::normalized_levenshtein(term, &tag_slug(n)))
            .fold(0.0, f64::max);
        if score >= NEAR_THRESHOLD && best.is_none_or(|(b, _)| score > b) {
            best = Some((score, &e.canonical));
        }
    }
    best.map(|(_, c)| tag_slug(c))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vocab() -> VocabFile {
        serde_yaml::from_str(
            "tags:\n  - canonical: concurrency\n    aliases: [async]\n  - canonical: systems-programming\n",
        )
        .unwrap()
    }

    /// Queue line for document `hash` with the given candidate list (JSON).
    fn line(hash: &str, title: &str, candidates: &str) -> String {
        format!(
            r#"{{"source_hash":"{hash}","note":"{hash}.md","title":"{title}","description":"about {title}","candidates":{candidates}}}"#
        )
    }

    fn table(lines: &[String]) -> CandidateTable {
        let q = ReviewQueue::parse(&lines.join("\n"), &VocabFile::default().compile());
        CandidateTable::build(&q, &vocab())
    }

    fn row<'a>(t: &'a CandidateTable, term: &str) -> &'a CandidateRow {
        t.rows
            .iter()
            .find(|r| r.term == term)
            .unwrap_or_else(|| panic!("no row {term}: {:?}", t.rows))
    }

    #[test]
    fn counts_documents_per_term() {
        let t = table(&[
            line("a", "A", r#"["tokio","Tokio"]"#),
            line("b", "B", r#"["tokio"]"#),
            line("c", "C", r#"["x"]"#),
        ]);
        let r = row(&t, "tokio");
        assert_eq!(r.docs, 2);
        assert_eq!(r.doc_ids, [1, 2]);
        assert_eq!(t.documents.len(), 3);
        assert_eq!(t.documents[0].title, "A");
        assert_eq!(t.documents[0].description.as_deref(), Some("about A"));
    }

    #[test]
    fn near_finds_similar_canonical() {
        let t = table(&[line(
            "a",
            "A",
            r#"["concurency","asinc","xyz","system-programming"]"#,
        )]);
        assert_eq!(row(&t, "concurency").near.as_deref(), Some("concurrency"));
        assert_eq!(row(&t, "asinc").near.as_deref(), Some("concurrency"));
        assert_eq!(row(&t, "xyz").near, None);
        assert_eq!(
            row(&t, "system-programming").near.as_deref(),
            Some("systems-programming")
        );
    }

    #[test]
    fn rows_sorted_by_docs_then_term() {
        let t = table(&[
            line("a", "A", r#"["b-tag","a-tag","t"]"#),
            line("b", "B", r#"["t","c"]"#),
        ]);
        let order: Vec<&str> = t.rows.iter().map(|r| r.term.as_str()).collect();
        assert_eq!(order, ["t", "a-tag", "b-tag", "c"]);
    }
}
