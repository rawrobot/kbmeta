//! Controlled vocabulary.
//!
//! `vocab.yaml` is the single source of truth for the canonical names the KB
//! may use. This module owns everything derived from it:
//!
//! * [`VocabEntry`] / [`VocabFile`]: the YAML model, plus rendering the compact
//!   vocabulary block for the LLM prompt and filling the JSON-schema enums.
//! * [`VocabIndex`] / [`CompiledVocab`]: case-insensitive alias -> canonical
//!   lookup used to normalize LLM output.
//! * [`VocabFile::audit`]: scan an existing KB for unknown or near-duplicate terms.

use crate::mention::MentionText;
use anyhow::{Context, Result};
use serde::Deserialize;
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::Path;
use strsim::jaro_winkler;
use walkdir::WalkDir;

/// One controlled term: its canonical spelling plus accepted aliases.
///
/// Unknown YAML keys (`note`, `group`, ...) are ignored by serde, so the
/// vocab file can carry documentation fields this program doesn't use yet.
#[derive(Debug, Deserialize, Clone)]
pub struct VocabEntry {
    pub canonical: String,
    #[serde(default)]
    pub aliases: Vec<String>,
}

impl VocabEntry {
    /// Lower-case and drop `-`, `_`, `.` so pure spelling variants compare
    /// equal (`sqlite-3` == `sqlite_3` == `SQLite.3`).
    fn squash(s: &str) -> String {
        s.to_ascii_lowercase().replace(['-', '_', '.'], "")
    }

    /// Render the entry for the LLM prompt: `canonical (alias1, alias2)`.
    ///
    /// Aliases that differ from the canonical only by case or separators are
    /// left out. They cost prompt tokens and tell the model nothing new.
    /// With no informative alias left, the result is just `canonical`.
    pub fn compact_label(&self) -> String {
        let canon = Self::squash(&self.canonical);
        let aliases: Vec<&str> = self
            .aliases
            .iter()
            .map(String::as_str)
            .filter(|a| Self::squash(a) != canon)
            .collect();
        if aliases.is_empty() {
            self.canonical.clone()
        } else {
            format!("{} ({})", self.canonical, aliases.join(", "))
        }
    }

    /// True if the canonical name or any alias occurs in `text` as a whole
    /// word (see [`MentionText`] for the exact rules: case-insensitive, URLs
    /// ignored, `git` does not match inside `github`).
    pub fn mentioned_in(&self, text: &MentionText) -> bool {
        text.contains_word(&self.canonical) || self.aliases.iter().any(|a| text.contains_word(a))
    }
}

/// The whole `vocab.yaml`. Missing categories default to empty lists.
#[derive(Debug, Deserialize, Default, Clone)]
pub struct VocabFile {
    #[serde(default)]
    pub languages: Vec<VocabEntry>,
    #[serde(default)]
    pub topics: Vec<VocabEntry>,
    #[serde(default)]
    pub technologies: Vec<VocabEntry>,
    #[serde(default)]
    pub tags: Vec<VocabEntry>,
}

impl VocabFile {
    pub fn load(path: &Path) -> Result<Self> {
        let raw = fs::read_to_string(path).with_context(|| format!("Failed to read {:?}", path))?;
        serde_yaml::from_str(&raw).context("Invalid vocab.yaml")
    }

    /// Build the lookup indexes used to normalize LLM output.
    pub fn compile(&self) -> CompiledVocab {
        CompiledVocab::new(self)
    }

