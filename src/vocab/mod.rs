//! Controlled vocabulary of tags.
//!
//! `vocab.yaml` is the single source of truth for the canonical tags the KB
//! uses and their synonyms. This module owns everything derived from it:
//!
//! * [`VocabEntry`] / [`VocabFile`]: the YAML model.
//! * [`tag_slug`]: the one spelling rule every tag follows.
//! * [`CompiledVocab`]: case- and spelling-insensitive lookup from any
//!   synonym to its canonical tag, used to classify the model's tags into
//!   known tags and candidates for review, and to resolve search queries.
//! * [`Rejected`]: terms a review decided must never become candidates
//!   again; [`CompiledVocab::classify`] and the review queue drop them.
//!
//! Submodules hold the vocabulary review cycle: [`tag_audit`] builds the
//! review request from the candidate queue, [`apply`] applies the reply.

pub mod apply;
pub mod mention;
pub mod tag_audit;

use anyhow::{Context, Result};
use mention::MentionText;
use serde::Deserialize;
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::Path;

/// What a tag names. Internal to the vocabulary, never written to notes:
/// it only decides which evidence the document must hold (see
/// [`CompiledVocab::classify`]) and helps the reviewing LLM.
#[derive(Debug, Deserialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    /// A named tool, library, product or platform: must be mentioned.
    Tool,
    /// A programming or markup language: mentioned or used in a code block.
    Language,
    /// A broad area.
    Topic,
    /// An idea, pattern or technique.
    Concept,
}

impl Kind {
    /// Every kind, in the order `vocab.yaml` groups its entries.
    pub const ALL: [Kind; 4] = [Kind::Language, Kind::Topic, Kind::Tool, Kind::Concept];

    pub fn as_str(self) -> &'static str {
        match self {
            Kind::Tool => "tool",
            Kind::Language => "language",
            Kind::Topic => "topic",
            Kind::Concept => "concept",
        }
    }
}

/// One controlled tag: its canonical slug plus accepted synonyms.
///
/// `note` is documentation for humans and the reviewing LLM; the program
/// only keeps it so rewriting the file (`vocab-apply`) does not lose it.
/// Unknown keys are errors: a rewrite would silently drop them.
#[derive(Debug, Deserialize, Clone, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct VocabEntry {
    pub canonical: String,
    #[serde(default)]
    pub aliases: Vec<String>,
    #[serde(default)]
    pub kind: Option<Kind>,
    #[serde(default)]
    pub note: Option<String>,
}

impl VocabEntry {
    /// `canonical (alias1, alias2)` for prompts. Aliases with the same slug
    /// as the canonical (`SQLite` for `sqlite`) are left out: they tell the
    /// reader nothing new.
    pub fn compact_label(&self) -> String {
        let canon = tag_slug(&self.canonical);
        let aliases: Vec<&str> = self
            .aliases
            .iter()
            .map(String::as_str)
            .filter(|a| tag_slug(a) != canon)
            .collect();
        if aliases.is_empty() {
            self.canonical.clone()
        } else {
            format!("{} ({})", self.canonical, aliases.join(", "))
        }
    }

    /// Every spelling of this entry: canonical and aliases.
    fn spellings(&self) -> impl Iterator<Item = &String> {
        std::iter::once(&self.canonical).chain(&self.aliases)
    }
}

/// A term a review rejected (code identifier, generic word, ...). It is
/// dropped wherever it shows up: never a tag, never a candidate again.
#[derive(Debug, Deserialize, Clone, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Rejected {
    pub term: String,
    pub reason: String,
}

/// The whole `vocab.yaml`: one list of tags plus the rejected terms.
///
/// Sections of the old four-field format (`topics:`, `technologies:`,
/// `languages:`) are rejected, so they are merged into `tags:` instead of
/// being silently ignored.
#[derive(Debug, Deserialize, Default, Clone, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct VocabFile {
    #[serde(default)]
    pub tags: Vec<VocabEntry>,
    #[serde(default)]
    pub rejected: Vec<Rejected>,
}

