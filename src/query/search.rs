//! Broad relevance search over the SQLite index (`kbmeta search`).
//!
//! # Purpose
//!
//! `search` answers "which documents are about these words?" without making the
//! caller know the metadata taxonomy. A term such as `git` may be stored as a
//! title word, in a description, or as a tag, topic, technology or language; the
//! search looks in all of them and ranks the hits. This is the counterpart of
//! `kbmeta query`, which does precise metadata retrieval and no ranking.
//!
//! # Two inputs, two roles
//!
//! - **Text** (`text` argument of [`search`]) decides *relevance*. It is split
//!   into terms and matched OR-like: a document needs at least one matching
//!   term, and documents matching more terms (or in heavier fields) rank higher.
//!   Signed phrases (see "Search text syntax") add required and excluded
//!   phrases on top; they are matched against the same fields as relevance.
//! - **Filters** ([`SearchFilters`]) decide *eligibility*. They come only from
//!   explicit CLI options (`--tag`, `--topic`, `--tech`, `--lang`, `--doc-type`,
//!   `--title`), are combined with `AND`, and never add to the score. Filters
//!   are never inferred from the text.
//!
//! Filter expressions use the same parser, validation and SQL compiler as
//! `query` (see [`crate::query::filters`] and [`crate::query::signed_filter`]),
//! so `+a,-b,c` means "a AND NOT b AND (c)" in both commands.
//!
//! # Search text syntax
//!
//! The text uses the `query` grammar (`+a,-b,c`, split on commas by
//! [`crate::query::signed_filter::SignedFilterParser`]). Each term is a
//! *phrase*; its words are [`tokenize`] of the phrase.
//!
//! | Phrase      | Rule                                                        |
//! |-------------|-------------------------------------------------------------|
//! | `+phrase`   | required: every word must match                             |
//! | `-phrase`   | excluded: the document is dropped if every word matches     |
//! | `phrase`    | bare: when bare phrases exist, at least one must match; a   |
//! |             | bare phrase matches through any of its words (OR)           |
//!
//! So `+a,c` = a AND c, `+a,c,d` = a AND (c OR d). A word "matches" when it
//! scores > 0 in any field with any factor (exact, alias, prefix or
//! substring); a phrase with a whole-phrase alias hit (see "Aliases") also
//! matches when one of its expansions matches. Text
//! without commas or leading signs is one bare phrase, which reproduces the
//! plain OR search exactly. Required and bare words score; excluded words
//! never do. Errors: only `-` phrases left, a `+`/`-` phrase made only of stop
//! words (`+the`), and the same phrase both `+` and `-`. Sign-only terms (`+`,
//! `-`) and bare stop-word phrases are ignored; empty text gives no results.
//!
//! # Pipeline
//!
//! ```text
//! text ──► parse_text ──► phrases (+, -, bare) ──► distinct words of all
//!                               │                  phrases = SQL terms
//!                               ▼
//!           alias groups (if any): lookup keys per phrase and word ──►
//!           expansion keys, each bound to one field (namespace)
//!                               │
//!                               ▼
//!           one SQL query: every searchable value containing any term
//!           (instr(kb_lower(value), term) > 0) or equal to an expansion key
//!           in its field, restricted to documents passing the filters
//!                               │
//!                               ▼
//!           per row: classify match (exact word / alias / word prefix /
//!           substring); keep best factor per (slot, field) for each document
//!                               │
//!                               ▼
//!           keep documents where all + phrases match, no - phrase
//!           matches, and (no bare phrase or one bare phrase matches)
//!                               │
//!                               ▼
//!           score = Σ field weight × best factor over + and bare slots
//!           (rounded to 0.1)
//!                               │
//!                               ▼
//!           sort by score desc, then path asc ──► truncate to limit
//! ```
//!
//! # Tokenization
//!
//! [`tokenize`] splits on every non-alphanumeric character, lowercases, drops
//! the fixed [`STOP_WORDS`] list and removes duplicate terms while keeping first
//! occurrence order. `"How to use SSH keys with Git"` becomes
//! `["use", "ssh", "keys", "git"]`. Stored metadata is never modified; values
//! are lowercased only in memory for comparison.
//!
//! # Searched fields and weights
//!
//! | Field                 | Source                         | Weight |
//! |-----------------------|--------------------------------|-------:|
//! | [`Field::Title`]       | `documents.title`              |     10 |
//! | [`Field::Description`] | `documents.description`        |      5 |
//! | [`Field::Technology`]  | `technologies.name`            |      5 |
//! | [`Field::Topic`]       | `topics.name`                  |      4 |
//! | [`Field::Tag`]         | `tags.name`                    |      3 |
//! | [`Field::Language`]    | `languages.name`               |      2 |
//!
//! # Match quality
//!
//! Each field value is compared to each term (see [`match_factor`]):
//!
//! | Match                                      | Factor | `git` against      |
//! |--------------------------------------------|-------:|--------------------|
//! | exact: whole value or one of its words     |    1.0 | `Git Branching`    |
//! | alias: whole value is an expansion key     |    0.9 | `git scm` (tech)   |
//! | prefix: a word of the value starts with it |    0.7 | `GitHub Actions`   |
//! | substring: anywhere else in the value      |    0.4 | `Legit`            |
//!
//! "Words" of a value are produced by the same splitting as the query text, so
//! `version-control` has the words `version` and `control`. The alias row
//! assumes a technology group `git: [git scm]` (see "Aliases").
//!
//! # Aliases
//!
//! Approved alias groups (`concepts`, `concept_aliases`, imported with
//! `kbmeta vocabulary import`) widen text matching. They are loaded once per
//! search with one statement ([`load_alias_map`]); with no stored group this
//! step is skipped and search behaves exactly as without aliases.
//!
//! - Lookup keys of a phrase ([`lookup_keys`]): the whole phrase lowercased
//!   with whitespace collapsed, its words joined by `' '` and by `'-'`, and
//!   each word. `source control`, `Source-Control` and `SOURCE CONTROL` all
//!   reach the key `source control`.
//! - A key naming a concept in namespace N expands to that concept's other
//!   keys (canonical and aliases). Direct mapping only: `git` never reaches
//!   `github` unless both are in one group.
//! - An expansion key matches only values of N's field (tag, topic,
//!   technology, language; never title or description), and only when the
//!   whole lowercased value equals it: alias `scm` does not match `scmd`.
//! - Scoring slots: a word's expansions share the word's `(word, field)` slot;
//!   a whole-phrase hit gets its own `(phrase, field)` slot. Best factor per
//!   slot wins, so a direct exact match outranks an alias match.
//! - The `--tag`/`--topic`/`--tech`/`--lang` filters never use aliases.
//!
//! # Scoring
//!
//! For each document, the best factor is kept per `(slot, field)` pair (a slot
//! is a term, or a phrase with a whole-phrase alias hit); the
//! score is the sum of `weight × factor` over those pairs. Consequences:
//!
//! - A term counts once per field kind, so a document with ten tags containing
//!   `git` gets the tag weight once, not ten times.
//! - The same term in several field kinds adds up: title `Git ...` (10) plus
//!   technology `git` (5) gives 15.
//! - Every additional matching term adds its own contribution, so a document
//!   matching `ssh` *and* `git` outranks one matching only `git` in the same
//!   fields.
//!
//! Scores are rounded to one decimal to keep JSON output stable and readable.
//!
//! # Determinism
//!
//! Results depend only on the database contents and the request. Ties on score
//! are broken by `documents.path` ascending, so equal inputs always produce the
//! same order. The internal `HashMap` iteration order never leaks into output
//! because results are fully sorted before truncation.
//!
//! # Performance
//!
//! A single prepared statement fetches all candidate rows, so there are no
//! per-document queries (no N+1); alias groups add at most one more statement
//! per search. The SQL `kb_lower` pre-filter removes values that
//! cannot match; precise classification and scoring happen in Rust. The command
//! never reads Markdown files, scans the filesystem, or calls an LLM.
//!
//! # Known limitations
//!
//! - Case folding uses Rust [`str::to_lowercase`] (Unicode-aware, via the
//!   `kb_lower` SQL function registered by [`search`]), so `über` finds `Über`.
//!   Diacritics are not folded: `uber` does not find `über`.
//! - Substring matching is literal: no stemming (`key` ≠ `keys` except by
//!   prefix), no typo tolerance. Synonyms come only from approved alias
//!   groups, by whole-value equality.
//! - Weights, factors and stop words are compile-time constants by design.
//! - A phrase is a set of words, not a sequence: `+ssh keys` needs both words
//!   somewhere in the document, not adjacent or in the same field.

