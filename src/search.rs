//! Metadata search over notes in any folder tree: `+shell linux -windows`.
//!
//! Query terms and note tags both go through the vocabulary, so a search for
//! `bash` finds notes tagged `shell` when `bash` is a synonym, and notes
//! written by older versions (with `topics`, `technologies`, `languages`)
//! are searched by all of those values too.
//!
//! `+x` / `-x` filter on tags and candidates only. Each bare term scores
//! points for every field it matches: tag 3, title word 2, candidate 1,
//! description word 1 (see `docs/superpowers/specs/2026-12-15-weighted-search-design.md`).

use crate::pipeline::stage::split_frontmatter;
use crate::vocab::{CompiledVocab, tag_slug};
use serde::Deserialize;
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use walkdir::WalkDir;

/// Points a bare term earns per field it matches.
const TAG_POINTS: usize = 3;
const TITLE_POINTS: usize = 2;
const CANDIDATE_POINTS: usize = 1;
const DESCRIPTION_POINTS: usize = 1;

/// A bare query term in both forms it is matched in.
#[derive(Debug, PartialEq, Eq)]
pub struct Term {
    /// Canonical tag or slug, matched against tags and candidates.
    pub tag: String,
    /// The word as typed, lowercased, matched against title and description.
    pub word: String,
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
    /// (`+`, `-!!`) are ignored.
    pub fn parse(text: &str, vocab: &CompiledVocab) -> Self {
        let mut q = Self::default();
        for token in text.split_whitespace() {
            let (sign, term) = match token.as_bytes()[0] {
                b'+' | b'-' => (Some(token.as_bytes()[0]), &token[1..]),
                _ => (None, token),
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

    /// Score and match labels (`tag:x`, `title:x`, ...), or `None` if the
    /// note fails the filters.
    fn score(&self, note: &NoteFields) -> Option<(usize, Vec<String>)> {
        let has = |t: &String| note.tags.contains(t) || note.candidates.contains(t);
        if !self.required.iter().all(has) || self.excluded.iter().any(has) {
            return None;
        }
        let mut score = 0;
        let mut matches = Vec::new();
        for t in &self.required {
            let field = if note.tags.contains(t) { "tag" } else { "cand" };
            matches.push(format!("{field}:{t}"));
        }
        for t in &self.optional {
            let fields = [
                ("tag", TAG_POINTS, note.tags.contains(&t.tag), &t.tag),
                (
                    "title",
                    TITLE_POINTS,
                    has_word(&note.title, &t.word),
                    &t.word,
                ),
                (
                    "desc",
                    DESCRIPTION_POINTS,
                    has_word(&note.description, &t.word),
                    &t.word,
                ),
                (
                    "cand",
                    CANDIDATE_POINTS,
                    note.candidates.contains(&t.tag),
                    &t.tag,
                ),
            ];
            for (field, points, hit, shown) in fields {
                if hit {
                    score += points;
                    matches.push(format!("{field}:{shown}"));
                }
            }
        }
        let needs_optional = self.required.is_empty() && !self.optional.is_empty();
        (!needs_optional || score > 0).then_some((score, matches))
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
    #[serde(default, deserialize_with = "lenient_list")]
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
    /// Weighted points of the bare query terms matched.
    pub score: usize,
    /// Where terms matched, in query order: `tag:x`, `title:x`, `desc:x`,
    /// `cand:x` (`+` terms too, without points).
    pub matches: Vec<String>,
}

/// Result of [`search`]: hits (best first, then by path) and the number of
/// notes looked at.
#[derive(Debug, Default)]
pub struct SearchResult {
    pub hits: Vec<Hit>,
    pub scanned: usize,
}

/// Search every `*.md` with YAML frontmatter under `roots` (recursively,
/// hidden folders skipped). Unreadable files and files without frontmatter
/// are not notes and are skipped silently.
pub fn search(query: &Query, roots: &[PathBuf], vocab: &CompiledVocab) -> SearchResult {
    let mut result = SearchResult::default();
    for root in roots {
        let walker = WalkDir::new(root)
            .into_iter()
            .filter_entry(|e| e.depth() == 0 || !is_hidden(e.path()));
        for entry in walker.filter_map(Result::ok) {
            let path = entry.path();
            if !entry.file_type().is_file()
                || path.extension().and_then(|e| e.to_str()) != Some("md")
            {
                continue;
            }
            let Some(header) = read_header(path) else {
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
            if let Some((score, matches)) = query.score(&note) {
                result.hits.push(Hit {
                    path: path.to_path_buf(),
                    title: header.title,
                    tags: note.tags.into_iter().collect(),
                    score,
                    matches,
                });
            }
        }
    }
    result
        .hits
        .sort_by(|a, b| b.score.cmp(&a.score).then_with(|| a.path.cmp(&b.path)));
    result
}

/// `.git`, `.obsidian`, ... (but not `.` or `..` given as a root).
fn is_hidden(path: &Path) -> bool {
    path.file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.starts_with('.') && n != "." && n != "..")
}

fn read_header(path: &Path) -> Option<NoteHeader> {
    let text = fs::read_to_string(path).ok()?;
    let (fm, _) = split_frontmatter(&text)?;
    serde_yaml::from_str(fm).ok()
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
        assert_eq!(r.hits[0].score, 3 + 2 + 1 + 1);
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
    fn tag_match_outranks_title_match() {
        let tmp = TempDir::new("search-rank");
        note(&tmp, "a.md", "title: Shell tricks");
        note(&tmp, "b.md", "title: Other\ntags: [bash]");
        let v = vocab();
        let r = search(&Query::parse("shell", &v), &[tmp.path().into()], &v);
        assert_eq!(names(&r, &tmp), ["b.md", "a.md"]);
        assert_eq!((r.hits[0].score, r.hits[1].score), (3, 2));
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
        assert_eq!(r.hits[0].score, 3);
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
}
