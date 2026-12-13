//! Tag audit: turn the review queue (`new_terms.jsonl`) into one request a
//! powerful LLM can answer with vocabulary advice.
//!
//! The system stays deterministic: the LLM only *advises*, as a list of
//! commands in a fixed YAML format; a later step validates and applies them.
//! This module only builds the request:
//!
//! 1. [`queue::ReviewQueue`] reads the queue (last line per document wins).
//! 2. [`table::CandidateTable`] groups the candidates per field and term.
//! 3. [`request::ReviewRequest`] renders everything within a character budget.
//!
//! The queue, not the knowledge base, is the input: notes get moved around
//! a folder tree and sources get deleted, but a queue line is keyed by the
//! source text's hash and carries the title and description it needs.

pub mod queue;
pub mod request;
pub mod table;

use crate::stage::Candidates;

/// The four metadata fields that can hold candidates. The declaration order
/// is the sort order of the request.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug, Hash)]
pub enum Field {
    Tags,
    Topics,
    Technologies,
    Languages,
}

impl Field {
    pub const ALL: [Field; 4] = [
        Field::Tags,
        Field::Topics,
        Field::Technologies,
        Field::Languages,
    ];

    /// Name as used in vocab.yaml, the notes and the reply format.
    pub fn as_str(self) -> &'static str {
        match self {
            Field::Tags => "tags",
            Field::Topics => "topics",
            Field::Technologies => "technologies",
            Field::Languages => "languages",
        }
    }

    /// This field's list in `candidates`.
    pub fn of(self, candidates: &Candidates) -> &[String] {
        match self {
            Field::Tags => &candidates.tags,
            Field::Topics => &candidates.topics,
            Field::Technologies => &candidates.technologies,
            Field::Languages => &candidates.languages,
        }
    }
}