impl VocabFile {
    pub fn load(path: &Path) -> Result<Self> {
        let raw = fs::read_to_string(path).with_context(|| format!("Failed to read {:?}", path))?;
        serde_yaml::from_str(&raw).with_context(|| {
            format!(
                "Invalid vocabulary {:?} (only a `tags:` list is supported; merge old \
                 topics/technologies/languages sections into it, with `kind:`)",
                path
            )
        })
    }

    /// Write [`VocabFile::render`] to `path` atomically: a temp file next to
    /// it, then a rename, so a crash never leaves half a vocabulary.
    pub fn save(&self, path: &Path) -> Result<()> {
        let mut tmp = path.as_os_str().to_owned();
        tmp.push(".tmp");
        let tmp = std::path::PathBuf::from(tmp);
        fs::write(&tmp, self.render()).with_context(|| format!("Failed to write {:?}", tmp))?;
        fs::rename(&tmp, path).with_context(|| format!("Failed to replace {:?}", path))
    }

    /// The whole file in its one fixed layout.
    ///
    /// * A fixed header comment (comments of a hand-edited file are not
    ///   kept: the data model has no place for them).
    /// * `tags:` grouped by kind in [`Kind::ALL`] order, entries without a
    ///   kind last, a blank line between groups; within a group entries
    ///   keep their order. Fields in order canonical, kind, note, aliases.
    /// * `rejected:` sorted by term, omitted when empty.
    ///
    /// Every scalar is quoted by serde_yaml where needed, so
    /// `serde_yaml::from_str(&v.render())` gives back the same data (up to
    /// the grouping and sorting above).
    pub fn render(&self) -> String {
        let mut out = String::from(HEADER);
        out.push_str("tags:\n");
        let groups = Kind::ALL.iter().map(|k| Some(*k)).chain([None]);
        let mut first = true;
        for kind in groups {
            let members: Vec<&VocabEntry> = self.tags.iter().filter(|e| e.kind == kind).collect();
            if members.is_empty() {
                continue;
            }
            if !first {
                out.push('\n');
            }
            first = false;
            for e in members {
                out.push_str(&format!(
                    "  - canonical: {}\n",
                    yaml_scalar(&e.canonical, false)
                ));
                if let Some(k) = e.kind {
                    out.push_str(&format!("    kind: {}\n", k.as_str()));
                }
                if let Some(note) = &e.note {
                    out.push_str(&format!("    note: {}\n", yaml_scalar(note, false)));
                }
                if !e.aliases.is_empty() {
                    let list: Vec<String> =
                        e.aliases.iter().map(|a| yaml_scalar(a, true)).collect();
                    out.push_str(&wrap_flow_list("    aliases: [", &list));
                }
            }
        }
        if !self.rejected.is_empty() {
            let mut rejected: Vec<&Rejected> = self.rejected.iter().collect();
            rejected.sort_by(|a, b| a.term.cmp(&b.term));
            out.push_str("\nrejected:\n");
            for r in rejected {
                out.push_str(&format!(
                    "  - {{term: {}, reason: {}}}\n",
                    yaml_scalar(&r.term, true),
                    yaml_scalar(&r.reason, true)
                ));
            }
        }
        out
    }

    /// Build the lookup used to classify tags and resolve search terms.
    pub fn compile(&self) -> CompiledVocab {
        CompiledVocab::new(self)
    }

    /// Read the readable YAML schema template as the JSON Schema sent to
    /// the server.
    pub fn load_llm_schema(template_path: &Path) -> Result<Value> {
        let raw = fs::read_to_string(template_path)
            .with_context(|| format!("Failed to read schema template {:?}", template_path))?;
        serde_yaml::from_str(&raw)
            .with_context(|| format!("Invalid schema template {:?}", template_path))
    }
}