use crate::query::filters::{DOCUMENT_ALIAS, MetadataFilters};
use crate::query::signed_filter::SignedFilterParser;
use crate::vocabulary_groups::{Namespace, term_key};
use anyhow::{Context, Result, anyhow, bail};
use rusqlite::functions::FunctionFlags;
use rusqlite::types::Value as SqlValue;
use rusqlite::{Connection, params_from_iter};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet, HashMap};

/// Explicit metadata constraints for `search`.
///
/// Same type as the `query` filters: tag/topic/technology/language expressions
/// parsed by the shared signed-filter parser, plus exact `doc_type` and
/// case-insensitive `title` substring. All present filters are combined with
/// `AND`. They restrict the candidate set only; they never contribute to the
/// score and are never derived from the text query.
pub type SearchFilters = MetadataFilters;

/// Common words removed from the text query before matching.
///
/// Fixed by design (not configurable). They would otherwise match as
/// substrings almost everywhere (`a`, `in`, `to`) and flood the results.
const STOP_WORDS: &[&str] = &[
    "a", "an", "the", "in", "of", "for", "to", "with", "and", "or", "is", "are", "how", "what",
    "where",
];

/// Factor applied to a field weight when a term equals the value or one of its words.
const EXACT_FACTOR: f64 = 1.0;
/// Factor applied when a whole field value equals an approved alias (or the
/// canonical name) of a looked-up term, in the alias's own namespace.
const ALIAS_FACTOR: f64 = 0.9;
/// Factor applied when a word of the value starts with the term (`git` in `github`).
const PREFIX_FACTOR: f64 = 0.7;
/// Factor applied when the term occurs only inside a word (`git` in `legit`).
const SUBSTRING_FACTOR: f64 = 0.4;

/// Indexed field searched by broad text search.
///
/// Each variant corresponds to one branch of [`FIELD_VALUES_SQL`] and carries
/// its own relevance weight (see [`Field::weight`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Field {
    /// `documents.title`.
    Title,
    /// `documents.description`.
    Description,
    /// `technologies.name` linked via `document_technologies`.
    Technology,
    /// `topics.name` linked via `document_topics`.
    Topic,
    /// `tags.name` linked via `document_tags`.
    Tag,
    /// `languages.name` linked via `document_languages`.
    Language,
}

impl Field {
    /// Relevance weight of a full (exact) match in this field.
    ///
    /// Title is the strongest signal of what a document is about; description
    /// and technology are next; languages are the weakest because many
    /// documents share them.
    fn weight(self) -> f64 {
        match self {
            Self::Title => 10.0,
            Self::Description => 5.0,
            Self::Technology => 5.0,
            Self::Topic => 4.0,
            Self::Tag => 3.0,
            Self::Language => 2.0,
        }
    }

    /// Maps the numeric `kind` column of [`FIELD_VALUES_SQL`] back to a field.
    ///
    /// Returns `None` for unknown codes so a mismatch between SQL and Rust is
    /// skipped instead of panicking.
    fn from_kind(kind: i64) -> Option<Self> {
        Some(match kind {
            0 => Self::Title,
            1 => Self::Description,
            2 => Self::Technology,
            3 => Self::Topic,
            4 => Self::Tag,
            5 => Self::Language,
            _ => return None,
        })
    }

    /// Numeric `kind` code of this field in [`FIELD_VALUES_SQL`].
    fn kind(self) -> i64 {
        match self {
            Self::Title => 0,
            Self::Description => 1,
            Self::Technology => 2,
            Self::Topic => 3,
            Self::Tag => 4,
            Self::Language => 5,
        }
    }
}

impl From<Namespace> for Field {
    /// The field holding the indexed values of an alias namespace.
    fn from(ns: Namespace) -> Self {
        match ns {
            Namespace::Tag => Self::Tag,
            Namespace::Topic => Self::Topic,
            Namespace::Technology => Self::Technology,
            Namespace::Language => Self::Language,
        }
    }
}

/// Flattens every searchable value into rows of `(doc_id, kind, value)`.
///
/// Documents contribute title and description; vocabulary tables contribute one
/// row per linked name. `kind` is a small integer code decoded by
/// [`Field::from_kind`]. `UNION ALL` is used because duplicates cannot occur
/// (each branch reads a different source) and it avoids a sort.
const FIELD_VALUES_SQL: &str = "
    SELECT id AS doc_id, 0 AS kind, title AS value FROM documents WHERE title IS NOT NULL
    UNION ALL
    SELECT id, 1, description FROM documents WHERE description IS NOT NULL
    UNION ALL
    SELECT l.document_id, 2, v.name FROM document_technologies l JOIN technologies v ON v.id = l.technology_id
    UNION ALL
    SELECT l.document_id, 3, v.name FROM document_topics l JOIN topics v ON v.id = l.topic_id
    UNION ALL
    SELECT l.document_id, 4, v.name FROM document_tags l JOIN tags v ON v.id = l.tag_id
    UNION ALL
    SELECT l.document_id, 5, v.name FROM document_languages l JOIN languages v ON v.id = l.language_id";