    /// Build the vocabulary block appended to the system prompt for one document.
    ///
    /// The block is only a spelling hint: the model may name any term, and
    /// the code sorts every value into a known term or a candidate
    /// (`VocabIndex::classify`).
    ///
    /// * `topics` and `languages` are small sets: listed in full.
    /// * `technologies` and `tags` can grow large: only entries mentioned in
    ///   the document are listed, to keep the prompt short for small local
    ///   models.
    pub fn compact_prompt(&self, md: &str) -> String {
        // Built once per document; every entry below is looked up in it.
        let text = MentionText::new(md);
        let topics = join_or(self.topics.iter().map(VocabEntry::compact_label), "none");
        let langs = join_or(self.languages.iter().map(|e| e.canonical.clone()), "none");
        let techs = join_or(
            self.technologies
                .iter()
                .filter(|e| e.mentioned_in(&text))
                .map(VocabEntry::compact_label),
            "none matched",
        );
        let tags = join_or(
            self.tags
                .iter()
                .filter(|e| e.mentioned_in(&text))
                .map(VocabEntry::compact_label),
            "none matched",
        );
        format!(
            "VOCABULARY (use these spellings when a term fits; other terms are welcome):\ntopics: {topics}\nlanguages: {langs}\ntechnologies: {techs}\ntags: {tags}"
        )
    }

    /// Read the readable YAML schema template and fill it from the vocab
    /// (see [`VocabFile::fill_schema`]).
    pub fn load_llm_schema(&self, template_path: &Path) -> Result<Value> {
        let raw = fs::read_to_string(template_path)
            .with_context(|| format!("Failed to read schema template {:?}", template_path))?;
        let template: Value = serde_yaml::from_str(&raw)
            .with_context(|| format!("Invalid schema template {:?}", template_path))?;
        Ok(self.fill_schema(template))
    }

    /// Put the vocab's canonical names into the schema's enums for `topics`
    /// and `languages`, **if** the template declares one (`items.enum: []`).
    ///
    /// The shipped `schema.yaml` has no enums: the model answers freely and
    /// unknown terms become candidates for vocabulary review. A template
    /// with an enum turns that field into a closed set again, and then
    /// llama-server's grammar can only emit controlled values there (and no
    /// candidates can be discovered for it).
    pub fn fill_schema(&self, mut schema: Value) -> Value {
        fill_enum(&mut schema, "topics", &self.topics);
        fill_enum(&mut schema, "languages", &self.languages);
        schema
    }

    /// Count the tags/topics/technologies used in the frontmatter of every
    /// `*.md` under `kb_dir` and print, per category, the terms that are not
    /// in the vocab: `[PROMOTE]` if seen at least `min_count` times, `[WATCH]`
    /// otherwise, plus the closest canonical if it looks like an alias.
    pub fn audit(&self, kb_dir: &Path, min_count: usize) -> Result<()> {
        let (mut tags, mut topics, mut techs) = (HashMap::new(), HashMap::new(), HashMap::new());

        for entry in WalkDir::new(kb_dir).into_iter().filter_map(Result::ok) {
            if entry.path().extension().and_then(|e| e.to_str()) != Some("md") {
                continue;
            }
            let content = fs::read_to_string(entry.path())?;
            if let Some(rest) = content.trim_start().strip_prefix("---")
                && let Some(end) = rest.find("\n---")
                && let Ok(fm) = serde_yaml::from_str::<NoteFrontmatter>(&rest[..end])
            {
                for t in fm.tags {
                    *tags.entry(t).or_insert(0) += 1;
                }
                for t in fm.topics {
                    *topics.entry(t).or_insert(0) += 1;
                }
                for t in fm.technologies {
                    *techs.entry(t).or_insert(0) += 1;
                }
            }
        }

        audit_group("TAGS", &tags, &self.tags, min_count);
        audit_group("TOPICS", &topics, &self.topics, min_count);
        audit_group("TECHNOLOGIES", &techs, &self.technologies, min_count);
        Ok(())
    }
}

/// Join labels with ", ", or return `empty` if there are none. A bare
/// `topics: ` line would read like an unfinished prompt to the model.
fn join_or(labels: impl Iterator<Item = String>, empty: &str) -> String {
    let labels: Vec<String> = labels.collect();
    if labels.is_empty() {
        empty.to_string()
    } else {
        labels.join(", ")
    }
}