/// Header comment of a rendered `vocab.yaml`.
const HEADER: &str = "\
# Controlled tags. `canonical` is the tag written to notes (lowercase slug);
# `aliases` are any other spellings the model or a search may use.
# `kind` (tool | language | topic | concept) is internal: a known tool must
# be mentioned in the document, a known language mentioned or used in code.
# `rejected` terms never become candidates again (set by vocab-apply).
# This file is rewritten by vocab-apply: comments other than this are lost.
";

/// Width a rendered line is wrapped at (a single long item may exceed it).
const WRAP_WIDTH: usize = 80;

/// A flow sequence `prefix item, item, ...]\n`, wrapped before an item that
/// would pass [`WRAP_WIDTH`]; continuation lines are indented six spaces,
/// deeper than the mapping key, as YAML requires inside a flow collection.
fn wrap_flow_list(prefix: &str, items: &[String]) -> String {
    const INDENT: &str = "      ";
    let mut out = String::from(prefix);
    let mut line_len = prefix.len();
    for (i, item) in items.iter().enumerate() {
        let tail = if i + 1 == items.len() { "]" } else { "," };
        if i > 0 {
            if line_len + 1 + item.len() + tail.len() > WRAP_WIDTH {
                out.push('\n');
                out.push_str(INDENT);
                line_len = INDENT.len();
            } else {
                out.push(' ');
                line_len += 1;
            }
        }
        out.push_str(item);
        out.push_str(tail);
        line_len += item.len() + tail.len();
    }
    out.push('\n');
    out
}

/// One YAML scalar, quoted by serde_yaml when plain style would change its
/// meaning (`yes`, `1`, `a: b`, `# x`). Inside a flow collection (`flow`)
/// the flow indicators `,[]{}` also need quoting, which block-style serde
/// output does not do, and multi-line text would come out as a block
/// scalar; such values are written as a JSON string, which is a valid YAML
/// double-quoted scalar.
fn yaml_scalar(s: &str, flow: bool) -> String {
    let plain = serde_yaml::to_string(s).unwrap_or_default();
    let plain = plain.trim_end_matches('\n');
    let quoted = plain.starts_with('\'') || plain.starts_with('"');
    if !plain.contains('\n') && (quoted || !(flow && s.contains([',', '[', ']', '{', '}']))) {
        plain.to_string()
    } else {
        serde_json::to_string(s).unwrap_or_default()
    }
}

/// The one spelling rule for tags: lowercase, safe for tag-based tools like
/// Obsidian (letters, digits, `-`).
///
/// * `c++` -> `cpp`, `c#` -> `csharp`, `.net` -> `dotnet` (a `+` becomes
///   `p`, a `#` becomes `sharp`, a leading `.` becomes `dot`);
/// * whitespace, `_`, `.`, `/`, `:` become `-`; runs collapse, ends trimmed;
/// * a trailing ` (…)` is dropped: `Actor Model (concurrency)` ->
///   `actor-model`;
/// * other punctuation is dropped (`gRPC` -> `grpc`, `O'Reilly` -> `oreilly`);
/// * a result made of digits only is not a valid tag: returns `""`.
pub fn tag_slug(raw: &str) -> String {
    let s = raw.trim();
    let s = strip_parenthesized_suffix(s).unwrap_or(s);
    let lower = s.to_lowercase();
    let lower = match lower.strip_prefix('.') {
        Some(rest) => format!("dot{rest}"),
        None => lower,
    };
    let mut out = String::with_capacity(lower.len());
    for c in lower.chars() {
        match c {
            '+' => out.push('p'),
            '#' => out.push_str("sharp"),
            c if c.is_alphanumeric() => out.push(c),
            // Separator: one `-`, never leading or doubled.
            c if (c.is_whitespace() || matches!(c, '-' | '_' | '.' | '/' | ':'))
                && !out.is_empty()
                && !out.ends_with('-') =>
            {
                out.push('-')
            }
            _ => {}
        }
    }
    let out = out.trim_end_matches('-').to_string();
    if out.chars().all(|c| c.is_ascii_digit()) {
        String::new()
    } else {
        out
    }
}