/// Single ranked search hit.
///
/// Deliberately minimal: identity plus score, no content and no metadata
/// lists. Serialized as-is for `--json` output.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SearchResult {
    /// `documents.id`; stable for the lifetime of the index.
    pub id: i64,
    /// Exact `documents.path` value, never rewritten or made relative.
    pub path: String,
    /// `documents.title`, `None` when the document has no title.
    pub title: Option<String>,
    /// Relevance score, rounded to one decimal; higher is more relevant.
    pub score: f64,
}

/// Turns free text into search terms.
///
/// Steps: split on non-alphanumeric characters, lowercase, drop
/// [`STOP_WORDS`], drop duplicates (first occurrence wins). Output contains
/// only alphanumeric characters and is bound as a plain SQL parameter.
///
/// ```text
/// "SSH key usage in Git"          -> ["ssh", "key", "usage", "git"]
/// "how to use ssh keys with git"  -> ["use", "ssh", "keys", "git"]
/// "git, GIT git"                  -> ["git"]
/// ```
pub fn tokenize(text: &str) -> Vec<String> {
    let mut seen = BTreeSet::new();
    words(text)
        .filter(|w| !STOP_WORDS.contains(&w.as_str()))
        .filter(|w| seen.insert(w.clone()))
        .collect()
}

/// Lowercased alphanumeric words of `text`, in order, duplicates kept.
///
/// Shared by query tokenization and field-value matching so both sides split
/// text identically.
fn words(text: &str) -> impl Iterator<Item = String> + '_ {
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(str::to_lowercase)
}

/// One comma-separated term of the search text, sign removed.
///
/// `words` is [`tokenize`] of `text`; it may be empty only transiently while
/// parsing (empty phrases are dropped or rejected by [`parse_text`]).
#[derive(Debug, Clone, PartialEq)]
struct Phrase {
    /// Phrase as written by the user, trimmed, without its `+`/`-` sign.
    text: String,
    /// Search words of the phrase (`tokenize(text)`).
    words: Vec<String>,
}

/// Search text split by sign (see the module docs, "Search text syntax").
#[derive(Debug, Clone, PartialEq, Default)]
struct ParsedText {
    /// `+phrase`: every document must match each of them.
    required: Vec<Phrase>,
    /// `-phrase`: no document may match any of them.
    excluded: Vec<Phrase>,
    /// Unsigned phrases: when present, a document must match at least one.
    bare: Vec<Phrase>,
}

impl ParsedText {
    /// Distinct words of all phrases (required, bare, excluded), in first
    /// occurrence order. These are the candidate SQL terms and the scoring
    /// slots; excluded words are included so their matches are visible.
    fn all_words(&self) -> Vec<String> {
        let mut seen = BTreeSet::new();
        self.required
            .iter()
            .chain(&self.bare)
            .chain(&self.excluded)
            .flat_map(|p| p.words.iter())
            .filter(|w| seen.insert(w.as_str()))
            .cloned()
            .collect()
    }
}

/// Parses search text with the shared `+a,-b,c` grammar.
///
/// - Terms are split on commas by [`SignedFilterParser`] with a permissive
///   validator; `+x,-x` is its `ConflictingPrefix` error.
/// - Sign-only terms (`+`, `-`) are dropped before parsing instead of being a
///   `MalformedTerm` error, so stray signs never break a search.
/// - A bare phrase whose words are all stop words is dropped silently (as an
///   unsigned query always was); a signed one is an error.
/// - Only excluded phrases left is an error; nothing at all is not (empty
///   result).
fn parse_text(text: &str) -> Result<ParsedText> {
    let cleaned = text
        .split(',')
        .filter(|term| !matches!(term.trim(), "+" | "-"))
        .collect::<Vec<_>>()
        .join(",");
    let parsed = SignedFilterParser
        .parse(&cleaned, |_| Ok(()))
        .map_err(|e| anyhow!("invalid search text: {e}"))?;

    let signed = |values: Vec<String>, sign: char| -> Result<Vec<Phrase>> {
        values
            .into_iter()
            .map(|text| {
                let words = tokenize(&text);
                if words.is_empty() {
                    bail!("search term '{sign}{text}' has no searchable words");
                }
                Ok(Phrase { text, words })
            })
            .collect()
    };
    let result = ParsedText {
        required: signed(parsed.required, '+')?,
        excluded: signed(parsed.excluded, '-')?,
        bare: parsed
            .any_of
            .into_iter()
            .map(|text| Phrase {
                words: tokenize(&text),
                text,
            })
            .filter(|p| !p.words.is_empty())
            .collect(),
    };
    for req in &result.required {
        let key = term_key(&req.text);
        if result.excluded.iter().any(|ex| term_key(&ex.text) == key) {
            bail!(
                "invalid search text: conflicting filter for '{}': cannot be both required and excluded",
                req.text
            );
        }
    }
    if result.required.is_empty() && result.bare.is_empty() && !result.excluded.is_empty() {
        bail!("search needs at least one positive term");
    }
    Ok(result)
}