/// Fill `/properties/<field>/items/enum` with the canonicals of `entries`.
///
/// Only fields whose template declares `items.enum` are touched, so the
/// template stays in control of which categories are closed sets.
///
/// **Empty category:** JSON Schema `"enum": []` matches no value at all.
/// llama-server turns the schema into a sampling grammar, and an empty
/// alternative there either fails grammar compilation or produces a grammar
/// that can't complete. Instead the enum is removed and `maxItems: 0` is
/// set, so the only valid value is `[]`.
fn fill_enum(schema: &mut Value, field: &str, entries: &[VocabEntry]) {
    let Some(prop) = schema.pointer_mut(&format!("/properties/{field}")) else {
        return;
    };
    let Some(slot) = prop.pointer_mut("/items/enum") else {
        return;
    };

    if !entries.is_empty() {
        *slot = Value::Array(
            entries
                .iter()
                .map(|e| Value::String(e.canonical.clone()))
                .collect(),
        );
        return;
    }

    if let Some(items) = prop.get_mut("items").and_then(Value::as_object_mut) {
        items.remove("enum");
    }
    if let Some(obj) = prop.as_object_mut() {
        obj.insert("maxItems".into(), Value::from(0));
    }
}

/// Case-insensitive lookup from any spelling (canonical or alias) to the
/// canonical name, for one category.
#[derive(Debug, Default)]
pub struct VocabIndex {
    lookup: HashMap<String, String>,
    /// Lowercased canonical -> every spelling of it (canonical + aliases).
    /// Lets the mention guard in [`VocabIndex::classify`] accept a known
    /// term when the document uses any of its spellings: the model may say
    /// `rust` while the document only says `cargo build`.
    spellings: HashMap<String, Vec<String>>,
}

/// How an unknown term is spelled when it becomes a candidate, so the
/// review queue sees one entry per term instead of every spelling the model
/// happened to produce.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CandidateStyle {
    /// Tags and topics: lowercase-kebab (`Actor Model` -> `actor-model`).
    Kebab,
    /// Languages: lowercase (`Erlang` -> `erlang`).
    Lower,
    /// Technologies: the spelling as given (`Tokio`, `SQLite`): official
    /// casing is information worth keeping. Only trimmed.
    AsIs,
}

impl CandidateStyle {
    pub fn apply(self, s: &str) -> String {
        let s = s.trim();
        match self {
            Self::AsIs => s.to_string(),
            Self::Lower => s.to_lowercase(),
            Self::Kebab => {
                // Whitespace and `_` become `-`; runs of `-` collapse to one;
                // leading/trailing `-` go away.
                let mut out = String::with_capacity(s.len());
                for c in s.to_lowercase().chars() {
                    let c = if c.is_whitespace() || c == '_' {
                        '-'
                    } else {
                        c
                    };
                    if !(c == '-' && (out.is_empty() || out.ends_with('-'))) {
                        out.push(c);
                    }
                }
                out.trim_end_matches('-').to_string()
            }
        }
    }
}

/// Which evidence from the document a value needs to be kept, in
/// [`VocabIndex::classify`]. Stops the model from inventing values.
#[derive(Debug, Clone, Copy)]
pub enum Guard<'a> {
    /// No check: for abstract fields (tags, topics), whose names rarely
    /// appear verbatim in the text.
    Off,
    /// Known and unknown values must be mentioned as a whole word
    /// (technologies).
    Mentioned(&'a MentionText),
    /// Languages: a known one must be mentioned (any spelling); an unknown
    /// one needs a code block in that language (```` ```erlang ````). The
    /// prompt says "only languages actually used in code", and small models
    /// still list libraries like `tokio` or `grpc` as languages; those are
    /// mentioned in the text, but nobody writes a code block marked `tokio`.
    CodeLanguage(&'a MentionText),
}

/// Result of [`VocabIndex::classify`] for one field.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Classified {
    /// Canonical names of known terms: these go into the note's main field.
    pub known: Vec<String>,
    /// Unknown terms, styled: these go into the note's `candidates:` and the
    /// review queue.
    pub candidates: Vec<String>,
}

