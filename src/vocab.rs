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

    /// True if the canonical name or any alias occurs in `lower_text`.
    ///
    /// `lower_text` must already be ASCII-lowercased; the caller does that once
    /// per document instead of once per entry. Plain substring match: cheap,
    /// but short aliases can give false hits (`git` in "digit"). A false hit
    /// only adds one entry to the prompt, so that is acceptable here.
    pub fn mentioned_in(&self, lower_text: &str) -> bool {
        lower_text.contains(&self.canonical.to_ascii_lowercase())
            || self
                .aliases
                .iter()
                .any(|a| lower_text.contains(&a.to_ascii_lowercase()))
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
    /// * `topics` and `languages` are small closed sets: listed in full (the
    ///   JSON-schema enum enforces them anyway).
    /// * `technologies` and `tags` can grow large: only entries mentioned in
    ///   the document are listed, to keep the prompt short for small local
    ///   models.
    pub fn compact_prompt(&self, md: &str) -> String {
        let lower = md.to_ascii_lowercase();
        let topics = join_or(self.topics.iter().map(VocabEntry::compact_label), "none");
        let langs = join_or(self.languages.iter().map(|e| e.canonical.clone()), "none");
        let techs = join_or(
            self.technologies
                .iter()
                .filter(|e| e.mentioned_in(&lower))
                .map(VocabEntry::compact_label),
            "none matched",
        );
        let tags = join_or(
            self.tags
                .iter()
                .filter(|e| e.mentioned_in(&lower))
                .map(VocabEntry::compact_label),
            "none matched",
        );
        format!(
            "CONTROLLED VOCABULARY (prefer canonical names):\ntopics: {topics}\nlanguages: {langs}\ntechnologies: {techs}\ntags: {tags}"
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

    /// Put the vocab's canonical names into the schema's closed-set enums
    /// (`topics`, `languages`), so llama-server's grammar can only emit
    /// controlled values there.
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
/// set, so the only valid value is `[]`. New topics can still be proposed via
/// `new_terms.topics`, which has no enum.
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
}

impl VocabIndex {
    pub fn from_entries(entries: &[VocabEntry]) -> Self {
        let mut lookup = HashMap::new();
        for entry in entries {
            let canon = entry.canonical.trim().to_string();
            if canon.is_empty() {
                continue;
            }
            lookup.insert(canon.to_ascii_lowercase(), canon.clone());
            for alias in &entry.aliases {
                let a = alias.trim().to_ascii_lowercase();
                if !a.is_empty() {
                    lookup.insert(a, canon.clone());
                }
            }
        }
        Self { lookup }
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

    /// Resolve every item, drop empties and case-insensitive duplicates, and
    /// keep at most `max_len` items in their original order.
    pub fn normalize_list(&self, items: &[String], max_len: usize) -> Vec<String> {
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        for item in items {
            let (resolved, _) = self.resolve(item);
            if !resolved.is_empty() && seen.insert(resolved.to_ascii_lowercase()) {
                out.push(resolved);
                if out.len() >= max_len {
                    break;
                }
            }
        }
        out
    }

    /// Collect the terms that are NOT in the controlled vocabulary and therefore
    /// need human review in the new-terms queue.
    ///
    /// Two sources are scanned, in this order:
    ///
    /// 1. `active`   - the normalized list that is actually written into the note's
    ///    frontmatter. Any unknown term here already reached the KB, so it must be
    ///    queued even if the LLM forgot to flag it in `new_terms`.
    /// 2. `proposed` - the LLM's own `new_terms.<category>` list.
    ///
    /// Earlier versions only queued a proposed term if it ALSO appeared in
    /// `active`. That silently dropped:
    ///
    /// * every new **topic**: `schema.yaml` constrains `topics` to the vocab enum,
    ///   so an unknown topic can never be in `active` - it can only be proposed;
    /// * any tag/technology the model put only in `new_terms` (small local models
    ///   regularly ignore the "also include them in the main arrays" instruction).
    ///
    /// Terms that resolve to a known canonical (directly or via an alias) are never
    /// queued. Output is de-duplicated case-insensitively, keeps first-seen order,
    /// and uses the spelling of the first occurrence.
    pub fn filter_new_terms(&self, proposed: &[String], active: &[String]) -> Vec<String> {
        let mut seen = HashSet::new();
        active
            .iter()
            .chain(proposed.iter())
            .filter_map(|item| {
                let (resolved, is_known) = self.resolve(item);
                // Empty strings and vocab hits are not "new"; `seen.insert` is
                // evaluated last so known terms don't occupy the dedupe set.
                if resolved.is_empty() || is_known {
                    return None;
                }
                seen.insert(resolved.to_ascii_lowercase())
                    .then_some(resolved)
            })
            .collect()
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
        assert!(e.mentioned_in("run sqlite3 app.db"));
        assert!(!e.mentioned_in("postgres only"));
    }

    // ---- VocabFile::fill_schema (review bug #8) ----

    #[test]
    fn fill_schema_puts_canonicals_into_enums() {
        let vocab = VocabFile {
            topics: vec![entry("embedded-databases", &["local-db"])],
            languages: vec![entry("rust", &[]), entry("sql", &[])],
            ..Default::default()
        };
        let s = vocab.fill_schema(template());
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
        let s = vocab.fill_schema(template());
        assert!(
            s.pointer("/properties/topics/items/enum").is_none(),
            "empty enum must be removed: {s:#}"
        );
        assert_eq!(s.pointer("/properties/topics/maxItems").unwrap(), 0);
        // Item type is kept, and new topics can still be proposed.
        assert_eq!(
            s.pointer("/properties/topics/items/type").unwrap(),
            "string"
        );
        assert!(
            s.pointer("/properties/new_terms/properties/topics")
                .is_some()
        );
        // The non-empty category is untouched.
        assert_eq!(s.pointer("/properties/languages/maxItems").unwrap(), 3);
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

    // ---- VocabIndex::filter_new_terms (review bugs #1/#2) ----

    #[test]
    fn new_term_only_in_proposed_is_queued() {
        // Bug #2 regression: the model listed the term only in `new_terms`, not
        // in the main array. It used to be dropped silently.
        let out = index().filter_new_terms(&strings(&["GitHub Actions"]), &[]);
        assert_eq!(out, strings(&["GitHub Actions"]));
    }

    #[test]
    fn new_topic_is_queued_although_main_array_is_enum_constrained() {
        // Bug #1 regression: the schema keeps unknown topics out of `active`,
        // so they arrive only via `proposed`.
        let topics = VocabIndex::from_entries(&[entry("embedded-databases", &["local-db"])]);
        let active = strings(&["embedded-databases"]);
        let out = topics.filter_new_terms(&strings(&["backup-strategies"]), &active);
        assert_eq!(out, strings(&["backup-strategies"]));
    }

    #[test]
    fn unknown_term_in_active_is_queued_even_if_not_proposed() {
        let out = index().filter_new_terms(&[], &strings(&["SQLite", "Kubernetes"]));
        assert_eq!(out, strings(&["Kubernetes"]));
    }

    #[test]
    fn known_canonicals_and_aliases_are_never_queued() {
        let out = index().filter_new_terms(
            &strings(&["sqlite3", "SQLITE", "Dockerfile", "  "]),
            &strings(&["SQLite"]),
        );
        assert!(out.is_empty(), "got {:?}", out);
    }

    #[test]
    fn output_is_deduplicated_case_insensitively_keeping_first_spelling() {
        let out = index().filter_new_terms(
            &strings(&["github actions", "Nix", "NIX"]),
            &strings(&["GitHub Actions"]),
        );
        assert_eq!(out, strings(&["GitHub Actions", "Nix"]));
    }

    #[test]
    fn prompt_label_copied_verbatim_resolves_to_canonical() {
        // Real output from Qwen3-4B: the model copied `canonical (aliases)`
        // from the vocab prompt.
        let idx = index();
        assert_eq!(idx.resolve("SQLite (sqlite3)"), ("SQLite".into(), true));
        assert_eq!(idx.resolve(" sqlite3 (sqlite) "), ("SQLite".into(), true));
        assert_eq!(idx.resolve("Docker (dockerfile)"), ("Docker".into(), true));
        assert_eq!(
            idx.normalize_list(&strings(&["SQLite (sqlite3)", "SQLite"]), 5),
            strings(&["SQLite"])
        );
        assert!(
            idx.filter_new_terms(&strings(&["SQLite (sqlite3)"]), &[])
                .is_empty()
        );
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

    #[test]
    fn normalize_list_maps_aliases_dedupes_and_truncates() {
        let out = index().normalize_list(&strings(&["sqlite3", "SQLite", "dockerfile", "Nix"]), 2);
        assert_eq!(out, strings(&["SQLite", "Docker"]));
    }
}