/// Ranks documents by weighted relevance of `text` across indexed metadata,
/// restricted to documents satisfying `filters`.
///
/// `text` uses the `+required,-excluded,bare` syntax described in the module
/// docs. Unsigned text is one bare phrase and matches OR-like: a document needs
/// at least one matching word. Results are ordered by score descending, then
/// path ascending, so output is deterministic.
///
/// Returns an empty list (not an error) when `text` has no terms after
/// tokenization, when `limit` is 0, or when nothing matches. Invalid filter
/// expressions are rejected earlier, by [`SearchFilters::parse`].
///
/// # Errors
///
/// Fails on invalid search text (only `-` phrases, a `+`/`-` phrase made only
/// of stop words, the same phrase both `+` and `-`) and on SQLite errors
/// (prepare/execute/row decoding).
pub fn search(
    conn: &Connection,
    text: &str,
    filters: &SearchFilters,
    limit: usize,
) -> Result<Vec<SearchResult>> {
    let parsed = parse_text(text)?;
    let terms = parsed.all_words();
    if terms.is_empty() || limit == 0 {
        return Ok(Vec::new());
    }

    register_kb_lower(conn)?;

    let mut slots = Slots {
        names: terms.clone(),
        words: terms.len(),
    };
    let expansions = match load_alias_map(conn)? {
        Some(aliases) => resolve_aliases(&aliases, &parsed, &mut slots),
        None => Expansions::new(),
    };

    // Candidate query: one substring test per term, OR-ed, so any value
    // containing any term is returned, plus one whole-value test per alias
    // expansion, restricted to its namespace's field. `kb_lower` folds case
    // with the same Unicode rules as `tokenize`, so the SQL pre-filter and the
    // Rust classification agree. Bind order must follow placeholder order in
    // the SQL: terms, expansions, then filter binds.
    let (where_parts, filter_binds) = filters.where_clauses();
    let predicates: Vec<&str> = std::iter::repeat_n("instr(kb_lower(f.value), ?) > 0", terms.len())
        .chain(std::iter::repeat_n(
            "(f.kind = ? AND kb_lower(f.value) = ?)",
            expansions.len(),
        ))
        .collect();
    let mut sql = format!(
        "SELECT d.id, d.path, d.title, f.kind, f.value
         FROM ({FIELD_VALUES_SQL}) f
         JOIN documents d ON d.id = f.doc_id
         WHERE ({})",
        predicates.join(" OR ")
    );
    let mut binds: Vec<SqlValue> = terms.iter().cloned().map(SqlValue::Text).collect();
    for (kind, key) in expansions.keys() {
        binds.push(SqlValue::Integer(*kind));
        binds.push(SqlValue::Text(key.clone()));
    }
    binds.extend(filter_binds.into_iter().map(SqlValue::Text));

    // Filters are applied as a subquery over `documents` aliased as
    // `DOCUMENT_ALIAS`, because the shared filter SQL references that alias.
    if !where_parts.is_empty() {
        sql.push_str(&format!(
            " AND d.id IN (SELECT {DOCUMENT_ALIAS}.id FROM documents {DOCUMENT_ALIAS} WHERE {})",
            where_parts.join(" AND ")
        ));
    }

    let mut stmt = conn
        .prepare(&sql)
        .with_context(|| "failed to prepare search query")?;
    let rows = stmt
        .query_map(params_from_iter(binds), |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, Option<String>>(2)?,
                row.get::<_, i64>(3)?,
                row.get::<_, String>(4)?,
            ))
        })
        .with_context(|| "failed to execute search query")?;

    // Classify every candidate row. The SQL test only guarantees a raw
    // substring match; `match_factor` decides exact / prefix / substring precisely.
    // Alias expansions need whole-value equality in their own field.
    let mut docs: HashMap<i64, Candidate> = HashMap::new();
    for row in rows {
        let (id, path, title, kind, value) = row?;
        let Some(field) = Field::from_kind(kind) else {
            continue;
        };
        let doc = docs.entry(id).or_insert_with(|| Candidate {
            path,
            title,
            best: HashMap::new(),
        });
        let value_words: Vec<String> = words(&value).collect();
        let value_lower = value.to_lowercase();
        for (term_idx, term) in terms.iter().enumerate() {
            let factor = match_factor(term, &value_lower, &value_words);
            if factor > 0.0 {
                doc.record(term_idx, field, factor);
            }
        }
        if let Some(hit) = expansions.get(&(kind, value_lower)) {
            for &slot in hit {
                doc.record(slot, field, ALIAS_FACTOR);
            }
        }
    }

    // Only slots of positive phrases score; excluded-only slots never do.
    let scoring: BTreeSet<usize> = parsed
        .required
        .iter()
        .chain(&parsed.bare)
        .flat_map(|p| {
            p.words
                .iter()
                .filter_map(|w| slots.word(w))
                .chain(slots.phrase(p))
        })
        .collect();

    let mut results: Vec<SearchResult> = docs
        .into_iter()
        .filter(|(_, doc)| doc.passes(&parsed, &slots))
        .filter_map(|(id, doc)| {
            // Per slot, each field counts once (its best value), so many matching
            // tags cannot outweigh a title match.
            let score: f64 = doc
                .best
                .iter()
                .filter(|((slot, _), _)| scoring.contains(slot))
                .map(|((_, field), factor)| field.weight() * factor)
                .sum();
            (score > 0.0).then(|| SearchResult {
                id,
                path: doc.path,
                title: doc.title,
                score: (score * 10.0).round() / 10.0,
            })
        })
        .collect();

    // Full sort before truncation: HashMap order must never affect output.
    results.sort_by(|a, b| {
        b.score
            .total_cmp(&a.score)
            .then_with(|| a.path.cmp(&b.path))
    });
    results.truncate(limit);
    Ok(results)
}

/// Per-document scoring state accumulated while reading candidate rows.
struct Candidate {
    /// Exact `documents.path`, carried through to [`SearchResult::path`].
    path: String,
    /// `documents.title`, carried through to [`SearchResult::title`].
    title: Option<String>,
    /// Best match factor per (slot index, field); see [`Slots`].
    ///
    /// Keeping only the maximum per pair is what makes a term count once per
    /// field kind, regardless of how many values of that kind match, and what
    /// lets a direct exact match beat an alias match of the same slot.
    best: HashMap<(usize, Field), f64>,
}

impl Candidate {
    /// Keeps the best factor seen for `(slot, field)`.
    fn record(&mut self, slot: usize, field: Field, factor: f64) {
        let best = self.best.entry((slot, field)).or_insert(0.0);
        *best = best.max(factor);
    }

    /// Whether `slot` matched any field of this document with a positive factor.
    fn slot_matches(&self, slot: Option<usize>) -> bool {
        slot.is_some_and(|slot| self.best.keys().any(|(s, _)| *s == slot))
    }

    /// Whether `phrase` matches this document (spec 9.3).
    ///
    /// `all_words` selects the word rule: `+`/`-` phrases need every word to
    /// match; bare phrases match through any word (OR, as unsigned search
    /// always did). A word matches directly or through its alias expansions
    /// (same slot). Independently, a whole-phrase alias hit matches the phrase.
    /// This is the one place that decides "matches".
    fn phrase_matches(&self, slots: &Slots, phrase: &Phrase, all_words: bool) -> bool {
        let mut hits = phrase
            .words
            .iter()
            .map(|w| self.slot_matches(slots.word(w)));
        let words = if all_words {
            hits.all(|hit| hit)
        } else {
            hits.any(|hit| hit)
        };
        words || self.slot_matches(slots.phrase(phrase))
    }

    /// Eligibility from the search text: every required phrase matches, no
    /// excluded phrase matches, and at least one bare phrase matches when any
    /// are present.
    fn passes(&self, parsed: &ParsedText, slots: &Slots) -> bool {
        parsed
            .required
            .iter()
            .all(|p| self.phrase_matches(slots, p, true))
            && !parsed
                .excluded
                .iter()
                .any(|p| self.phrase_matches(slots, p, true))
            && (parsed.bare.is_empty()
                || parsed
                    .bare
                    .iter()
                    .any(|p| self.phrase_matches(slots, p, false)))
    }
}

