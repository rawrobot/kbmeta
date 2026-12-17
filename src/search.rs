//! Metadata search over notes in any folder tree: `+shell linux -windows`.
//!
//! Query terms and note tags both go through the vocabulary, so a search for
//! `bash` finds notes tagged `shell` when `bash` is a synonym, and notes
//! written by older versions (with `topics`, `technologies`, `languages`)
//! are searched by all of those values too.
//!
//! `+x` / `-x` filter on tags and candidates only, exactly. Each bare term
//! scores its best field (tag 4, title word 2, candidate 2, description
//! word 1), plus 1 if it matches any other field too. `x~` also accepts
//! close matches (prefix of a tag, tag part or word) for fewer points
//! (see `docs/superpowers/specs/2026-12-15-weighted-search-design.md`).

use crate::pipeline::stage::split_frontmatter;
use crate::vocab::{CompiledVocab, tag_slug};
use anyhow::Context;
use globset::{GlobBuilder, GlobSet, GlobSetBuilder};
use serde::Deserialize;
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use walkdir::WalkDir;

/// Points per field, `(exact, close)`. A term scores its best field, plus
/// [`EXTRA_FIELD_POINTS`] if it matches any other field too.
const TAG_POINTS: (usize, usize) = (4, 2);
const TITLE_POINTS: (usize, usize) = (2, 1);
const CANDIDATE_POINTS: (usize, usize) = (2, 1);
const DESCRIPTION_POINTS: (usize, usize) = (1, 1);
const EXTRA_FIELD_POINTS: usize = 1;

/// Shortest prefix a close match (`x~`) accepts.
const MIN_CLOSE_LEN: usize = 3;

/// A bare query term in both forms it is matched in.
#[derive(Debug, PartialEq, Eq)]
pub struct Term {
    /// Canonical tag or slug, matched against tags and candidates.
    pub tag: String,
    /// The word as typed, lowercased, matched against title and description.
    pub word: String,
    /// `x~`: close matches count too (see [`close_tag`], [`close_word`]).
    pub close: bool,
}

/// A parsed query. `required`/`excluded` are canonical tags or slugs.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Query {
    /// `+x`: the note must have every one of these (tag or candidate).
    pub required: Vec<String>,
    /// `-x`: the note must have none of these (tag or candidate).
    pub excluded: Vec<String>,
    /// Bare terms: rank results; with no `+` term, at least one must match.
    pub optional: Vec<Term>,
}

/// The searchable metadata of one note, tags already normalized.
struct NoteFields {
    tags: BTreeSet<String>,
    candidates: BTreeSet<String>,
    title: String,
    description: String,
}

impl Query {
    /// Parse whitespace-separated terms; each resolved through `vocab`
    /// (synonym -> canonical tag), else slugged. Terms that slug to nothing
    /// (`+`, `-!!`) are ignored. A trailing `~` marks a bare term as close;
    /// on `+x~` / `-x~` it is dropped (filters stay exact).
    pub fn parse(text: &str, vocab: &CompiledVocab) -> Self {
        let mut q = Self::default();
        for token in text.split_whitespace() {
            let (sign, term) = match token.as_bytes()[0] {
                b'+' | b'-' => (Some(token.as_bytes()[0]), &token[1..]),
                _ => (None, token),
            };
            let (term, close) = match term.strip_suffix('~') {
                Some(t) => (t, true),
                None => (term, false),
            };
            let tag = normalize(term, vocab);
            if tag.is_empty() {
                continue;
            }
            match sign {
                Some(b'+') if !q.required.contains(&tag) => q.required.push(tag),
                Some(b'-') if !q.excluded.contains(&tag) => q.excluded.push(tag),
                None if !q.optional.iter().any(|t| t.tag == tag) => q.optional.push(Term {
                    tag,
                    word: term.trim().trim_start_matches('#').to_lowercase(),
                    close,
                }),
                _ => {}
            }
        }
        q
    }