/// `"SQLite (sqlite3)"` -> `Some("SQLite")`; `None` if `s` doesn't end
/// with a ` (...)` group or nothing is left before it.
fn strip_parenthesized_suffix(s: &str) -> Option<&str> {
    let inner = s.strip_suffix(')')?;
    let open = inner.rfind(" (")?;
    let head = inner[..open].trim_end();
    (!head.is_empty()).then_some(head)
}

/// Result of [`CompiledVocab::classify`].
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Classified {
    /// Canonical tags of known terms: these go into the note's `tags`.
    pub known: Vec<String>,
    /// Unknown terms as slugs: these go into the note's `candidates:` and
    /// the review queue.
    pub candidates: Vec<String>,
}

/// Lookup from any spelling to the canonical tag, built once per batch.
#[derive(Debug, Default)]
pub struct CompiledVocab {
    /// Slug of every spelling (canonical and aliases) -> entry index.
    lookup: HashMap<String, usize>,
    entries: Vec<VocabEntry>,
    /// Slugs of rejected terms.
    rejected: HashSet<String>,
}

impl CompiledVocab {
    pub fn new(v: &VocabFile) -> Self {
        let mut lookup = HashMap::new();
        let mut entries = Vec::new();
        for entry in &v.tags {
            let canon = tag_slug(&entry.canonical);
            if canon.is_empty() {
                continue;
            }
            let index = entries.len();
            for spelling in entry.spellings() {
                let key = tag_slug(spelling);
                if !key.is_empty() {
                    // First entry wins if two entries share a synonym.
                    lookup.entry(key).or_insert(index);
                }
            }
            entries.push(VocabEntry {
                canonical: canon,
                ..entry.clone()
            });
        }
        let rejected = v
            .rejected
            .iter()
            .map(|r| tag_slug(&r.term))
            .filter(|s| !s.is_empty())
            .collect();
        Self {
            lookup,
            entries,
            rejected,
        }
    }

    /// The vocabulary entry `raw` names (any spelling, case, or a copied
    /// `Canonical (aliases)` label), if any.
    fn entry(&self, raw: &str) -> Option<&VocabEntry> {
        self.lookup.get(&tag_slug(raw)).map(|&i| &self.entries[i])
    }

    /// Canonical tag for `raw`, if the vocabulary knows it.
    pub fn resolve(&self, raw: &str) -> Option<&str> {
        self.entry(raw).map(|e| e.canonical.as_str())
    }

    /// True if a review rejected `term` (any spelling with the same slug).
    pub fn is_rejected(&self, term: &str) -> bool {
        self.rejected.contains(&tag_slug(term))
    }

    /// True if `term` is a known spelling.
    pub fn knows(&self, term: &str) -> bool {
        self.entry(term).is_some()
    }

