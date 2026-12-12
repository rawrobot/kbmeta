use anyhow::{Context, Result};
use serde::Deserialize;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::Path;
use strsim::jaro_winkler;
use walkdir::WalkDir;

#[derive(Debug, Deserialize, Clone)]
pub struct VocabEntry {
    pub canonical: String,
    #[serde(default)]
    pub aliases: Vec<String>,
    // #[serde(default)]
    // pub note: Option<String>,
    // #[serde(default)]
    // pub group: Option<String>,
}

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
}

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

    pub fn resolve(&self, raw: &str) -> (String, bool) {
        let trimmed = raw.trim();
        match self.lookup.get(&trimmed.to_ascii_lowercase()) {
            Some(canon) => (canon.clone(), true),
            None => (trimmed.to_string(), false),
        }
    }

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

#[derive(Debug, Deserialize, Default)]
struct NoteFrontmatter {
    #[serde(default)]
    tags: Vec<String>,
    #[serde(default)]
    topics: Vec<String>,
    #[serde(default)]
    technologies: Vec<String>,
}

fn skeleton(s: &str) -> String {
    let cleaned: String = s
        .to_ascii_lowercase()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .collect();
    cleaned.strip_suffix('s').unwrap_or(&cleaned).to_string()
}

pub fn run_audit(kb_dir: &Path, vocab: &VocabFile, min_count: usize) -> Result<()> {
    let (mut tags, mut topics, mut techs) = (HashMap::new(), HashMap::new(), HashMap::new());

    for entry in WalkDir::new(kb_dir).into_iter().filter_map(Result::ok) {
        if entry.path().extension().and_then(|e| e.to_str()) != Some("md") {
            continue;
        }
        let content = fs::read_to_string(entry.path())?;
        if let Some(rest) = content.trim_start().strip_prefix("---") {
            if let Some(end) = rest.find("\n---") {
                if let Ok(fm) = serde_yaml::from_str::<NoteFrontmatter>(&rest[..end]) {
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
        }
    }

    audit_group("TAGS", &tags, &vocab.tags, min_count);
    audit_group("TOPICS", &topics, &vocab.topics, min_count);
    audit_group("TECHNOLOGIES", &techs, &vocab.technologies, min_count);
    Ok(())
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

    #[test]
    fn new_term_only_in_proposed_is_queued() {
        // Bug #2 regression: the model listed the term only in `new_terms`, not
        // in the main array. It used to be dropped silently.
        let out = index().filter_new_terms(&strings(&["GitHub Actions"]), &[]);
        assert_eq!(out, strings(&["GitHub Actions"]));
    }

    #[test]
    fn new_topic_is_queued_although_main_array_is_enum_constrained() {
        // Bug #1 regression: the topic index only knows vocab topics. The schema
        // keeps unknown topics out of `active`, so they arrive only via `proposed`.
        let topics = VocabIndex::from_entries(&[entry("embedded-databases", &["local-db"])]);
        let active = strings(&["embedded-databases"]);
        let out = topics.filter_new_terms(&strings(&["backup-strategies"]), &active);
        assert_eq!(out, strings(&["backup-strategies"]));
    }

    #[test]
    fn unknown_term_in_active_is_queued_even_if_not_proposed() {
        // The term reached the note's frontmatter, so it must be reviewed even if
        // the model forgot to flag it.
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
    fn normalize_list_maps_aliases_dedupes_and_truncates() {
        let out = index().normalize_list(&strings(&["sqlite3", "SQLite", "dockerfile", "Nix"]), 2);
        assert_eq!(out, strings(&["SQLite", "Docker"]));
    }
}