    /// True if the query has no terms at all.
    pub fn is_empty(&self) -> bool {
        self.required.is_empty() && self.excluded.is_empty() && self.optional.is_empty()
    }

    /// Bare terms matched, score and match labels (`tag:x`, `title:x`, ...),
    /// or `None` if the note fails the filters.
    fn score(&self, note: &NoteFields) -> Option<(usize, usize, Vec<String>)> {
        let has = |t: &String| note.tags.contains(t) || note.candidates.contains(t);
        if !self.required.iter().all(has) || self.excluded.iter().any(has) {
            return None;
        }
        let mut score = 0;
        let mut terms = 0;
        let mut matches = Vec::new();
        for t in &self.required {
            let field = if note.tags.contains(t) { "tag" } else { "cand" };
            matches.push(format!("{field}:{t}"));
        }
        for t in &self.optional {
            // Per field: exact hit `field:term`, else (for `x~`) close hit
            // `field~value`, showing the tag or word that matched.
            let in_set = |set: &BTreeSet<String>| {
                if set.contains(&t.tag) {
                    Some((true, t.tag.clone()))
                } else if t.close {
                    set.iter()
                        .find(|v| close_tag(&t.tag, v))
                        .map(|v| (false, v.clone()))
                } else {
                    None
                }
            };
            let in_text = |text: &str| {
                if has_word(text, &t.word) {
                    Some((true, t.word.clone()))
                } else if t.close {
                    close_word(text, &t.word).map(|w| (false, w))
                } else {
                    None
                }
            };
            let fields = [
                ("tag", TAG_POINTS, in_set(&note.tags)),
                ("title", TITLE_POINTS, in_text(&note.title)),
                ("desc", DESCRIPTION_POINTS, in_text(&note.description)),
                ("cand", CANDIDATE_POINTS, in_set(&note.candidates)),
            ];
            let mut best = 0;
            let mut hits = 0;
            for (field, (exact_pts, close_pts), hit) in fields {
                if let Some((exact, shown)) = hit {
                    let (points, sep) = if exact {
                        (exact_pts, ':')
                    } else {
                        (close_pts, '~')
                    };
                    best = best.max(points);
                    hits += 1;
                    matches.push(format!("{field}{sep}{shown}"));
                }
            }
            if hits > 0 {
                terms += 1;
                score += best + if hits > 1 { EXTRA_FIELD_POINTS } else { 0 };
            }
        }
        let needs_optional = self.required.is_empty() && !self.optional.is_empty();
        (!needs_optional || terms > 0).then_some((terms, score, matches))
    }
}

/// True if `text` contains `word` as a whole word, ignoring case and simple
/// plurals (`service`/`services`, `box`/`boxes`).
fn has_word(text: &str, word: &str) -> bool {
    if word.is_empty() {
        return false;
    }
    let plural =
        |a: &str, b: &str| a.strip_suffix("es") == Some(b) || a.strip_suffix('s') == Some(b);
    text.split(|c: char| !c.is_alphanumeric())
        .map(str::to_lowercase)
        .any(|w| w == word || plural(&w, word) || plural(word, &w))
}

/// Close tag match for `x~`: `term` (at least [`MIN_CLOSE_LEN`] chars)
/// starts `tag` or one of its `-` parts (`kube` ~ `kubernetes`, `compose` ~
/// `docker-compose`), or `tag` is a whole `-` part of `term`
/// (`docker-compose` ~ `docker`).
fn close_tag(term: &str, tag: &str) -> bool {
    term.chars().count() >= MIN_CLOSE_LEN
        && (tag.starts_with(term)
            || tag.split('-').any(|p| p.starts_with(term))
            || term.split('-').any(|p| p == tag))
}

/// Close word match for `x~`: the first word of `text` that `word` (at
/// least [`MIN_CLOSE_LEN`] chars) starts, lowercased (`boot` ~ `booting`).
fn close_word(text: &str, word: &str) -> Option<String> {
    if word.chars().count() < MIN_CLOSE_LEN {
        return None;
    }
    text.split(|c: char| !c.is_alphanumeric())
        .map(str::to_lowercase)
        .find(|w| w.starts_with(word))
}