    /// Sort the model's tags into known tags and candidates.
    ///
    /// "The model describes, the code classifies": the model may name any
    /// tag; this method decides what is known. For each item, in order:
    ///
    /// 1. Empty slug (blank, punctuation, digits only) or rejected term:
    ///    skipped.
    /// 2. Known: its canonical tag goes to `known` (deduped, at most
    ///    `max_known`) if the document holds the evidence its kind needs:
    ///    a `tool` must be mentioned (any spelling, whole word); a
    ///    `language` must be mentioned or have a code block. This stops the
    ///    model from tagging tools and languages the document doesn't use.
    /// 3. Unknown: its slug goes to `candidates` (deduped, at most
    ///    `max_candidates`). Candidates never become note tags, so no
    ///    evidence check is needed; the review weeds out bad ones.
    ///    Small models like compound tags (`petalinux-cache`) that hide a
    ///    known tag, so known tags inside an unknown slug (see
    ///    [`CompiledVocab::known_parts`]) are added to `known` as in step 2,
    ///    evidence check included. The compound stays a candidate: it may
    ///    be a new concept of its own.
    pub fn classify(
        &self,
        items: &[String],
        text: &MentionText,
        max_known: usize,
        max_candidates: usize,
    ) -> Classified {
        let mut out = Classified::default();
        let mut seen = HashSet::new();
        for item in items {
            let slug = tag_slug(item);
            if slug.is_empty() || self.rejected.contains(&slug) {
                continue;
            }
            match self.entry(item) {
                Some(entry) => {
                    if Self::has_evidence(entry, text)
                        && out.known.len() < max_known
                        && seen.insert(entry.canonical.clone())
                    {
                        out.known.push(entry.canonical.clone());
                    }
                }
                None => {
                    for entry in self.known_parts(&slug) {
                        if Self::has_evidence(entry, text)
                            && out.known.len() < max_known
                            && seen.insert(entry.canonical.clone())
                        {
                            out.known.push(entry.canonical.clone());
                        }
                    }
                    if out.candidates.len() < max_candidates && seen.insert(slug.clone()) {
                        out.candidates.push(slug);
                    }
                }
            }
        }
        out
    }

    /// Entries named by a run of whole `-`-separated words inside `slug`,
    /// longest runs first, left to right: `ci-cd-pipeline` -> `ci-cd`,
    /// `petalinux-cache` -> `petalinux`. Words inside a match are not
    /// matched again (`ci-cd` does not also yield an entry `ci`). The whole
    /// slug is not checked here: it is unknown, or it would not be asked.
    fn known_parts(&self, slug: &str) -> Vec<&VocabEntry> {
        let words: Vec<&str> = slug.split('-').collect();
        let mut used = vec![false; words.len()];
        let mut found: Vec<&VocabEntry> = Vec::new();
        let mut hits: Vec<(usize, &VocabEntry)> = Vec::new();
        for len in (1..words.len()).rev() {
            for start in 0..=words.len() - len {
                if used[start..start + len].iter().any(|u| *u) {
                    continue;
                }
                if let Some(&i) = self.lookup.get(&words[start..start + len].join("-")) {
                    used[start..start + len].iter_mut().for_each(|u| *u = true);
                    hits.push((start, &self.entries[i]));
                }
            }
        }
        hits.sort_by_key(|(start, _)| *start);
        for (_, entry) in hits {
            if !found.iter().any(|e| e.canonical == entry.canonical) {
                found.push(entry);
            }
        }
        found
    }

