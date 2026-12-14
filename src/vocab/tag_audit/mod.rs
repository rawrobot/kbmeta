//! Tag audit: turn the review queue (`new_terms.jsonl`) into one request a
//! powerful LLM can answer with vocabulary advice.
//!
//! The system stays deterministic: the LLM only *advises*, as a list of
//! commands in a fixed format; a later step validates and applies them.
//! This module only builds the request:
//!
//! 1. [`queue::ReviewQueue`] reads the queue (last line per document wins).
//! 2. [`table::CandidateTable`] counts each candidate tag over documents.
//! 3. [`request::ReviewRequest`] renders everything within a character budget.
//!
//! The queue, not the knowledge base, is the input: notes get moved around
//! a folder tree and sources get deleted, but a queue line is keyed by the
//! source text's hash and carries the title and description it needs.

pub mod queue;
pub mod request;
pub mod table;