/// A tag as written in a note or query -> canonical tag or slug. A leading
/// `#` (Obsidian inline style) is not part of the tag.
fn normalize(term: &str, vocab: &CompiledVocab) -> String {
    let term = term.trim().trim_start_matches('#');
    vocab
        .resolve(term)
        .map(str::to_string)
        .unwrap_or_else(|| tag_slug(term))
}

/// The frontmatter keys search reads; everything else is ignored. Values
/// that are not string lists (hand-edited notes) count as empty.
#[derive(Deserialize, Default)]
struct NoteHeader {
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    description: Option<String>,
    #[serde(default, deserialize_with = "lenient_list")]
    tags: Vec<String>,
    /// Unknown terms of the note: searchable too, they describe it.
    /// `candidates` in notes staged before the `x-` prefix.
    #[serde(
        default,
        rename = "x-candidates",
        alias = "candidates",
        deserialize_with = "lenient_list"
    )]
    candidates: Vec<String>,
    // Old four-field notes.
    #[serde(default, deserialize_with = "lenient_list")]
    topics: Vec<String>,
    #[serde(default, deserialize_with = "lenient_list")]
    technologies: Vec<String>,
    #[serde(default, deserialize_with = "lenient_list")]
    languages: Vec<String>,
}

/// A list of strings, a single string (`tags: rust`), a mapping of lists
/// (old notes: `candidates: {tags: [..], technologies: [..]}`), or anything
/// else as empty.
fn lenient_list<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Vec<String>, D::Error> {
    fn strings(v: serde_yaml::Value, out: &mut Vec<String>) {
        match v {
            serde_yaml::Value::String(s) => out.push(s),
            serde_yaml::Value::Sequence(items) => out.extend(
                items
                    .into_iter()
                    .filter_map(|i| i.as_str().map(str::to_string)),
            ),
            serde_yaml::Value::Mapping(map) => {
                for (_, value) in map {
                    if value.is_sequence() {
                        strings(value, out);
                    }
                }
            }
            _ => {}
        }
    }
    let mut out = Vec::new();
    strings(serde_yaml::Value::deserialize(d)?, &mut out);
    Ok(out)
}

/// One matching note.
#[derive(Debug, PartialEq, Eq)]
pub struct Hit {
    pub path: PathBuf,
    pub title: Option<String>,
    /// The note's normalized tags (old four-field values included).
    pub tags: Vec<String>,
    /// How many bare query terms matched; ranks before `score`.
    pub terms: usize,
    /// Weighted points of the bare query terms matched.
    pub score: usize,
    /// Where terms matched, in query order: `tag:x`, `title:x`, `desc:x`,
    /// `cand:x` (`+` terms too, without points); close hits of `x~` as
    /// `tag~value`, with the tag or word that matched.
    pub matches: Vec<String>,
}

/// Result of [`search`]: hits (most bare terms matched first, then highest
/// score, then by path) and the number of notes looked at.
#[derive(Debug, Default)]
pub struct SearchResult {
    pub hits: Vec<Hit>,
    pub scanned: usize,
    /// Markdown files that could not be read.
    pub unreadable: usize,
    /// Readable Markdown files with no frontmatter or invalid YAML frontmatter.
    pub invalid_frontmatter: usize,
}

/// `[search].exclude`: glob patterns for files and folders search skips.
///
/// A relative pattern is matched against the path relative to the KB root
/// (`**/index.md`, `kb/private`); an absolute one against the absolute path.
/// `*` stays within one path segment, `**` crosses any number. A matching
/// folder is skipped with everything under it.
#[derive(Debug)]
pub struct Exclude {
    root: PathBuf,
    set: GlobSet,
}

impl Default for Exclude {
    fn default() -> Self {
        Self {
            root: PathBuf::new(),
            set: GlobSet::empty(),
        }
    }
}