    /// Whether the document supports tagging it with `entry` (see
    /// [`CompiledVocab::classify`]).
    fn has_evidence(entry: &VocabEntry, text: &MentionText) -> bool {
        let mentioned = || entry.spellings().any(|s| text.contains_word(s));
        match entry.kind {
            Some(Kind::Tool) => mentioned(),
            Some(Kind::Language) => {
                mentioned() || entry.spellings().any(|s| text.has_code_block(s))
            }
            Some(Kind::Topic) | Some(Kind::Concept) | None => true,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vocab(yaml: &str) -> CompiledVocab {
        serde_yaml::from_str::<VocabFile>(yaml).unwrap().compile()
    }

    fn strings(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| s.to_string()).collect()
    }

    const VOCAB: &str = "
tags:
  - canonical: sqlite
    kind: tool
    aliases: [SQLite, sqlite3]
  - canonical: rust
    kind: language
    aliases: [rs, cargo]
  - canonical: cpp
    kind: language
    aliases: [C++]
  - canonical: concurrency
    kind: concept
    aliases: [async, multithreading]
  - canonical: version-control
    aliases: [git]
";

    #[test]
    fn slug_rules() {
        assert_eq!(tag_slug("C++"), "cpp");
        assert_eq!(tag_slug("C#"), "csharp");
        assert_eq!(tag_slug(".NET"), "dotnet");
        assert_eq!(tag_slug("gRPC"), "grpc");
        assert_eq!(tag_slug("node.js"), "node-js");
        assert_eq!(tag_slug("Actor Model (concurrency)"), "actor-model");
        assert_eq!(tag_slug("  error_handling  "), "error-handling");
        assert_eq!(tag_slug("sqlx::sqlite"), "sqlx-sqlite");
        assert_eq!(tag_slug("--a--b--"), "a-b");
        assert_eq!(tag_slug("O'Reilly"), "oreilly");
        assert_eq!(tag_slug("2024"), "");
        assert_eq!(tag_slug("!!!"), "");
        assert_eq!(tag_slug("Grüße"), "grüße");
    }

    #[test]
    fn old_four_field_vocab_is_rejected() {
        let err = serde_yaml::from_str::<VocabFile>("topics:\n  - canonical: x\n").unwrap_err();
        assert!(err.to_string().contains("topics"), "{err}");
    }

    #[test]
    fn canonical_is_stored_as_slug() {
        let v = vocab("tags:\n  - canonical: Version Control\n");
        assert_eq!(v.resolve("version control"), Some("version-control"));
    }

    #[test]
    fn resolve_any_spelling() {
        let v = vocab(VOCAB);
        assert_eq!(v.resolve("SQLite"), Some("sqlite"));
        assert_eq!(v.resolve("sqlite3"), Some("sqlite"));
        assert_eq!(v.resolve("C++"), Some("cpp"));
        assert_eq!(v.resolve("Multithreading"), Some("concurrency"));
        assert_eq!(v.resolve("SQLite (sqlite3)"), Some("sqlite"));
        assert_eq!(v.resolve("kafka"), None);
    }

    #[test]
    fn compact_label_hides_same_slug_aliases() {
        let e = VocabEntry {
            canonical: "sqlite".into(),
            aliases: strings(&["SQLite", "sqlite3"]),
            kind: None,
            note: None,
        };
        assert_eq!(e.compact_label(), "sqlite (sqlite3)");
    }

    #[test]
    fn known_and_candidates_deduped_and_capped() {
        let v = vocab(VOCAB);
        let text = MentionText::new("plain text");
        let c = v.classify(
            &strings(&[
                "async",
                "Concurrency",
                "Actor Model",
                "actor-model",
                "x1",
                "x2",
                "",
            ]),
            &text,
            5,
            2,
        );
        assert_eq!(c.known, ["concurrency"]);
        assert_eq!(c.candidates, ["actor-model", "x1"]);
    }

    #[test]
    fn tool_must_be_mentioned() {
        let v = vocab(VOCAB);
        let c = v.classify(
            &strings(&["sqlite"]),
            &MentionText::new("uses postgres"),
            5,
            5,
        );
        assert!(c.known.is_empty() && c.candidates.is_empty(), "{c:?}");
        let c = v.classify(
            &strings(&["sqlite"]),
            &MentionText::new("open with sqlite3"),
            5,
            5,
        );
        assert_eq!(c.known, ["sqlite"]);
    }

    #[test]
    fn language_needs_mention_or_code_block() {
        let v = vocab(VOCAB);
        let c = v.classify(&strings(&["rust"]), &MentionText::new("nothing"), 5, 5);
        assert!(c.known.is_empty());
        let c = v.classify(
            &strings(&["rust"]),
            &MentionText::new("run cargo build"),
            5,
            5,
        );
        assert_eq!(c.known, ["rust"]);
        let c = v.classify(
            &strings(&["Rust"]),
            &MentionText::new("```rust\nfn main() {}\n```"),
            5,
            5,
        );
        assert_eq!(c.known, ["rust"]);
    }

    #[test]
    fn concepts_and_unkinded_need_no_evidence() {
        let v = vocab(VOCAB);
        let c = v.classify(
            &strings(&["concurrency", "version-control"]),
            &MentionText::new("x"),
            5,
            5,
        );
        assert_eq!(c.known, ["concurrency", "version-control"]);
    }

    const COMPOUND_VOCAB: &str = "
tags:
  - canonical: petalinux
    kind: tool
  - canonical: yocto
    kind: tool
  - canonical: ci-cd
    kind: concept
";

    #[test]
    fn known_tag_inside_compound_candidate() {
        let v = vocab(COMPOUND_VOCAB);
        let c = v.classify(
            &strings(&[
                "petalinux-cache",
                "yocto-cache",
                "ci-cd-pipeline",
                "http-api",
            ]),
            &MentionText::new("Speed up PetaLinux builds with the Yocto sstate cache."),
            5,
            5,
        );
        assert_eq!(c.known, ["petalinux", "yocto", "ci-cd"]);
        // The compound itself may still be a new concept: it stays a candidate.
        assert_eq!(
            c.candidates,
            [
                "petalinux-cache",
                "yocto-cache",
                "ci-cd-pipeline",
                "http-api"
            ]
        );
    }

    #[test]
    fn compound_part_still_needs_evidence() {
        let v = vocab(COMPOUND_VOCAB);
        let c = v.classify(
            &strings(&["yocto-cache"]),
            &MentionText::new("cache only"),
            5,
            5,
        );
        assert!(c.known.is_empty(), "{c:?}");
        assert_eq!(c.candidates, ["yocto-cache"]);
    }

    #[test]
    fn compound_part_deduped_with_direct_tag() {
        let v = vocab(COMPOUND_VOCAB);
        let c = v.classify(
            &strings(&["yocto", "yocto-cache"]),
            &MentionText::new("yocto"),
            5,
            5,
        );
        assert_eq!(c.known, ["yocto"]);
    }

    #[test]
    fn first_entry_wins_shared_synonym() {
        let v = vocab(
            "tags:\n  - canonical: a\n    aliases: [x]\n  - canonical: b\n    aliases: [x]\n",
        );
        assert_eq!(v.resolve("x"), Some("a"));
    }

    #[test]
    fn note_is_kept() {
        let v: VocabFile =
            serde_yaml::from_str("tags:\n  - canonical: x\n    note: Local engines\n").unwrap();
        assert_eq!(v.tags[0].note.as_deref(), Some("Local engines"));
    }

    #[test]
    fn unknown_entry_field_is_error() {
        // vocab-apply rewrites the file; a field it does not know would be lost.
        let err = serde_yaml::from_str::<VocabFile>("tags:\n  - canonical: x\n    notes: typo\n")
            .unwrap_err();
        assert!(err.to_string().contains("notes"), "{err}");
    }

    #[test]
    fn rejected_section_loads() {
        let v: VocabFile =
            serde_yaml::from_str("rejected:\n  - {term: component, reason: generic}\n").unwrap();
        assert_eq!(v.rejected[0].term, "component");
        assert_eq!(v.rejected[0].reason, "generic");
    }

    #[test]
    fn rejected_tag_is_dropped_by_classify() {
        let v = vocab("rejected:\n  - {term: Component, reason: generic}\n");
        assert!(v.is_rejected("component"));
        let c = v.classify(&strings(&["component", "x"]), &MentionText::new("t"), 5, 5);
        assert!(c.known.is_empty());
        assert_eq!(c.candidates, ["x"]);
    }

    fn entry(canonical: &str, kind: Option<Kind>, aliases: &[&str]) -> VocabEntry {
        VocabEntry {
            canonical: canonical.into(),
            aliases: strings(aliases),
            kind,
            note: None,
        }
    }

    fn rejected(term: &str) -> Rejected {
        Rejected {
            term: term.into(),
            reason: "generic".into(),
        }
    }

    #[test]
    fn render_round_trips() {
        let mut topic = entry("embedded-databases", Some(Kind::Topic), &[]);
        topic.note = Some("Local: SQLite # DuckDB, \"quoted\"\nsecond 'line'".into());
        let v = VocabFile {
            tags: vec![
                entry("rust", Some(Kind::Language), &["rs", "cargo"]),
                topic,
                entry(
                    "sqlite",
                    Some(Kind::Tool),
                    &["SQLite", "a, b", "[x]", "yes", "1"],
                ),
                entry("concurrency", Some(Kind::Concept), &["async"]),
                entry("version-control", None, &["git"]),
            ],
            rejected: vec![rejected("catch-unwind"), rejected("component")],
        };
        let text = v.render();
        let back: VocabFile = serde_yaml::from_str(&text).unwrap();
        assert_eq!(back, v, "{text}");
    }

    #[test]
    fn render_wraps_long_alias_lists() {
        let aliases: Vec<String> = (0..20).map(|i| format!("systemd-alias-{i}")).collect();
        let refs: Vec<&str> = aliases.iter().map(String::as_str).collect();
        let v = VocabFile {
            tags: vec![entry("systemd", Some(Kind::Tool), &refs)],
            rejected: vec![],
        };
        let text = v.render();
        assert!(text.lines().all(|l| l.len() <= WRAP_WIDTH), "{text}");
        assert!(text.contains("\n      systemd-alias-"), "{text}");
        let back: VocabFile = serde_yaml::from_str(&text).unwrap();
        assert_eq!(back, v, "{text}");
    }

    #[test]
    fn render_groups_by_kind() {
        let v = VocabFile {
            tags: vec![
                entry("sqlite", Some(Kind::Tool), &[]),
                entry("rust", Some(Kind::Language), &[]),
            ],
            rejected: vec![],
        };
        let text = v.render();
        assert!(text.starts_with("# Controlled tags."), "{text}");
        let rust = text.find("canonical: rust").unwrap();
        let sqlite = text.find("canonical: sqlite").unwrap();
        assert!(rust < sqlite, "{text}");
        assert!(
            text[rust..sqlite].contains("\n\n"),
            "blank line between groups: {text}"
        );
        assert!(!text.contains("rejected:"), "{text}");
    }

    #[test]
    fn render_sorts_rejected() {
        let v = VocabFile {
            tags: vec![],
            rejected: vec![rejected("zz"), rejected("aa")],
        };
        let text = v.render();
        assert!(
            text.find("term: aa").unwrap() < text.find("term: zz").unwrap(),
            "{text}"
        );
    }

    #[test]
    fn shipped_vocab_renders_and_reloads() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(".kb-meta/vocab/vocab.yaml");
        let v = VocabFile::load(&path).unwrap();
        let back: VocabFile = serde_yaml::from_str(&v.render()).unwrap();
        assert_eq!(back.tags.len(), v.tags.len());
        for e in &v.tags {
            assert!(back.tags.contains(e), "{e:?}");
        }
    }

    #[test]
    fn save_writes_rendered_text() {
        let dir = std::env::temp_dir().join(format!("vocab-save-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("vocab.yaml");
        let v = VocabFile {
            tags: vec![entry("rust", Some(Kind::Language), &[])],
            rejected: vec![],
        };
        v.save(&path).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), v.render());
        assert!(!dir.join("vocab.yaml.tmp").exists());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn shipped_schema_has_tags_only() {
        let schema: Value =
            serde_yaml::from_str(include_str!("../../.kb-meta/pipeline/schema.yaml")).unwrap();
        let props = schema["properties"].as_object().unwrap();
        let mut keys: Vec<&str> = props.keys().map(String::as_str).collect();
        keys.sort();
        assert_eq!(keys, ["description", "filename", "tags", "title", "type"]);
        assert!(schema.pointer("/properties/tags/items/enum").is_none());
    }

    #[test]
    fn shipped_vocab_loads() {
        let v: VocabFile =
            serde_yaml::from_str(include_str!("../../.kb-meta/vocab/vocab.yaml")).unwrap();
        assert!(!v.tags.is_empty());
    }
}