impl VocabIndex {
    pub fn from_entries(entries: &[VocabEntry]) -> Self {
        let mut lookup = HashMap::new();
        let mut spellings: HashMap<String, Vec<String>> = HashMap::new();
        for entry in entries {
            let canon = entry.canonical.trim().to_string();
            if canon.is_empty() {
                continue;
            }
            lookup.insert(canon.to_ascii_lowercase(), canon.clone());
            let all = spellings.entry(canon.to_ascii_lowercase()).or_default();
            all.push(canon.clone());
            for alias in &entry.aliases {
                let a = alias.trim().to_ascii_lowercase();
                if !a.is_empty() {
                    lookup.insert(a.clone(), canon.clone());
                    all.push(a);
                }
            }
        }
        Self { lookup, spellings }
    }

    /// Sort the model's values for one field into known terms and candidates.
    ///
    /// This is where "the model describes, the code classifies" happens: the
    /// schema no longer restricts values to the vocabulary, so the model can
    /// say what the document is really about, and this method decides what is
    /// known. Unknown terms are not dropped: they become candidates for the
    /// periodic vocabulary review.
    ///
    /// For each item, in order:
    ///
    /// 1. Blank after trimming: skipped.
    /// 2. Known (canonical, alias, or `Canonical (aliases)` copied from the
    ///    prompt, see [`VocabIndex::resolve`]): its canonical name goes to
    ///    `known`, deduped case-insensitively, at most `max_known`.
    /// 3. Unknown: styled with `style`, then goes to `candidates`, deduped
    ///    case-insensitively, at most `max_candidates`. A value whose styled
    ///    form is a known spelling (`Actor Model` -> `actor-model`) counts as
    ///    known instead (step 2).
    ///
    /// `guard` says which evidence the document must hold for an item to be
    /// kept (see [`Guard`]). This stops the model from inventing languages
    /// and technologies (e.g. `sql` and `bash` for an article with only Rust
    /// code, or `tokio` as a language).
    pub fn classify(
        &self,
        items: &[String],
        max_known: usize,
        max_candidates: usize,
        style: CandidateStyle,
        guard: Guard,
    ) -> Classified {
        let mut out = Classified::default();
        let mut seen_known = HashSet::new();
        let mut seen_candidates = HashSet::new();
        for item in items {
            let raw = item.trim();
            if raw.is_empty() {
                continue;
            }
            // Try the value as given, then in candidate style: the model
            // writes prose (`Actor Model`) while vocab slugs are kebab
            // (`actor-model`). Either spelling hitting the vocab means known.
            let styled = style.apply(raw);
            let (resolved, is_known) = match self.resolve(raw) {
                (_, false) => match self.lookup.get(&styled.to_ascii_lowercase()) {
                    Some(canon) => (canon.clone(), true),
                    None => (raw.to_string(), false),
                },
                hit => hit,
            };
            if is_known {
                let mentioned = match guard {
                    Guard::Off => true,
                    Guard::Mentioned(text) | Guard::CodeLanguage(text) => self
                        .spellings
                        .get(&resolved.to_ascii_lowercase())
                        .is_some_and(|all| all.iter().any(|sp| text.contains_word(sp))),
                };
                if mentioned
                    && out.known.len() < max_known
                    && seen_known.insert(resolved.to_lowercase())
                {
                    out.known.push(resolved);
                }
            } else {
                let mentioned = match guard {
                    Guard::Off => true,
                    Guard::Mentioned(text) => text.contains_word(raw),
                    Guard::CodeLanguage(text) => text.has_code_block(raw),
                };
                // Technologies: prefer the document's own spelling
                // (`Tokio`, `gRPC`) over the model's (`tokio`, `GRPC`).
                let styled = match guard {
                    Guard::Mentioned(text) if style == CandidateStyle::AsIs => {
                        text.spelling(raw).unwrap_or(styled)
                    }
                    _ => styled,
                };
                if mentioned
                    && !styled.is_empty()
                    && out.candidates.len() < max_candidates
                    && seen_candidates.insert(styled.to_lowercase())
                {
                    out.candidates.push(styled);
                }
            }
        }
        out
    }

    /// True if `term` is a known spelling here: as given, with a
    /// `(…)` suffix removed (see [`VocabIndex::resolve`]), or in kebab form
    /// (`Embedded Databases` -> `embedded-databases`).
    pub fn knows(&self, term: &str) -> bool {
        self.resolve(term).1
            || self
                .lookup
                .contains_key(&CandidateStyle::Kebab.apply(term).to_ascii_lowercase())
    }