impl Exclude {
    /// Compile `patterns`; an invalid glob is an error naming it.
    pub fn new(root: &Path, patterns: &[String]) -> anyhow::Result<Self> {
        let mut builder = GlobSetBuilder::new();
        for pattern in patterns {
            let glob = GlobBuilder::new(pattern.trim_end_matches('/'))
                .literal_separator(true)
                .build()
                .with_context(|| format!("invalid [search].exclude pattern {pattern:?}"))?;
            builder.add(glob);
        }
        Ok(Self {
            root: fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf()),
            set: builder.build()?,
        })
    }

    fn matches(&self, path: &Path) -> bool {
        if self.set.is_empty() {
            return false;
        }
        let path = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        self.set.is_match(&path)
            || path
                .strip_prefix(&self.root)
                .is_ok_and(|rel| self.set.is_match(rel))
    }
}

/// Search every `*.md` with YAML frontmatter under `roots` (recursively,
/// hidden folders skipped), with no exclusions.
#[cfg(test)]
pub fn search(query: &Query, roots: &[PathBuf], vocab: &CompiledVocab) -> SearchResult {
    search_excluding(query, roots, &Exclude::default(), vocab)
}

/// Search recursively, skipping whatever `exclude` matches. Matching files
/// are deduplicated across overlapping roots.
pub fn search_excluding(
    query: &Query,
    roots: &[PathBuf],
    exclude: &Exclude,
    vocab: &CompiledVocab,
) -> SearchResult {
    let mut result = SearchResult::default();
    let mut seen = BTreeSet::new();
    for root in roots {
        let walker = WalkDir::new(root).into_iter().filter_entry(|e| {
            (e.depth() == 0 || !is_hidden(e.path())) && !exclude.matches(e.path())
        });
        for entry in walker.filter_map(Result::ok) {
            let path = entry.path();
            if !entry.file_type().is_file()
                || path.extension().and_then(|e| e.to_str()) != Some("md")
            {
                continue;
            }
            let identity = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
            if !seen.insert(identity) {
                continue;
            }
            let Ok(text) = fs::read_to_string(path) else {
                result.unreadable += 1;
                continue;
            };
            let Some((fm, _)) = split_frontmatter(&text) else {
                result.invalid_frontmatter += 1;
                continue;
            };
            let Ok(header) = serde_yaml::from_str::<NoteHeader>(fm) else {
                result.invalid_frontmatter += 1;
                continue;
            };
            result.scanned += 1;
            let norm = |lists: &[&Vec<String>]| -> BTreeSet<String> {
                lists
                    .iter()
                    .copied()
                    .flatten()
                    .map(|t| normalize(t, vocab))
                    .filter(|t| !t.is_empty())
                    .collect()
            };
            let note = NoteFields {
                tags: norm(&[
                    &header.tags,
                    &header.topics,
                    &header.technologies,
                    &header.languages,
                ]),
                candidates: norm(&[&header.candidates]),
                title: header.title.clone().unwrap_or_default(),
                description: header.description.unwrap_or_default(),
            };
            if let Some((terms, score, matches)) = query.score(&note) {
                result.hits.push(Hit {
                    path: path.to_path_buf(),
                    title: header.title,
                    tags: note.tags.into_iter().collect(),
                    terms,
                    score,
                    matches,
                });
            }
        }
    }
    result.hits.sort_by(|a, b| {
        (b.terms, b.score)
            .cmp(&(a.terms, a.score))
            .then_with(|| a.path.cmp(&b.path))
    });
    result
}

