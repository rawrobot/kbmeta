//! Grouping queue candidates into one row per field and term.

use super::Field;
use super::queue::ReviewQueue;
use crate::vocab::{CandidateStyle, VocabEntry, VocabFile};
use std::collections::{HashMap, HashSet};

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

/// One candidate term of one field, aggregated over all documents.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CandidateRow {
    pub field: Field,
    /// Most frequent spelling (ties: first seen).
    pub term: String,
    /// Distinct documents using it (= `doc_ids.len()`).
    pub docs: usize,
    /// 1-based numbers of those documents in [`CandidateTable::documents`],
    /// ascending.
    pub doc_ids: Vec<usize>,
    /// Other fields where the same term (kebab form) is a candidate too.
    pub also: Vec<Field>,
    /// Closest vocabulary canonical of the same field, if similar enough.
    pub near: Option<String>,
}

/// All rows, sorted: most documents first, then field, then term.
#[derive(Debug, Default)]
pub struct CandidateTable {
    pub rows: Vec<CandidateRow>,
    /// Documents in the queue that still have candidates, in queue order;
    /// document number `n` is `documents[n - 1]`.
    pub documents: Vec<Example>,
}

/// Row under construction.
#[derive(Default)]
struct Acc {
    /// (spelling, count) in first-seen order.
    spellings: Vec<(String, usize)>,
    /// Document numbers, ascending (documents are visited in order).
    doc_ids: Vec<usize>,
}

impl Acc {
    fn add(&mut self, spelling: &str, doc_id: usize) {
        match self.spellings.iter_mut().find(|(s, _)| s == spelling) {
            Some((_, n)) => *n += 1,
            None => self.spellings.push((spelling.to_string(), 1)),
        }
        if self.doc_ids.last() != Some(&doc_id) {
            self.doc_ids.push(doc_id);
        }
    }

    /// Most frequent spelling; `max_by_key` keeps the last maximum, so scan
    /// in reverse to let the first seen win ties.
    fn spelling(&self) -> String {
        self.spellings
            .iter()
            .rev()
            .max_by_key(|(_, n)| *n)
            .map(|(s, _)| s.clone())
            .unwrap_or_default()
    }
}

impl CandidateTable {
    /// Aggregate the queue. Terms are grouped case-insensitively per field.
    pub fn build(queue: &ReviewQueue, vocab: &VocabFile) -> Self {
        // (field, lowercase term) -> accumulator, plus first-seen order.
        let mut accs: HashMap<(Field, String), Acc> = HashMap::new();
        let mut documents = Vec::with_capacity(queue.entries.len());
        for (i, entry) in queue.entries.iter().enumerate() {
            documents.push(Example {
                title: entry.title.clone().unwrap_or_else(|| entry.note.clone()),
                description: entry.description.clone(),
            });
            for field in Field::ALL {
                for term in field.of(&entry.candidates) {
                    let term = term.trim();
                    if term.is_empty() {
                        continue;
                    }
                    accs.entry((field, term.to_lowercase()))
                        .or_default()
                        .add(term, i + 1);
                }
            }
        }

        // Kebab forms per field, for `also`.
        let kebab = |t: &str| CandidateStyle::Kebab.apply(t);
        let mut forms: HashMap<String, HashSet<Field>> = HashMap::new();
        for (field, lower) in accs.keys() {
            forms.entry(kebab(lower)).or_default().insert(*field);
        }

        let mut rows: Vec<CandidateRow> = accs
            .into_iter()
            .map(|((field, lower), acc)| {
                let mut also: Vec<Field> = forms[&kebab(&lower)]
                    .iter()
                    .copied()
                    .filter(|f| *f != field)
                    .collect();
                also.sort();
                let term = acc.spelling();
                CandidateRow {
                    near: nearest(&term, entries(vocab, field)),
                    field,
                    term,
                    docs: acc.doc_ids.len(),
                    doc_ids: acc.doc_ids,
                    also,
                }
            })
            .collect();
        rows.sort_by(|a, b| {
            b.docs
                .cmp(&a.docs)
                .then(a.field.cmp(&b.field))
                .then_with(|| a.term.to_lowercase().cmp(&b.term.to_lowercase()))
                .then_with(|| a.term.cmp(&b.term))
        });
        Self { rows, documents }
    }
}

/// The vocabulary entries of one field.
pub fn entries(vocab: &VocabFile, field: Field) -> &[VocabEntry] {
    match field {
        Field::Tags => &vocab.tags,
        Field::Topics => &vocab.topics,
        Field::Technologies => &vocab.technologies,
        Field::Languages => &vocab.languages,
    }
}