    /// Map `raw` to its canonical name. The `bool` is true if it was found in
    /// the vocab; otherwise the trimmed input is returned unchanged.
    ///
    /// Also accepts the `Canonical (alias1, alias2)` form. The prompt lists
    /// vocab entries that way (see `VocabEntry::compact_label`), and small
    /// models often copy a whole entry verbatim, e.g. `SQLite (sqlite3)`.
    /// Without this fallback that string was neither normalized nor
    /// recognized, so it landed in the frontmatter as is and was queued as
    /// a "new" term. The fallback applies only when the text before the
    /// parenthesis is itself a known term, so a genuinely new
    /// `GitHub Actions (CI)` stays unknown and still reaches the review queue.
    pub fn resolve(&self, raw: &str) -> (String, bool) {
        let trimmed = raw.trim();
        let known = self.lookup.get(&trimmed.to_ascii_lowercase()).or_else(|| {
            let head = strip_parenthesized_suffix(trimmed)?;
            self.lookup.get(&head.to_ascii_lowercase())
        });
        match known {
            Some(canon) => (canon.clone(), true),
            None => (trimmed.to_string(), false),
        }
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

/// One [`VocabIndex`] per category, built once per batch.
pub struct CompiledVocab {
    pub languages: VocabIndex,
    pub topics: VocabIndex,
    pub technologies: VocabIndex,
    pub tags: VocabIndex,
}

impl CompiledVocab {
    /// True if `term` is known in **any** field. A term the vocabulary
    /// already has, even in another field, is not a candidate: the model
    /// often files the same concept under a different field (topic
    /// `concurrency` for a known tag, technology `rust` for a known
    /// language), and the review should not see it as new.
    pub fn knows(&self, term: &str) -> bool {
        [
            &self.languages,
            &self.topics,
            &self.technologies,
            &self.tags,
        ]
        .iter()
        .any(|index| index.knows(term))
    }

    pub fn new(v: &VocabFile) -> Self {
        Self {
            languages: VocabIndex::from_entries(&v.languages),
            topics: VocabIndex::from_entries(&v.topics),
            technologies: VocabIndex::from_entries(&v.technologies),
            tags: VocabIndex::from_entries(&v.tags),
        }
    }
}

/// Fields the audit reads from KB notes; everything else is ignored.
#[derive(Debug, Deserialize, Default)]
struct NoteFrontmatter {
    #[serde(default)]
    tags: Vec<String>,
    #[serde(default)]
    topics: Vec<String>,
    #[serde(default)]
    technologies: Vec<String>,
}

/// Rough normal form for near-duplicate detection: lowercase alphanumerics
/// only, with one trailing `s` removed (`Containers` ~ `container`).
fn skeleton(s: &str) -> String {
    let cleaned: String = s
        .to_ascii_lowercase()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .collect();
    cleaned.strip_suffix('s').unwrap_or(&cleaned).to_string()
}

fn audit_group(
    label: &str,
    observed: &HashMap<String, usize>,
    entries: &[VocabEntry],
    min_count: usize,
) {
    let mut known = HashSet::new();
    let mut canonicals = Vec::new();
    for e in entries {
        known.insert(e.canonical.to_ascii_lowercase());
        canonicals.push(e.canonical.clone());
        for a in &e.aliases {
            known.insert(a.to_ascii_lowercase());
        }
    }

    println!("\n=== {} AUDIT ===", label);
    let mut unknown: Vec<_> = observed
        .iter()
        .filter(|(t, _)| !known.contains(&t.to_ascii_lowercase()))
        .collect();
    unknown.sort_by(|a, b| b.1.cmp(a.1).then_with(|| a.0.cmp(b.0)));

    for (term, count) in unknown {
        let skel = skeleton(term);
        let best = canonicals
            .iter()
            .map(|c| {
                let score = if skeleton(c) == skel {
                    0.99
                } else {
                    jaro_winkler(&term.to_ascii_lowercase(), &c.to_ascii_lowercase())
                };
                (c, score)
            })
            .max_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));

        let badge = if *count >= min_count {
            "[PROMOTE]"
        } else {
            "[WATCH]  "
        };
        match best {
            Some((c, s)) if s >= 0.85 => println!(
                "{} {:<24} ({:>2}x) -> Possible alias of '{}' ({:.0}%)",
                badge,
                term,
                count,
                c,
                s * 100.0
            ),
            _ => println!("{} {:<24} ({:>2}x)", badge, term, count),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(canonical: &str, aliases: &[&str]) -> VocabEntry {
        VocabEntry {
            canonical: canonical.into(),
            aliases: aliases.iter().map(|s| s.to_string()).collect(),
        }
    }

    fn strings(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| s.to_string()).collect()
    }

    fn index() -> VocabIndex {
        VocabIndex::from_entries(&[
            entry("SQLite", &["sqlite3", "sqlite"]),
            entry("Docker", &["dockerfile"]),
        ])
    }

    /// The real template shipped with the project.
    fn template() -> Value {
        serde_yaml::from_str(include_str!("../schema.yaml")).unwrap()
    }

    /// A template that still restricts topics/languages to the vocab, as the
    /// shipped one did before candidates. `fill_enum` keeps supporting it
    /// for users who want a closed list.
    fn enum_template() -> Value {
        serde_json::json!({
            "type": "object",
            "properties": {
                "topics": {"type": "array", "items": {"type": "string", "enum": []}, "maxItems": 3},
                "languages": {"type": "array", "items": {"type": "string", "enum": []}, "maxItems": 3}
            }
        })
    }

    // ---- VocabEntry ----

    #[test]
    fn compact_label_hides_spelling_variant_aliases() {
        assert_eq!(
            entry("SQLite", &["sqlite", "sqlite3"]).compact_label(),
            "SQLite (sqlite3)"
        );
        assert_eq!(
            entry("version-control", &["version_control"]).compact_label(),
            "version-control"
        );
    }

    #[test]
    fn mentioned_in_checks_canonical_and_aliases() {
        let e = entry("SQLite", &["sqlite3"]);
        assert!(e.mentioned_in(&MentionText::new("run sqlite3 app.db")));
        assert!(!e.mentioned_in(&MentionText::new("postgres only")));
    }

    #[test]
    fn mentioned_in_uses_word_boundaries() {
        // Real false hit: alias `git` matched inside a GitHub link and offered
        // the version-control tag for an article about the actor model.
        let e = entry("version-control", &["git"]);
        assert!(!e.mentioned_in(&MentionText::new("https://github.com/a/b")));
        assert!(e.mentioned_in(&MentionText::new("commit with git")));
    }

    // ---- VocabFile::fill_schema (review bug #8) ----

    #[test]
    fn fill_schema_puts_canonicals_into_enums() {
        let vocab = VocabFile {
            topics: vec![entry("embedded-databases", &["local-db"])],
            languages: vec![entry("rust", &[]), entry("sql", &[])],
            ..Default::default()
        };
        let s = vocab.fill_schema(enum_template());
        assert_eq!(
            s.pointer("/properties/topics/items/enum").unwrap(),
            &serde_json::json!(["embedded-databases"])
        );
        assert_eq!(
            s.pointer("/properties/languages/items/enum").unwrap(),
            &serde_json::json!(["rust", "sql"])
        );
        assert_eq!(s.pointer("/properties/topics/maxItems").unwrap(), 3);
    }

    #[test]
    fn fill_schema_with_empty_category_forces_empty_array_instead_of_empty_enum() {
        let vocab = VocabFile {
            languages: vec![entry("rust", &[])],
            ..Default::default() // no topics
        };
        let s = vocab.fill_schema(enum_template());
        assert!(
            s.pointer("/properties/topics/items/enum").is_none(),
            "empty enum must be removed: {s:#}"
        );
        assert_eq!(s.pointer("/properties/topics/maxItems").unwrap(), 0);
        // Item type is kept.
        assert_eq!(
            s.pointer("/properties/topics/items/type").unwrap(),
            "string"
        );
        // The non-empty category is untouched.
        assert_eq!(s.pointer("/properties/languages/maxItems").unwrap(), 3);
    }

    #[test]
    fn shipped_schema_has_no_enums_and_no_new_terms() {
        // The model must be free to name terms outside the vocab; the code
        // sorts them into known terms and candidates (`VocabIndex::classify`).
        let vocab = VocabFile {
            topics: vec![entry("embedded-databases", &[])],
            languages: vec![entry("rust", &[])],
            ..Default::default()
        };
        let s = vocab.fill_schema(template());
        assert!(
            s.pointer("/properties/topics/items/enum").is_none(),
            "{s:#}"
        );
        assert!(
            s.pointer("/properties/languages/items/enum").is_none(),
            "{s:#}"
        );
        assert!(s.pointer("/properties/new_terms").is_none(), "{s:#}");
        let required = s["required"].as_array().unwrap();
        assert!(
            !required.contains(&Value::from("new_terms")),
            "{required:?}"
        );
        assert_eq!(s.pointer("/properties/topics/maxItems").unwrap(), 3);
    }

    #[test]
    fn fill_schema_leaves_fields_without_enum_alone() {
        let vocab = VocabFile::default();
        let s = vocab.fill_schema(template());
        assert!(s.pointer("/properties/technologies/maxItems").unwrap() == 6);
        assert!(s.pointer("/properties/technologies/items/enum").is_none());
    }

    #[test]
    fn compact_prompt_says_none_for_empty_closed_sets() {
        let p = VocabFile::default().compact_prompt("doc");
        assert!(p.contains("topics: none\n"), "{p}");
        assert!(p.contains("technologies: none matched"), "{p}");
    }

    #[test]
    fn prompt_label_copied_verbatim_resolves_to_canonical() {
        // Real output from Qwen3-4B: the model copied `canonical (aliases)`
        // from the vocab prompt.
        let idx = index();
        assert_eq!(idx.resolve("SQLite (sqlite3)"), ("SQLite".into(), true));
        assert_eq!(idx.resolve(" sqlite3 (sqlite) "), ("SQLite".into(), true));
        assert_eq!(idx.resolve("Docker (dockerfile)"), ("Docker".into(), true));
        let c = idx.classify(
            &strings(&["SQLite (sqlite3)"]),
            6,
            8,
            CandidateStyle::AsIs,
            Guard::Off,
        );
        assert_eq!(c.known, strings(&["SQLite"]));
        assert!(c.candidates.is_empty());
    }

    #[test]
    fn parenthesized_unknown_term_stays_unknown() {
        let idx = index();
        assert_eq!(
            idx.resolve("GitHub Actions (CI)"),
            ("GitHub Actions (CI)".into(), false)
        );
        assert_eq!(idx.resolve("(sqlite3)"), ("(sqlite3)".into(), false));
        assert_eq!(
            strip_parenthesized_suffix("SQLite (a) (b)"),
            Some("SQLite (a)")
        );
        assert_eq!(strip_parenthesized_suffix("SQLite"), None);
    }

    // ---- VocabIndex::classify ----

    #[test]
    fn known_variants_go_to_known_never_candidates() {
        let c = index().classify(
            &strings(&["SQLITE", "sqlite3", "SQLite (sqlite3)", "Tokio"]),
            6,
            8,
            CandidateStyle::AsIs,
            Guard::Off,
        );
        assert_eq!(c.known, strings(&["SQLite"]));
        assert_eq!(c.candidates, strings(&["Tokio"]));
    }

    #[test]
    fn blank_values_are_ignored() {
        let c = index().classify(
            &strings(&["", "  ", "Nix"]),
            6,
            8,
            CandidateStyle::AsIs,
            Guard::Off,
        );
        assert!(c.known.is_empty());
        assert_eq!(c.candidates, strings(&["Nix"]));
    }

    #[test]
    fn candidates_are_styled_deduped_and_capped() {
        let c = VocabIndex::default().classify(
            &strings(&["Actor Model", "actor-model", "Fault_Tolerance", "a", "b"]),
            3,
            3,
            CandidateStyle::Kebab,
            Guard::Off,
        );
        assert_eq!(
            c.candidates,
            strings(&["actor-model", "fault-tolerance", "a"])
        );
    }

    #[test]
    fn kebab_style_collapses_and_trims_dashes() {
        assert_eq!(
            CandidateStyle::Kebab.apply("  --Message  Passing__ - x- "),
            "message-passing-x"
        );
        assert_eq!(CandidateStyle::Lower.apply(" Erlang "), "erlang");
        assert_eq!(CandidateStyle::AsIs.apply(" Tokio "), "Tokio");
    }

    #[test]
    fn styled_spelling_of_known_topic_is_known() {
        // The model writes prose ("Actor Model"); the vocab has kebab slugs.
        let topics = VocabIndex::from_entries(&[entry("actor-model", &[])]);
        let c = topics.classify(
            &strings(&["Actor Model"]),
            3,
            8,
            CandidateStyle::Kebab,
            Guard::Off,
        );
        assert_eq!(c.known, strings(&["actor-model"]));
        assert!(c.candidates.is_empty());
    }

    #[test]
    fn technologies_keep_first_spelling() {
        let c = VocabIndex::default().classify(
            &strings(&["Tokio", "tokio"]),
            6,
            8,
            CandidateStyle::AsIs,
            Guard::Off,
        );
        assert_eq!(c.candidates, strings(&["Tokio"]));
    }

    #[test]
    fn guard_drops_unmentioned_known_and_unknown() {
        // Real failure: languages [rust, sql, bash] for an article with only
        // Rust code. `sh` must not match inside "Shared".
        let langs = VocabIndex::from_entries(&[
            entry("rust", &["rs"]),
            entry("bash", &["sh"]),
            entry("sql", &["sqlite"]),
        ]);
        let doc = MentionText::new("```rust\nfn main(){}\n```\nShared state. Erlang too.");
        let c = langs.classify(
            &strings(&["Rust", "bash", "sql", "Erlang", "haskell"]),
            3,
            8,
            CandidateStyle::Lower,
            Guard::Mentioned(&doc),
        );
        assert_eq!(c.known, strings(&["rust"]));
        assert_eq!(c.candidates, strings(&["erlang"]));
    }

    #[test]
    fn code_guard_needs_code_block_for_unknown_languages_only() {
        // Real failure: the model listed tokio and grpc as languages; both
        // are mentioned in the article, but no code block is written in them.
        let langs = VocabIndex::from_entries(&[entry("rust", &["cargo"])]);
        let doc =
            MentionText::new("Run cargo build. Tokio and gRPC, Erlang too.\n```erlang\nok.\n```\n");
        let c = langs.classify(
            &strings(&["rust", "tokio", "grpc", "Erlang"]),
            3,
            8,
            CandidateStyle::Lower,
            Guard::CodeLanguage(&doc),
        );
        // Known: a mention is enough (here via the alias `cargo`).
        assert_eq!(c.known, strings(&["rust"]));
        // Unknown: only with a code block in that language.
        assert_eq!(c.candidates, strings(&["erlang"]));
    }

    #[test]
    fn technology_candidates_take_the_document_spelling() {
        // The model writes `tokio`; the article writes `Tokio`.
        let doc = MentionText::new("We build on Tokio and gRPC.");
        let c = VocabIndex::default().classify(
            &strings(&["tokio", "GRPC", "Tokio"]),
            6,
            8,
            CandidateStyle::AsIs,
            Guard::Mentioned(&doc),
        );
        assert_eq!(c.candidates, strings(&["Tokio", "gRPC"]));
    }

    #[test]
    fn guard_accepts_known_via_alias() {
        let langs = VocabIndex::from_entries(&[entry("rust", &["cargo"])]);
        let c = langs.classify(
            &strings(&["rust"]),
            3,
            8,
            CandidateStyle::Lower,
            Guard::Mentioned(&MentionText::new("run cargo build")),
        );
        assert_eq!(c.known, strings(&["rust"]));
    }
}