/// `.git`, `.obsidian`, ... (but not `.` or `..` given as a root).
fn is_hidden(path: &Path) -> bool {
    path.file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.starts_with('.') && n != "." && n != "..")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_util::TempDir;
    use crate::vocab::VocabFile;

    fn vocab() -> CompiledVocab {
        serde_yaml::from_str::<VocabFile>(
            "tags:\n  - canonical: shell\n    aliases: [bash, sh]\n  - canonical: linux\n",
        )
        .unwrap()
        .compile()
    }

    fn note(tmp: &TempDir, rel: &str, header: &str) {
        tmp.write(rel, &format!("---\n{header}\n---\nbody\n"));
    }

    fn names(r: &SearchResult, tmp: &TempDir) -> Vec<String> {
        r.hits
            .iter()
            .map(|h| {
                h.path
                    .strip_prefix(tmp.path())
                    .unwrap()
                    .display()
                    .to_string()
            })
            .collect()
    }

    #[test]
    fn parse_resolves_synonyms_and_slugs() {
        let q = Query::parse("+Bash linux -Windows C++ + -", &vocab());
        assert_eq!(q.required, ["shell"]);
        assert_eq!(q.excluded, ["windows"]);
        let tags: Vec<&str> = q.optional.iter().map(|t| t.tag.as_str()).collect();
        let words: Vec<&str> = q.optional.iter().map(|t| t.word.as_str()).collect();
        assert_eq!(tags, ["linux", "cpp"]);
        assert_eq!(words, ["linux", "c++"]);
    }

    #[test]
    fn words_match_ignores_case_and_simple_plurals() {
        assert!(has_word("Running a Service", "service"));
        assert!(has_word("Running a Service", "services"));
        assert!(has_word("two boxes", "box"));
        assert!(has_word("one box.", "boxes"));
        assert!(!has_word("servicemen", "service"));
        assert!(!has_word("anything", ""));
    }

    #[test]
    fn bare_term_scores_every_field_it_matches() {
        let tmp = TempDir::new("search-weights");
        note(
            &tmp,
            "n.md",
            "title: Running a Service\ndescription: Keep it after logout.\n\
             tags: [systemd]\ncandidates: [lingering]",
        );
        let v = vocab();
        let r = search(
            &Query::parse("systemd services logout lingering", &v),
            &[tmp.path().into()],
            &v,
        );
        assert_eq!(r.hits.len(), 1);
        assert_eq!(r.hits[0].score, 4 + 2 + 1 + 2);
        assert_eq!(
            r.hits[0].matches,
            [
                "tag:systemd",
                "title:services",
                "desc:logout",
                "cand:lingering"
            ]
        );
    }

    #[test]
    fn term_scores_best_field_plus_one_for_more() {
        let tmp = TempDir::new("search-best");
        note(
            &tmp,
            "one-term.md",
            "title: Systemd units\ndescription: systemd\ntags: [systemd]\ncandidates: [systemd]",
        );
        note(&tmp, "two-terms.md", "title: X\ntags: [systemd, linux]");
        let v = vocab();
        let r = search(&Query::parse("systemd linux", &v), &[tmp.path().into()], &v);
        assert_eq!(names(&r, &tmp), ["two-terms.md", "one-term.md"]);
        assert_eq!((r.hits[0].score, r.hits[1].score), (8, 5));
    }

    #[test]
    fn more_terms_matched_outranks_higher_score() {
        let tmp = TempDir::new("search-coverage");
        note(
            &tmp,
            "a-two.md",
            "title: Systemd user service\ndescription: systemd service\ntags: [systemd]",
        );
        note(
            &tmp,
            "b-three.md",
            "title: RGB tests\ndescription: a service\ntags: [systemd]",
        );
        let v = vocab();
        let r = search(
            &Query::parse("systemd service rgb", &v),
            &[tmp.path().into()],
            &v,
        );
        assert_eq!(names(&r, &tmp), ["b-three.md", "a-two.md"]);
        assert_eq!((r.hits[0].terms, r.hits[0].score), (3, 7));
        assert_eq!((r.hits[1].terms, r.hits[1].score), (2, 8));
    }

    #[test]
    fn close_term_matches_prefixes_for_fewer_points() {
        let tmp = TempDir::new("search-close");
        note(&tmp, "k8s.md", "title: Cluster\ntags: [kubernetes]");
        note(&tmp, "compose.md", "title: X\ncandidates: [docker-compose]");
        note(&tmp, "boot.md", "title: Booting fast");
        note(&tmp, "exact.md", "title: Y\ntags: [kube]");
        let v = vocab();
        let dirs = [tmp.path().into()];

        let r = search(&Query::parse("kube", &v), &dirs, &v);
        assert_eq!(names(&r, &tmp), ["exact.md"]);

        let r = search(&Query::parse("kube~", &v), &dirs, &v);
        assert_eq!(names(&r, &tmp), ["exact.md", "k8s.md"]);
        assert_eq!((r.hits[0].score, r.hits[1].score), (4, 2));
        assert_eq!(r.hits[1].matches, ["tag~kubernetes"]);

        let r = search(&Query::parse("compose~ boot~", &v), &dirs, &v);
        assert_eq!(names(&r, &tmp), ["boot.md", "compose.md"]);
        assert_eq!(r.hits[0].matches, ["title~booting"]);
        assert_eq!(r.hits[1].matches, ["cand~docker-compose"]);
    }

    #[test]
    fn close_needs_three_chars_and_whole_parts_back() {
        assert!(close_tag("docker-compose", "docker"));
        assert!(!close_tag("docker-compose", "dock"));
        assert!(!close_tag("go", "golang"));
        assert!(close_tag("gol", "golang"));
        assert_eq!(close_word("Go tips", "go"), None);
    }

    #[test]
    fn tilde_marks_bare_terms_only() {
        let q = Query::parse("kube~ +linux~ -win~ shell", &vocab());
        assert_eq!(q.required, ["linux"]);
        assert_eq!(q.excluded, ["win"]);
        let close: Vec<bool> = q.optional.iter().map(|t| t.close).collect();
        assert_eq!(close, [true, false]);
        assert_eq!(q.optional[0].word, "kube");
    }

    #[test]
    fn tag_match_outranks_title_match() {
        let tmp = TempDir::new("search-rank");
        note(&tmp, "a.md", "title: Shell tricks");
        note(&tmp, "b.md", "title: Other\ntags: [bash]");
        let v = vocab();
        let r = search(&Query::parse("shell", &v), &[tmp.path().into()], &v);
        assert_eq!(names(&r, &tmp), ["b.md", "a.md"]);
        assert_eq!((r.hits[0].score, r.hits[1].score), (4, 2));
    }

    #[test]
    fn required_and_excluded_check_tags_and_candidates_only() {
        let tmp = TempDir::new("search-req");
        note(
            &tmp,
            "title.md",
            "title: Linux guide\ndescription: windows too",
        );
        note(&tmp, "cand.md", "title: X\ncandidates: [linux]");
        let v = vocab();
        let r = search(&Query::parse("+linux", &v), &[tmp.path().into()], &v);
        assert_eq!(names(&r, &tmp), ["cand.md"]);
        assert_eq!(r.hits[0].matches, ["cand:linux"]);
        let r = search(&Query::parse("-windows", &v), &[tmp.path().into()], &v);
        assert_eq!(names(&r, &tmp), ["cand.md", "title.md"]);
    }

    #[test]
    fn prefixed_and_legacy_candidate_keys_both_search() {
        let tmp = TempDir::new("search-xcand");
        note(&tmp, "new.md", "title: X\nx-candidates: [tokio]");
        note(&tmp, "old.md", "title: Y\ncandidates: [tokio]");
        let v = vocab();
        let r = search(&Query::parse("+tokio", &v), &[tmp.path().into()], &v);
        assert_eq!(names(&r, &tmp), ["new.md", "old.md"]);
    }

    #[test]
    fn required_excluded_optional() {
        let tmp = TempDir::new("search");
        note(&tmp, "a/shell-linux.md", "title: A\ntags: [shell, linux]");
        note(&tmp, "a/b/shell-win.md", "title: B\ntags: [bash, windows]");
        note(&tmp, "shell-only.md", "title: C\ntags: [sh]");
        note(&tmp, "other.md", "title: D\ntags: [linux]");
        tmp.write("plain.md", "no frontmatter");
        tmp.write(".obsidian/hidden.md", "---\ntags: [shell]\n---\n");

        let r = search(
            &Query::parse("+shell linux -windows", &vocab()),
            &[tmp.path().into()],
            &vocab(),
        );
        assert_eq!(names(&r, &tmp), ["a/shell-linux.md", "shell-only.md"]);
        assert_eq!(r.hits[0].score, 4);
        assert_eq!(r.hits[0].title.as_deref(), Some("A"));
        assert_eq!(r.scanned, 4);
    }

    #[test]
    fn without_required_one_optional_must_match() {
        let tmp = TempDir::new("search-opt");
        note(&tmp, "x.md", "tags: [linux]");
        note(&tmp, "y.md", "tags: [rust]");
        let r = search(
            &Query::parse("linux macos", &vocab()),
            &[tmp.path().into()],
            &vocab(),
        );
        assert_eq!(names(&r, &tmp), ["x.md"]);
    }

    #[test]
    fn only_excluded_lists_the_rest() {
        let tmp = TempDir::new("search-excl");
        note(&tmp, "x.md", "tags: [linux]");
        note(&tmp, "y.md", "tags: [windows]");
        let r = search(
            &Query::parse("-windows", &vocab()),
            &[tmp.path().into()],
            &vocab(),
        );
        assert_eq!(names(&r, &tmp), ["x.md"]);
    }

    #[test]
    fn old_fields_candidates_and_odd_values_are_read() {
        let tmp = TempDir::new("search-old");
        note(
            &tmp,
            "old.md",
            "topics: [Linux]\ntechnologies: [Bash]\nlanguages: 5\ntags: '#notes'\n\
             candidates:\n  tags: [tokio]\n  technologies: [Yocto]",
        );
        let v = vocab();
        let r = search(
            &Query::parse("+shell +linux +notes +tokio +yocto", &v),
            &[tmp.path().into()],
            &v,
        );
        assert_eq!(r.hits.len(), 1, "{:?}", r.hits);
        assert_eq!(r.hits[0].tags, ["linux", "notes", "shell"]);
    }

    #[test]
    fn exclude_globs_skip_files_and_folders() {
        let tmp = TempDir::new("search-exclude");
        for rel in [
            "index.md",
            "kb/index.md",
            "kb/linux/index.md",
            "kb/linux/shell.md",
            "kb/private/secret.md",
            "kb/notes-index.md",
        ] {
            note(&tmp, rel, "title: Shell\ntags: [shell]");
        }
        let v = vocab();
        let patterns = ["**/index.md".to_string(), "kb/private/".to_string()];
        let exclude = Exclude::new(tmp.path(), &patterns).unwrap();
        let r = search_excluding(
            &Query::parse("shell", &v),
            &[tmp.path().into()],
            &exclude,
            &v,
        );
        assert_eq!(names(&r, &tmp), ["kb/linux/shell.md", "kb/notes-index.md"]);
        assert_eq!(r.scanned, 2);
    }

    #[test]
    fn exclude_applies_to_folders_given_relative_to_elsewhere() {
        let tmp = TempDir::new("search-exclude-sub");
        note(&tmp, "kb/a/index.md", "title: Shell\ntags: [shell]");
        note(&tmp, "kb/a/b.md", "title: Shell\ntags: [shell]");
        let v = vocab();
        let exclude = Exclude::new(tmp.path(), &["kb/*/index.md".to_string()]).unwrap();
        // Search starts below the root: patterns still count from the root.
        let r = search_excluding(
            &Query::parse("shell", &v),
            &[tmp.path().join("kb/a")],
            &exclude,
            &v,
        );
        assert_eq!(r.hits.len(), 1, "{:?}", r.hits);
        assert!(r.hits[0].path.ends_with("b.md"));
    }

    #[test]
    fn invalid_exclude_glob_is_an_error_naming_it() {
        let err = Exclude::new(Path::new("/kb"), &["kb/[x".to_string()])
            .unwrap_err()
            .to_string();
        assert!(err.contains("kb/[x"), "{err}");
    }
}
