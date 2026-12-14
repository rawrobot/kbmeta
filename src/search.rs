//! Tag search over notes in any folder tree: `+shell linux -windows`.
//!
//! Query terms and note tags both go through the vocabulary, so a search for
//! `bash` finds notes tagged `shell` when `bash` is a synonym, and notes
//! written by older versions (with `topics`, `technologies`, `languages`)
//! are searched by all of those values too.

use crate::pipeline::stage::split_frontmatter;
use crate::vocab::{CompiledVocab, tag_slug};
use serde::Deserialize;
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use walkdir::WalkDir;

/// A parsed query. Each term is already a canonical tag or a slug.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Query {
    /// `+x`: the note must have every one of these.
    pub required: Vec<String>,
    /// `-x`: the note must have none of these.
    pub excluded: Vec<String>,
    /// Bare terms: rank results; with no `+` term, at least one must match.
    pub optional: Vec<String>,
}

impl Query {
    /// Parse whitespace-separated terms; each resolved through `vocab`
    /// (synonym -> canonical tag), else slugged. Terms that slug to nothing
    /// (`+`, `-!!`) are ignored.
    pub fn parse(text: &str, vocab: &CompiledVocab) -> Self {
        let mut q = Self::default();
        for token in text.split_whitespace() {
            let (list, term) = match token.as_bytes()[0] {
                b'+' => (&mut q.required, &token[1..]),
                b'-' => (&mut q.excluded, &token[1..]),
                _ => (&mut q.optional, token),
            };
            let tag = normalize(term, vocab);
            if !tag.is_empty() && !list.contains(&tag) {
                list.push(tag);
            }
        }
        q
    }

    /// True if the query has no terms at all.
    pub fn is_empty(&self) -> bool {
        self.required.is_empty() && self.excluded.is_empty() && self.optional.is_empty()
    }

    /// Number of optional terms matched, or `None` if `tags` don't match.
    fn score(&self, tags: &BTreeSet<String>) -> Option<usize> {
        if !self.required.iter().all(|t| tags.contains(t))
            || self.excluded.iter().any(|t| tags.contains(t))
        {
            return None;
        }
        let hits = self.optional.iter().filter(|t| tags.contains(*t)).count();
        let needs_optional = self.required.is_empty() && !self.optional.is_empty();
        (!needs_optional || hits > 0).then_some(hits)
    }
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
    /// The note's normalized tags.
    pub tags: Vec<String>,
    /// Optional query terms matched.
    pub score: usize,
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
            let tags: BTreeSet<String> = [
                &header.tags,
                &header.candidates,
                &header.topics,
                &header.technologies,
                &header.languages,
            ]
            .into_iter()
            .flatten()
            .map(|t| normalize(t, vocab))
            .filter(|t| !t.is_empty())
            .collect();
            if let Some(score) = query.score(&tags) {
                result.hits.push(Hit {
                    path: path.to_path_buf(),
                    title: header.title,
                    tags: tags.into_iter().collect(),
                    score,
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
        assert_eq!(q.optional, ["linux", "cpp"]);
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
        assert_eq!(r.hits[0].score, 1);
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
        assert_eq!(
            r.hits[0].tags,
            ["linux", "notes", "shell", "tokio", "yocto"]
        );
    }
}