/// Grades how well `term` matches one field value.
///
/// `value_lower` is the whole value lowercased; `value_words` is the value
/// split by [`words`]. Checks run from strongest to weakest and the first hit
/// wins:
///
/// 1. [`EXACT_FACTOR`] — whole value equals the term, or any word does.
/// 2. [`PREFIX_FACTOR`] — any word starts with the term.
/// 3. [`SUBSTRING_FACTOR`] — term occurs anywhere in the value.
/// 4. `0.0` — no match.
fn match_factor(term: &str, value_lower: &str, value_words: &[String]) -> f64 {
    if value_lower == term || value_words.iter().any(|w| w == term) {
        EXACT_FACTOR
    } else if value_words.iter().any(|w| w.starts_with(term)) {
        PREFIX_FACTOR
    } else if value_lower.contains(term) {
        SUBSTRING_FACTOR
    } else {
        0.0
    }
}

/// Approved alias groups, loaded once per search (spec 9.2).
///
/// Keys are already case-folded in SQLite ([`crate::vocabulary_groups::term_key`]).
struct AliasMap {
    /// Canonical or alias key -> the concepts it names, with their namespace.
    by_key: HashMap<String, Vec<(Namespace, i64)>>,
    /// Concept id -> all its keys (canonical key and alias keys).
    keys_by_concept: HashMap<i64, Vec<String>>,
}

impl AliasMap {
    /// Expansion keys of `key`: every other key of each concept `key` names,
    /// paired with that concept's namespace. Keys in `skip` (the looked-up
    /// spellings themselves) are left out. Direct mapping only: no recursion,
    /// no related concepts.
    fn expand<'a>(&'a self, key: &str, skip: &[String]) -> Vec<(Namespace, &'a str)> {
        let Some(concepts) = self.by_key.get(key) else {
            return Vec::new();
        };
        concepts
            .iter()
            .flat_map(|(ns, id)| {
                self.keys_by_concept
                    .get(id)
                    .into_iter()
                    .flatten()
                    .filter(|k| !skip.contains(k))
                    .map(move |k| (*ns, k.as_str()))
            })
            .collect()
    }
}

/// Reads all concept and alias keys with one statement.
///
/// Returns `None` when no group is stored, so search does no extra work and
/// behaves exactly as without aliases.
fn load_alias_map(conn: &Connection) -> Result<Option<AliasMap>> {
    let mut stmt = conn
        .prepare(
            "SELECT id, namespace, canonical_key FROM concepts
             UNION ALL
             SELECT concept_id, namespace, alias_key FROM concept_aliases",
        )
        .with_context(|| "failed to prepare alias query")?;
    let rows = stmt
        .query_map([], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
            ))
        })
        .with_context(|| "failed to read alias groups")?;
    let mut map = AliasMap {
        by_key: HashMap::new(),
        keys_by_concept: HashMap::new(),
    };
    for row in rows {
        let (id, namespace, key) = row?;
        let Some(ns) = Namespace::ALL.into_iter().find(|n| n.sql() == namespace) else {
            continue;
        };
        map.by_key.entry(key.clone()).or_default().push((ns, id));
        map.keys_by_concept.entry(id).or_default().push(key);
    }
    Ok((!map.by_key.is_empty()).then_some(map))
}

/// Alias lookup keys of a phrase, distinct, in this order: the whole phrase
/// lowercased with inner whitespace collapsed, its words joined by `' '` and
/// by `'-'`, then each word. So `source control`, `Source-Control` and
/// `SOURCE  CONTROL` all reach the key `source control`.
fn lookup_keys(phrase: &Phrase) -> Vec<String> {
    let whole = phrase
        .text
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase();
    let mut keys = vec![whole, phrase.words.join(" "), phrase.words.join("-")];
    keys.extend(phrase.words.iter().cloned());
    let mut seen = BTreeSet::new();
    keys.retain(|k| !k.is_empty() && seen.insert(k.clone()));
    keys
}

/// Name of the scoring slot of a whole-phrase alias hit.
///
/// Multiword phrases use their words joined by a space, so every spelling of
/// one phrase shares one slot; a space never occurs in a word slot name.
fn phrase_slot_name(phrase: &Phrase) -> String {
    if phrase.words.len() > 1 {
        phrase.words.join(" ")
    } else {
        phrase
            .text
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .to_lowercase()
    }
}

/// Scoring slots (spec 14): the distinct words of all phrases, followed by
/// one slot per phrase with a whole-phrase alias hit. A slot index is the
/// first half of a [`Candidate::best`] key.
struct Slots {
    /// Slot names: words first, then phrase slot names.
    names: Vec<String>,
    /// Number of word slots (`names[..words]`).
    words: usize,
}

impl Slots {
    fn word(&self, word: &str) -> Option<usize> {
        self.names[..self.words].iter().position(|n| n == word)
    }

    fn phrase(&self, phrase: &Phrase) -> Option<usize> {
        let name = phrase_slot_name(phrase);
        self.names[self.words..]
            .iter()
            .position(|n| *n == name)
            .map(|i| i + self.words)
    }

    fn phrase_or_insert(&mut self, phrase: &Phrase) -> usize {
        self.phrase(phrase).unwrap_or_else(|| {
            self.names.push(phrase_slot_name(phrase));
            self.names.len() - 1
        })
    }
}

/// Alias expansions of the parsed text: `(field kind, key) -> slots` it
/// scores into. A `BTreeMap` keeps the SQL bind order deterministic.
type Expansions = BTreeMap<(i64, String), BTreeSet<usize>>;

/// Resolves every phrase and word against the alias map (spec 9.2).
///
/// A word's expansions score into the word's slot; a whole-phrase hit (a
/// lookup key that is not one of the phrase's words) gets the phrase slot.
fn resolve_aliases(aliases: &AliasMap, parsed: &ParsedText, slots: &mut Slots) -> Expansions {
    let mut out = Expansions::new();
    let mut add = |ns: Namespace, key: &str, slot: usize| {
        out.entry((Field::from(ns).kind(), key.to_string()))
            .or_default()
            .insert(slot);
    };
    for (slot, word) in slots.names[..slots.words].iter().enumerate() {
        for (ns, key) in aliases.expand(word, std::slice::from_ref(word)) {
            add(ns, key, slot);
        }
    }
    for phrase in parsed
        .required
        .iter()
        .chain(&parsed.bare)
        .chain(&parsed.excluded)
    {
        let whole: Vec<String> = lookup_keys(phrase)
            .into_iter()
            .filter(|k| !phrase.words.contains(k))
            .collect();
        for key in &whole {
            for (ns, expansion) in aliases.expand(key, &whole) {
                let slot = slots.phrase_or_insert(phrase);
                add(ns, expansion, slot);
            }
        }
    }
    out
}

/// Registers `kb_lower(text)`: Unicode-aware lowercase via [`str::to_lowercase`].
///
/// SQLite's built-in `lower()` and `LIKE` fold ASCII only. Registered per call
/// because the function lives on the connection; re-registering is cheap and
/// keeps `search` usable on any connection. NULL in, NULL out.
fn register_kb_lower(conn: &Connection) -> Result<()> {
    conn.create_scalar_function(
        "kb_lower",
        1,
        FunctionFlags::SQLITE_UTF8 | FunctionFlags::SQLITE_DETERMINISTIC,
        |ctx| Ok(ctx.get::<Option<String>>(0)?.map(|s| s.to_lowercase())),
    )
    .with_context(|| "failed to register kb_lower SQL function")
}