/// Canonical of the entry most similar to `term` (over canonical and
/// aliases, case-insensitive), if at least [`NEAR_THRESHOLD`]. Names equal
/// after kebab-casing (`a b` / `a-b`) count as a perfect match: Levenshtein
/// alone scores short multi-word terms too low.
fn nearest(term: &str, entries: &[VocabEntry]) -> Option<String> {
    let t = term.to_lowercase();
    let t_kebab = CandidateStyle::Kebab.apply(&t);
    entries
        .iter()
        .map(|e| {
            let best = std::iter::once(&e.canonical)
                .chain(&e.aliases)
                .map(|n| {
                    let n = n.to_lowercase();
                    if CandidateStyle::Kebab.apply(&n) == t_kebab {
                        1.0
                    } else {
                        strsim::normalized_levenshtein(&t, &n)
                    }
                })
                .fold(0.0, f64::max);
            (best, &e.canonical)
        })
        .filter(|(score, _)| *score >= NEAR_THRESHOLD)
        // Highest score; on a tie the first entry (stable, deterministic).
        .fold(None::<(f64, &String)>, |acc, cur| match acc {
            Some(a) if a.0 >= cur.0 => Some(a),
            _ => Some(cur),
        })
        .map(|(_, c)| c.clone())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vocab::VocabFile;

    fn vocab() -> VocabFile {
        serde_yaml::from_str(
            "tags:\n  - canonical: concurrency\n    aliases: [async]\n\
             topics:\n  - canonical: systems-programming\n",
        )
        .unwrap()
    }

    /// Queue line for document `hash` with the given JSON candidates object.
    fn line(hash: &str, title: &str, candidates: &str) -> String {
        format!(
            r#"{{"source_hash":"{hash}","note":"{hash}.md","title":"{title}","description":"about {title}","candidates":{candidates}}}"#
        )
    }

    fn table(lines: &[String]) -> CandidateTable {
        let v = vocab();
        let q = ReviewQueue::parse(&lines.join("\n"), &VocabFile::default().compile());
        CandidateTable::build(&q, &v)
    }

    fn row<'a>(t: &'a CandidateTable, field: Field, term: &str) -> &'a CandidateRow {
        t.rows
            .iter()
            .find(|r| r.field == field && r.term == term)
            .unwrap_or_else(|| panic!("no row {field:?} {term}: {:?}", t.rows))
    }

    #[test]
    fn groups_case_insensitively_with_frequent_spelling() {
        let t = table(&[
            line("a", "A", r#"{"technologies":["tokio"]}"#),
            line("b", "B", r#"{"technologies":["Tokio"]}"#),
            line("c", "C", r#"{"technologies":["Tokio"]}"#),
        ]);
        assert_eq!(t.rows.len(), 1);
        let r = row(&t, Field::Technologies, "Tokio");
        assert_eq!(r.docs, 3);
        assert_eq!(r.doc_ids, [1, 2, 3]);
        assert_eq!(t.documents[0].title, "A");
        assert_eq!(t.documents[0].description.as_deref(), Some("about A"));
    }

    #[test]
    fn counts_distinct_documents() {
        let t = table(&[
            line("a", "A", r#"{"tags":["x","X"]}"#),
            line("b", "B", r#"{"tags":["x"]}"#),
        ]);
        assert_eq!(row(&t, Field::Tags, "x").docs, 2);
        assert_eq!(row(&t, Field::Tags, "x").doc_ids, [1, 2]);
        assert_eq!(t.documents.len(), 2);
    }

    #[test]
    fn also_lists_other_fields() {
        let t = table(&[
            line(
                "a",
                "A",
                r#"{"tags":["fault-tolerance"],"topics":["fault-tolerance"]}"#,
            ),
            line("b", "B", r#"{"tags":["erlang"],"technologies":["Erlang"]}"#),
        ]);
        assert_eq!(
            row(&t, Field::Tags, "fault-tolerance").also,
            [Field::Topics]
        );
        assert_eq!(
            row(&t, Field::Topics, "fault-tolerance").also,
            [Field::Tags]
        );
        assert_eq!(row(&t, Field::Technologies, "Erlang").also, [Field::Tags]);
        assert_eq!(row(&t, Field::Tags, "erlang").also, [Field::Technologies]);
    }

    #[test]
    fn near_finds_similar_canonical() {
        let t = table(&[line(
            "a",
            "A",
            r#"{"tags":["concurency","asinc","xyz"],"topics":["system-programming"]}"#,
        )]);
        assert_eq!(
            row(&t, Field::Tags, "concurency").near.as_deref(),
            Some("concurrency")
        );
        assert_eq!(
            row(&t, Field::Tags, "asinc").near.as_deref(),
            Some("concurrency")
        );
        assert_eq!(row(&t, Field::Tags, "xyz").near, None);
        assert_eq!(
            row(&t, Field::Topics, "system-programming").near.as_deref(),
            Some("systems-programming")
        );
    }

    #[test]
    fn near_matches_kebab_equal_short_terms() {
        let v: VocabFile = serde_yaml::from_str("tags:\n  - canonical: a-b\n").unwrap();
        let q = ReviewQueue::parse(
            &line("a", "A", r#"{"tags":["a b"]}"#),
            &VocabFile::default().compile(),
        );
        let t = CandidateTable::build(&q, &v);
        assert_eq!(row(&t, Field::Tags, "a b").near.as_deref(), Some("a-b"));
    }

    #[test]
    fn rows_sorted_by_docs_field_term() {
        let t = table(&[
            line("a", "A", r#"{"tags":["b-tag","a-tag"],"topics":["t"]}"#),
            line("b", "B", r#"{"topics":["t"],"languages":["c"]}"#),
        ]);
        let order: Vec<(Field, &str)> = t.rows.iter().map(|r| (r.field, r.term.as_str())).collect();
        assert_eq!(
            order,
            [
                (Field::Topics, "t"),
                (Field::Tags, "a-tag"),
                (Field::Tags, "b-tag"),
                (Field::Languages, "c"),
            ]
        );
    }
}