#[cfg(test)]
mod tests {
    use super::{
        Phrase, SearchFilters, load_alias_map, lookup_keys, match_factor, search, tokenize, words,
    };
    use crate::database::concepts::replace_groups;
    use crate::database::schema::ensure_schema;
    use crate::vocabulary_groups::{Group, GroupDocument, Namespace};
    use rusqlite::Connection;

    fn factor(term: &str, value: &str) -> f64 {
        let words: Vec<String> = words(value).collect();
        match_factor(term, &value.to_lowercase(), &words)
    }

    fn db() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        ensure_schema(&conn).unwrap();
        conn.execute_batch(
            "
            INSERT INTO documents(id, path, title, description, doc_type, content_hash, indexed_at_utc) VALUES
              (1, 'KB/git/ssh.md', 'Git SSH Configuration', 'Keys for remotes', 'Reference', 'h', 't'),
              (2, 'KB/git/branching.md', 'Git Branching', NULL, 'Guide', 'h', 't'),
              (3, 'KB/rust/memory.md', 'Memory Model', 'Ownership and borrowing', 'Reference', 'h', 't'),
              (4, 'KB/misc/legit.md', 'Legit Tricks', NULL, 'Note', 'h', 't');
            INSERT INTO tags(id, name) VALUES (1, 'debug'), (2, 'wip'), (3, 'ssh');
            INSERT INTO document_tags VALUES (1, 1), (1, 3), (2, 1), (2, 2);
            INSERT INTO technologies(id, name) VALUES (1, 'git'), (2, 'rust');
            INSERT INTO document_technologies VALUES (1, 1), (2, 1), (3, 2);
            ",
        )
        .unwrap();
        conn
    }

    fn paths(results: &[super::SearchResult]) -> Vec<&str> {
        results.iter().map(|r| r.path.as_str()).collect()
    }

    #[test]
    fn tokenize_lowercases_and_drops_stop_words() {
        assert_eq!(
            tokenize("How to use SSH keys with Git"),
            vec!["use", "ssh", "keys", "git"]
        );
        assert_eq!(
            tokenize("SSH key usage in Git"),
            vec!["ssh", "key", "usage", "git"]
        );
        assert_eq!(tokenize("git, GIT git"), vec!["git"]);
        assert!(tokenize("the of and").is_empty());
    }

    #[test]
    fn match_factor_prefers_exact_then_prefix_then_substring() {
        assert_eq!(factor("git", "Git Branching"), 1.0);
        assert_eq!(factor("git", "GitHub Actions"), 0.7);
        assert_eq!(factor("git", "Legit"), 0.4);
        assert_eq!(factor("git", "Rust"), 0.0);
    }

    #[test]
    fn multi_term_match_ranks_higher() {
        let conn = db();
        let results = search(&conn, "ssh git", &SearchFilters::default(), 10).unwrap();
        assert_eq!(results[0].path, "KB/git/ssh.md");
        assert_eq!(results[1].path, "KB/git/branching.md");
        assert!(results[0].score > results[1].score);
    }

    #[test]
    fn scores_use_field_weights() {
        let conn = db();
        let results = search(&conn, "git", &SearchFilters::default(), 10).unwrap();
        // title exact (10) + technology exact (5)
        assert_eq!(results[0].score, 15.0);
        let legit = results
            .iter()
            .find(|r| r.path == "KB/misc/legit.md")
            .unwrap();
        assert_eq!(legit.score, 4.0);
    }

    #[test]
    fn ties_are_ordered_by_path() {
        let conn = db();
        let results = search(&conn, "git", &SearchFilters::default(), 10).unwrap();
        assert_eq!(
            paths(&results),
            vec!["KB/git/branching.md", "KB/git/ssh.md", "KB/misc/legit.md"]
        );
    }

    #[test]
    fn tag_expression_restricts_candidates() {
        let conn = db();
        let filters =
            SearchFilters::parse(None, None, Some("+debug,-wip"), None, None, None).unwrap();
        let results = search(&conn, "git", &filters, 10).unwrap();
        assert_eq!(paths(&results), vec!["KB/git/ssh.md"]);
    }

    #[test]
    fn multiple_filters_are_anded() {
        let conn = db();
        let filters =
            SearchFilters::parse(Some("Reference"), None, None, None, Some("rust"), None).unwrap();
        let results = search(&conn, "memory git", &filters, 10).unwrap();
        assert_eq!(paths(&results), vec!["KB/rust/memory.md"]);
    }

    #[test]
    fn invalid_expression_is_rejected() {
        let err = SearchFilters::parse(None, None, Some("version control"), None, None, None)
            .unwrap_err();
        assert!(err.to_string().contains("invalid filter expression"));
    }

    #[test]
    fn limit_and_empty_results() {
        let conn = db();
        let results = search(&conn, "git", &SearchFilters::default(), 1).unwrap();
        assert_eq!(results.len(), 1);
        let none = search(&conn, "kubernetes", &SearchFilters::default(), 10).unwrap();
        assert!(none.is_empty());
    }

    fn scored(conn: &Connection, text: &str) -> Vec<(String, f64)> {
        search(conn, text, &SearchFilters::default(), 10)
            .unwrap()
            .into_iter()
            .map(|r| (r.path, r.score))
            .collect()
    }

    fn owned(expected: &[(&str, f64)]) -> Vec<(String, f64)> {
        expected.iter().map(|(p, s)| (p.to_string(), *s)).collect()
    }

    /// Baseline captured from the implementation before signed text existed
    /// (commit 11746e2): unsigned text must keep identical results and scores.
    #[test]
    fn unsigned_text_scores_unchanged() {
        let conn = db();
        assert_eq!(
            scored(&conn, "git ssh"),
            owned(&[
                ("KB/git/ssh.md", 28.0),
                ("KB/git/branching.md", 15.0),
                ("KB/misc/legit.md", 4.0),
            ])
        );
        assert_eq!(
            scored(&conn, "How to use SSH keys with Git"),
            owned(&[
                ("KB/git/ssh.md", 33.0),
                ("KB/git/branching.md", 15.0),
                ("KB/misc/legit.md", 4.0),
            ])
        );
        assert_eq!(
            scored(&conn, "git, rust"),
            owned(&[
                ("KB/git/branching.md", 15.0),
                ("KB/git/ssh.md", 15.0),
                ("KB/rust/memory.md", 5.0),
                ("KB/misc/legit.md", 4.0),
            ])
        );
    }

    #[test]
    fn required_terms_all_match() {
        let conn = db();
        let results = search(&conn, "+git,+ssh", &SearchFilters::default(), 10).unwrap();
        assert_eq!(paths(&results), vec!["KB/git/ssh.md"]);
    }

    #[test]
    fn required_plus_bare_needs_one_bare() {
        let conn = db();
        let results = search(&conn, "+git,ssh", &SearchFilters::default(), 10).unwrap();
        assert_eq!(paths(&results), vec!["KB/git/ssh.md"]);
        let results = search(&conn, "+git,ssh,branching", &SearchFilters::default(), 10).unwrap();
        let mut got = paths(&results);
        got.sort();
        assert_eq!(got, vec!["KB/git/branching.md", "KB/git/ssh.md"]);
    }

    #[test]
    fn excluded_term_drops_docs() {
        let conn = db();
        let results = search(&conn, "git,-ssh", &SearchFilters::default(), 10).unwrap();
        assert_eq!(
            paths(&results),
            vec!["KB/git/branching.md", "KB/misc/legit.md"]
        );
        // Excluded phrases never add to the score.
        assert_eq!(results[0].score, 15.0);
    }

    #[test]
    fn required_multiword_needs_all_words() {
        let conn = db();
        conn.execute_batch(
            "INSERT INTO documents(id, path, title, description, doc_type, content_hash, indexed_at_utc)
               VALUES (5, 'KB/net/tunnels.md', 'SSH Tunnels', NULL, 'Note', 'h', 't');",
        )
        .unwrap();
        // Bare, the same words are OR-ed: the ssh-only document matches.
        let bare = search(&conn, "ssh keys", &SearchFilters::default(), 10).unwrap();
        assert!(paths(&bare).contains(&"KB/net/tunnels.md"));
        let results = search(&conn, "+ssh keys", &SearchFilters::default(), 10).unwrap();
        assert_eq!(paths(&results), vec!["KB/git/ssh.md"]);
    }

    #[test]
    fn only_excluded_errors() {
        let conn = db();
        let err = search(&conn, "-git", &SearchFilters::default(), 10).unwrap_err();
        assert_eq!(err.to_string(), "search needs at least one positive term");
    }

    #[test]
    fn conflicting_signs_error() {
        let conn = db();
        assert!(search(&conn, "+git,-git", &SearchFilters::default(), 10).is_err());
    }

    #[test]
    fn conflicting_signs_case_insensitive() {
        let conn = db();
        let err = search(&conn, "+Git,-git", &SearchFilters::default(), 10).unwrap_err();
        assert!(err.to_string().contains("conflicting filter"), "{err}");
    }

    #[test]
    fn sign_only_terms_ignored() {
        let conn = db();
        assert!(
            search(&conn, "-", &SearchFilters::default(), 10)
                .unwrap()
                .is_empty()
        );
        assert!(
            search(&conn, ",", &SearchFilters::default(), 10)
                .unwrap()
                .is_empty()
        );
        assert_eq!(scored(&conn, "git,+"), scored(&conn, "git"));
    }

    #[test]
    fn signed_stopword_phrase_errors() {
        let conn = db();
        assert!(search(&conn, "+the", &SearchFilters::default(), 10).is_err());
        assert!(search(&conn, "-the,git", &SearchFilters::default(), 10).is_err());
        // A bare stop-word phrase is still dropped silently.
        assert!(
            search(&conn, "the", &SearchFilters::default(), 10)
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn non_ascii_case_is_folded() {
        let conn = db();
        conn.execute_batch(
            "
            INSERT INTO documents(id, path, title, description, doc_type, content_hash, indexed_at_utc)
              VALUES (5, 'KB/de/ueber.md', 'Über Ärger', NULL, 'Note', 'h', 't');
            INSERT INTO tags(id, name) VALUES (4, 'ŁÓDŹ');
            INSERT INTO document_tags VALUES (5, 4);
            ",
        )
        .unwrap();

        // Exact word in title, typed in either case.
        for text in ["über", "ÜBER"] {
            let results = search(&conn, text, &SearchFilters::default(), 10).unwrap();
            assert_eq!(paths(&results), vec!["KB/de/ueber.md"], "query {text:?}");
            assert_eq!(results[0].score, 10.0);
        }
        // Prefix of a non-ASCII word, and a non-ASCII tag.
        assert_eq!(
            paths(&search(&conn, "ärg", &SearchFilters::default(), 10).unwrap()),
            vec!["KB/de/ueber.md"]
        );
        assert_eq!(
            paths(&search(&conn, "łódź", &SearchFilters::default(), 10).unwrap()),
            vec!["KB/de/ueber.md"]
        );
        // Diacritics are not folded.
        assert!(
            search(&conn, "uber", &SearchFilters::default(), 10)
                .unwrap()
                .is_empty()
        );
    }

    fn alias_groups() -> GroupDocument {
        let mut doc = GroupDocument::default();
        doc.get_mut(Namespace::Topic).groups.push(Group {
            canonical: "version-control".into(),
            aliases: vec!["source control".into(), "scm".into()],
        });
        doc.get_mut(Namespace::Technology).groups.push(Group {
            canonical: "git".into(),
            aliases: vec!["git scm".into()],
        });
        doc.normalize();
        doc
    }

    fn import(conn: &mut Connection, doc: &GroupDocument) {
        let tx = conn.transaction().unwrap();
        replace_groups(&tx, doc).unwrap();
        tx.commit().unwrap();
    }

    /// `db()` plus alias-relevant metadata, kept separate so the baseline
    /// fixture (and `unsigned_text_scores_unchanged`) is untouched. With
    /// `groups`, the alias groups of [`alias_groups`] are imported.
    fn alias_db(groups: bool) -> Connection {
        let mut conn = db();
        conn.execute_batch(
            "
            INSERT INTO documents(id, path, title, description, doc_type, content_hash, indexed_at_utc)
              VALUES (5, 'KB/git/internals.md', 'Git Internals', NULL, 'Note', 'h', 't');
            INSERT INTO topics(id, name) VALUES
              (1, 'version-control'), (2, 'git'), (3, 'version-control-tools');
            INSERT INTO document_topics VALUES (2, 1), (5, 2), (4, 3);
            INSERT INTO tags(id, name) VALUES (5, 'github'), (6, 'scmd');
            INSERT INTO document_tags VALUES (3, 5), (4, 6);
            ",
        )
        .unwrap();
        if groups {
            import(&mut conn, &alias_groups());
        }
        conn
    }

    fn score_of(conn: &Connection, text: &str, path: &str) -> Option<f64> {
        scored(conn, text)
            .into_iter()
            .find(|(p, _)| p == path)
            .map(|(_, s)| s)
    }

    #[test]
    fn lookup_keys_cover_spellings_and_words() {
        let phrase = |text: &str| Phrase {
            text: text.into(),
            words: tokenize(text),
        };
        assert_eq!(
            lookup_keys(&phrase("Source-Control")),
            vec!["source-control", "source control", "source", "control"]
        );
        assert_eq!(
            lookup_keys(&phrase("  Source   Control ")),
            vec!["source control", "source-control", "source", "control"]
        );
        assert_eq!(lookup_keys(&phrase("scm")), vec!["scm"]);
    }

    #[test]
    fn alias_phrase_finds_canonical() {
        let with = alias_db(true);
        let results = scored(&with, "source control");
        // `control` matches the topic word directly (4.0); the whole-phrase
        // alias adds its own (phrase, topic) slot: 4 × 0.9 = 3.6.
        assert_eq!(results[0], ("KB/git/branching.md".to_string(), 7.6));
        let without = alias_db(false);
        assert_eq!(
            score_of(&without, "source control", "KB/git/branching.md"),
            Some(4.0)
        );
        // `+source control` needs the alias: `source` is nowhere in doc 2.
        assert_eq!(
            paths(&search(&with, "+source control", &SearchFilters::default(), 10).unwrap()),
            vec!["KB/git/branching.md"]
        );
    }

    #[test]
    fn alias_spelling_variants() {
        let conn = alias_db(true);
        let expected = scored(&conn, "source control");
        assert_eq!(scored(&conn, "Source-Control"), expected);
        assert_eq!(scored(&conn, "SOURCE CONTROL"), expected);
    }

    #[test]
    fn alias_namespace_scoped() {
        let with = alias_db(true);
        let without = alias_db(false);
        // Technology `git` gets the alias slot: title 10 + tech 5 + 5 × 0.9.
        assert_eq!(score_of(&with, "git scm", "KB/git/ssh.md"), Some(19.5));
        assert_eq!(score_of(&without, "git scm", "KB/git/ssh.md"), Some(15.0));
        // Title `Git Internals` and topic `git` are not technology values.
        assert_eq!(
            score_of(&with, "git scm", "KB/git/internals.md"),
            Some(14.0)
        );
        assert_eq!(
            score_of(&with, "git scm", "KB/git/internals.md"),
            score_of(&without, "git scm", "KB/git/internals.md")
        );
    }

    #[test]
    fn no_related_expansion() {
        let with = alias_db(true);
        let without = alias_db(false);
        // Doc 3 (tag `github`) keeps only its plain prefix hit on `git`.
        assert_eq!(
            score_of(&with, "git scm", "KB/rust/memory.md"),
            score_of(&without, "git scm", "KB/rust/memory.md")
        );
        assert!(
            !paths(&search(&with, "+git scm", &SearchFilters::default(), 10).unwrap())
                .contains(&"KB/rust/memory.md")
        );
    }

    #[test]
    fn alias_whole_value_only() {
        let with = alias_db(true);
        let without = alias_db(false);
        // Doc 4: tag `scmd`, topic `version-control-tools`: no alias hit.
        assert_eq!(score_of(&with, "scm", "KB/misc/legit.md"), Some(2.1));
        assert_eq!(
            score_of(&with, "scm", "KB/misc/legit.md"),
            score_of(&without, "scm", "KB/misc/legit.md")
        );
        assert_eq!(score_of(&with, "scm", "KB/git/branching.md"), Some(3.6));
    }

    #[test]
    fn ranking_exact_over_alias_over_prefix() {
        let mut conn = Connection::open_in_memory().unwrap();
        ensure_schema(&conn).unwrap();
        conn.execute_batch(
            "
            INSERT INTO documents(id, path, title, description, doc_type, content_hash, indexed_at_utc) VALUES
              (1, 'a/exact.md', 'Alpha', NULL, 'Note', 'h', 't'),
              (2, 'b/alias.md', 'Beta', NULL, 'Note', 'h', 't'),
              (3, 'c/prefix.md', 'Gamma', NULL, 'Note', 'h', 't'),
              (4, 'd/exact.md', 'Delta', NULL, 'Note', 'h', 't'),
              (5, 'e/alias.md', 'Epsilon', NULL, 'Note', 'h', 't'),
              (6, 'f/prefix.md', 'Zeta', NULL, 'Note', 'h', 't');
            INSERT INTO technologies(id, name) VALUES (1, 'git scm'), (2, 'git'), (3, 'gitx scmx');
            INSERT INTO document_technologies VALUES (1, 1), (2, 2), (3, 3);
            INSERT INTO topics(id, name) VALUES (1, 'scm'), (2, 'source control'), (3, 'scmx');
            INSERT INTO document_topics VALUES (4, 1), (5, 2), (6, 3);
            ",
        )
        .unwrap();
        import(&mut conn, &alias_groups());
        assert_eq!(
            scored(&conn, "git scm"),
            owned(&[
                ("a/exact.md", 10.0),
                ("b/alias.md", 9.5),
                ("c/prefix.md", 7.0),
                ("d/exact.md", 4.0),
                ("e/alias.md", 3.6),
                ("f/prefix.md", 2.8),
            ])
        );
        assert_eq!(
            scored(&conn, "scm"),
            owned(&[
                ("a/exact.md", 5.0),
                ("d/exact.md", 4.0),
                ("e/alias.md", 3.6),
                ("c/prefix.md", 3.5),
                ("f/prefix.md", 2.8),
            ])
        );
    }

    #[test]
    fn required_alias_phrase() {
        let conn = alias_db(true);
        let results = search(
            &conn,
            "+source control,branching",
            &SearchFilters::default(),
            10,
        )
        .unwrap();
        assert_eq!(paths(&results), vec!["KB/git/branching.md"]);
    }

    #[test]
    fn excluded_alias() {
        let conn = alias_db(true);
        let got = paths_owned(&conn, "git,-scm");
        assert!(!got.contains(&"KB/git/branching.md".to_string()));
        assert!(got.contains(&"KB/git/ssh.md".to_string()));
        // Without groups, `scm` matches nothing and excludes nothing.
        let without = alias_db(false);
        assert!(paths_owned(&without, "git,-scm").contains(&"KB/git/branching.md".to_string()));
    }

    fn paths_owned(conn: &Connection, text: &str) -> Vec<String> {
        scored(conn, text).into_iter().map(|(p, _)| p).collect()
    }

    #[test]
    fn no_groups_no_change() {
        let conn = db();
        assert!(load_alias_map(&conn).unwrap().is_none());
        assert_eq!(
            scored(&conn, "git ssh"),
            owned(&[
                ("KB/git/ssh.md", 28.0),
                ("KB/git/branching.md", 15.0),
                ("KB/misc/legit.md", 4.0),
            ])
        );
        // Imported groups that no lookup key hits change nothing either.
        let with = alias_db(true);
        let without = alias_db(false);
        for text in ["ssh", "memory rust", "+git,branching", "git,-ssh"] {
            assert_eq!(scored(&with, text), scored(&without, text), "text {text:?}");
        }
    }
}
