//! The staging area: where processed notes are written for human review
//! before they go into the KB.
//!
//! [`Stage`] owns the stage folder and the new-terms queue file. It also keeps
//! an index of which source documents are already staged, so re-running a
//! batch does not produce `foo_2.md`, `foo_3.md`... duplicates.

use crate::vocab::CompiledVocab;
use crate::vocab::mention::MentionText;
use anyhow::{Context, Result};
use chrono::Utc;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

/// Kind of note, as chosen by the LLM (the JSON schema restricts it to these).
#[derive(Debug, Deserialize, Serialize, Clone)]
pub enum DocType {
    Note,
    Design,
    Reference,
    HowTo,
    Cheatsheet,
}

/// Most tags kept on a note (matches `maxItems` in the shipped schema).
const MAX_TAGS: usize = 10;

/// Most candidates kept per note: room for review, but still a cap, so one
/// chatty reply can't flood the queue.
const MAX_CANDIDATES: usize = 8;

/// The JSON object the LLM returns (shape defined by `schema.yaml`).
#[derive(Debug, Deserialize)]
struct LlmResponse {
    r#type: DocType,
    title: String,
    description: String,
    #[serde(default)]
    tags: Vec<String>,
    filename: String,
}

impl LlmResponse {
    /// Parse the model's reply. Tolerates a Markdown code fence around the
    /// JSON (```` ```json ... ``` ````): some models add one when constrained
    /// decoding is off, e.g. in a reply pasted from a chat UI (`--engine reply`).
    fn parse(raw: &str) -> Result<Self> {
        let clean = raw
            .trim()
            .trim_start_matches("```json")
            .trim_start_matches("```")
            .trim_end_matches("```")
            .trim();
        serde_json::from_str(clean).context("Invalid LLM JSON")
    }
}

/// YAML frontmatter written at the top of every staged note. Field order
/// here is the order in the file: OKF standard keys in canonical order
/// (`type, title, description, tags, status, generated, sources`; `okf lint`
/// L2), our extension keys after them, with the `x-` prefix OKF reserves
/// for extensions. `mark-verified` appends `verified` later.
#[derive(Debug, Serialize)]
struct Frontmatter {
    r#type: DocType,
    title: String,
    description: String,
    tags: Vec<String>,
    /// OKF lifecycle: always [`STATUS`]; a human promotes it after review.
    status: &'static str,
    generated: Generated,
    /// Where the note came from (OKF §5.1), taken from clipper frontmatter
    /// (see [`clip_metadata`]). Left out when the source had no URL.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    sources: Vec<Source>,
    /// Fingerprint of the exact source text this note was produced from (see
    /// [`source_hash`]). [`Stage::open`] reads it back to detect sources
    /// that are already staged.
    #[serde(rename = "x-source_hash")]
    source_hash: String,
    /// Unknown terms awaiting vocabulary review. Left out when empty.
    #[serde(rename = "x-candidates", skip_serializing_if = "Vec::is_empty")]
    candidates: Vec<String>,
}

/// OKF v0.2 provenance (§5.2): who produced the note and when. `by` is
/// `<kind>:<name>`; OKF kinds are `human`, `team` and `process`.
#[derive(Debug, Serialize)]
struct Generated {
    by: &'static str,
    at: String,
}

/// OKF actor that stages notes.
const GENERATED_BY: &str = "process:kb-meta";

/// OKF `status` of a staged note: machine-written, not reviewed yet.
const STATUS: &str = "draft";

/// One OKF `sources` entry (§5.1). Only `resource` is required.
#[derive(Debug, Serialize, PartialEq)]
pub(crate) struct Source {
    resource: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    author: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    last_modified: Option<String>,
}

/// What we keep from a web clipper's frontmatter on the source document.
#[derive(Debug, Default, PartialEq)]
pub(crate) struct Clip {
    /// The article's own title; preferred over the LLM's.
    pub(crate) title: Option<String>,
    pub(crate) source: Option<Source>,
}

/// Frontmatter keys web clippers write that have no OKF home. `retag`
/// removes them from older notes (after [`clip_from_mapping`] has taken
/// what it keeps).
pub(crate) const CLIPPER_KEYS: [&str; 10] = [
    "url",
    "source_url",
    "author",
    "source",
    "source_type",
    "filename",
    "date_saved",
    "date_published",
    "word_count",
    "reading_time",
];

/// Read clipper metadata from a source's frontmatter YAML: `title`, `url`
/// (or `source_url`), `author` and `date_published`. Every other key
/// (`description`, `source`, `date_saved`, `word_count`...) is dropped: the
/// LLM writes the description, and the rest has no OKF home. Values that
/// aren't non-empty strings are ignored, and so is unparsable YAML.
fn clip_metadata(yaml: &str) -> Clip {
    match serde_yaml::from_str::<serde_yaml::Mapping>(yaml) {
        Ok(map) => clip_from_mapping(&map),
        Err(_) => Clip::default(),
    }
}

/// [`clip_metadata`] for frontmatter that is already parsed.
pub(crate) fn clip_from_mapping(map: &serde_yaml::Mapping) -> Clip {
    let get = |keys: &[&str]| {
        keys.iter().find_map(|k| {
            let s = map.get(*k)?.as_str()?.trim();
            (!s.is_empty()).then(|| s.to_string())
        })
    };
    let title = get(&["title"]);
    let source = get(&["url", "source_url"]).map(|resource| Source {
        resource,
        title: title.clone(),
        author: get(&["author"]).and_then(|a| author_actor(&a)),
        last_modified: get(&["date_published"]).and_then(|d| utc_timestamp(&d)),
    });
    Clip { title, source }
}

/// A clipper's author name as an OKF actor (§7): `Arham Ali` becomes
/// `human:arham-ali` (OKF ids have no spaces). A value that already looks
/// like `<kind>:<id>` is kept. `None` if nothing usable is left.
fn author_actor(name: &str) -> Option<String> {
    if let Some((kind, id)) = name.split_once(':')
        && !kind.is_empty()
        && kind.chars().all(|c| c.is_ascii_lowercase())
        && !id.is_empty()
        && !id.contains(char::is_whitespace)
    {
        return Some(name.to_string());
    }
    let slug = name
        .to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect::<Vec<_>>()
        .join("-");
    (!slug.is_empty()).then(|| format!("human:{slug}"))
}

/// A clipper date as an RFC 3339 UTC timestamp, or `None` if it is neither
/// RFC 3339 nor a plain `YYYY-MM-DD` date.
fn utc_timestamp(date: &str) -> Option<String> {
    if let Ok(t) = chrono::DateTime::parse_from_rfc3339(date) {
        return Some(
            t.with_timezone(&Utc)
                .to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
        );
    }
    chrono::NaiveDate::parse_from_str(date, "%Y-%m-%d")
        .ok()
        .map(|d| format!("{d}T00:00:00Z"))
}

/// The only frontmatter field `Stage::open` needs from existing notes. Every
/// other key is ignored, so hand-edited notes still parse.
#[derive(Debug, Deserialize)]
struct StagedHeader {
    /// `source_hash` in notes staged before the `x-` prefix.
    #[serde(default, rename = "x-source_hash", alias = "source_hash")]
    source_hash: Option<String>,
}

/// Stage folder plus new-terms queue for one batch / one `ingest` call.
pub struct Stage {
    dir: PathBuf,
    queue_path: PathBuf,
    /// `source_hash` -> staged note produced from that source. Filled from
    /// disk by `open` and updated by every `ingest`, so duplicates *within*
    /// one batch (two identical input files) are detected too.
    staged: HashMap<String, PathBuf>,
}

impl Stage {
    /// Open the stage folder (create it if missing) and index the notes
    /// already in it.
    ///
    /// Only top-level `*.md` files are scanned, because `ingest` writes
    /// notes there and nowhere deeper. Files that can't be read, have no
    /// frontmatter, or have no `source_hash` (hand-written notes, or notes
    /// staged by older versions of this tool) are skipped silently. One odd
    /// file must not block the batch, and the worst case is one more
    /// re-processing of that source.
    pub fn open(dir: &Path, queue_path: &Path) -> Result<Self> {
        fs::create_dir_all(dir)
            .with_context(|| format!("Failed to create stage folder {:?}", dir))?;

        let mut staged = HashMap::new();
        let entries =
            fs::read_dir(dir).with_context(|| format!("Failed to list stage folder {:?}", dir))?;
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_file() || path.extension().and_then(|e| e.to_str()) != Some("md") {
                continue;
            }
            if let Ok(text) = fs::read_to_string(&path)
                && let Some(hash) = staged_source_hash(&text)
            {
                // `or_insert`: if the same source was staged twice (e.g. with
                // --force), report the first one found.
                staged.entry(hash).or_insert(path);
            }
        }

        Ok(Self {
            dir: dir.to_path_buf(),
            queue_path: queue_path.to_path_buf(),
            staged,
        })
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// The staged note produced from exactly this source text, if any.
    ///
    /// This is the duplicate check: callers skip the (slow) LLM call when it
    /// returns `Some`, unless the user passed `--force`.
    pub fn find_source(&self, source_md: &str) -> Option<&Path> {
        self.staged
            .get(&source_hash(source_md))
            .map(PathBuf::as_path)
    }

    /// Normalize an LLM response against the vocabulary and write the staged
    /// note: YAML frontmatter followed by the original body. Unknown terms
    /// are appended to the new-terms queue. Returns the note's path.
    ///
    /// Always writes. The duplicate policy is the caller's decision (see
    /// [`Stage::find_source`]). If a note with the same file name exists, the
    /// new one gets a `_2`, `_3`... suffix rather than overwriting it.
    pub fn ingest(
        &mut self,
        raw_json: &str,
        original_md: &str,
        vocab: &CompiledVocab,
    ) -> Result<PathBuf> {
        let parsed = LlmResponse::parse(raw_json)?;

        // The model describes, the code classifies: each proposed tag is
        // either known (canonical tag on the note) or a candidate (note's
        // `candidates:` + review queue). Known tools and languages need
        // evidence in the document (see `CompiledVocab::classify`).
        let tags = vocab.classify(
            &parsed.tags,
            &MentionText::new(original_md),
            MAX_TAGS,
            MAX_CANDIDATES,
        );

        // Frontmatter the source already had is replaced by ours, not
        // merged. Only clipper title and provenance carry over.
        let (clip, body) = match split_frontmatter(original_md) {
            Some((yaml, body)) => (clip_metadata(yaml), body.trim_start_matches(['\r', '\n'])),
            None => (Clip::default(), original_md),
        };

        let hash = source_hash(original_md);
        let fm = Frontmatter {
            r#type: parsed.r#type,
            title: clip.title.unwrap_or_else(|| parsed.title.trim().into()),
            description: parsed.description.trim().into(),
            status: STATUS,
            generated: Generated {
                by: GENERATED_BY,
                at: Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
            },
            sources: clip.source.into_iter().collect(),
            source_hash: hash.clone(),
            tags: tags.known,
            candidates: tags.candidates,
        };

        fs::create_dir_all(&self.dir)?;
        let out_path = unique_md_path(&self.dir, &sanitize_filename(&parsed.filename));
        fs::write(
            &out_path,
            format!("---\n{}---\n\n{}", serde_yaml::to_string(&fm)?, body),
        )
        .with_context(|| format!("Failed to write {:?}", out_path))?;

        // A document staged before (`run --force`) always gets a line, even an
        // empty one: the review reads the last line per `source_hash`, so the
        // old line must not keep winning with candidates the note lost.
        let restaged = self.staged.contains_key(&hash);
        if restaged || !fm.candidates.is_empty() {
            // The queue references the note by `source_hash`, not by path:
            // archived originals get deleted and staged notes are moved
            // around by hand, but the hash travels with the note's
            // frontmatter. `note` is the actual file name at staging time
            // (with any `_2` suffix), a hint for people only.
            let note = out_path
                .file_name()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default();
            self.append_candidates(QueueLine {
                timestamp: &fm.generated.at,
                source_hash: &hash,
                note: &note,
                title: &fm.title,
                description: &fm.description,
                candidates: &fm.candidates,
            })?;
        }

        self.staged.insert(hash, out_path.clone());
        Ok(out_path)
    }

    /// Append one JSON line to the review queue (JSONL: one object per line,
    /// append-only, so concurrent readers never see a half-rewritten file):
    ///
    /// ```json
    /// {"timestamp":"…","source_hash":"fnv1a64:…","note":"x.md",
    ///  "title":"…","description":"…",
    ///  "candidates":["actor-model","tokio"]}
    /// ```
    ///
    /// `title` and `description` tell the reviewing LLM what the document was
    /// about, even after the note was moved or deleted.
    ///
    /// Lines written by older versions (`candidates` as a per-field object,
    /// or `source_doc` + `new_terms`) stay in the file; readers accept all
    /// shapes.
    fn append_candidates(&self, q: QueueLine) -> Result<()> {
        if let Some(p) = self.queue_path.parent() {
            fs::create_dir_all(p)?;
        }
        let line = serde_json::to_string(&serde_json::json!({
            "timestamp": q.timestamp,
            "source_hash": q.source_hash,
            "note": q.note,
            "title": q.title,
            "description": q.description,
            "candidates": q.candidates,
        }))?;
        let mut f = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.queue_path)
            .with_context(|| format!("Failed to open queue {:?}", self.queue_path))?;
        writeln!(f, "{}", line)?;
        Ok(())
    }
}

/// Everything one review-queue line holds (see [`Stage::append_candidates`]).
struct QueueLine<'a> {
    timestamp: &'a str,
    source_hash: &'a str,
    note: &'a str,
    title: &'a str,
    description: &'a str,
    candidates: &'a [String],
}

/// `<dir>/<stem>.md`, or `<stem>_2.md`, `<stem>_3.md`... if taken.
pub fn unique_md_path(dir: &Path, stem: &str) -> PathBuf {
    unique_path(dir, stem, "md")
}

/// `<dir>/<stem>.<ext>`, or `<stem>_2.<ext>`, `<stem>_3.<ext>`... if taken.
///
/// Never overwrites: used for staged notes, request dumps and vocabulary
/// backups, which can share a name (two notes with the same proposed
/// filename, two requests or two vocab writes in the same second).
pub fn unique_path(dir: &Path, stem: &str, ext: &str) -> PathBuf {
    let mut candidate = dir.join(format!("{stem}.{ext}"));
    let mut counter = 2usize;
    while candidate.exists() {
        candidate = dir.join(format!("{stem}_{counter}.{ext}"));
        counter += 1;
    }
    candidate
}

/// Stable fingerprint of a source document: `fnv1a64:<16 hex digits>`.
///
/// * Why not `std::hash::DefaultHasher`: its algorithm is not guaranteed
///   stable across Rust releases, and these hashes are stored on disk.
/// * Why not SHA-256: it would need another dependency, and this is not
///   security-sensitive. A collision only means a document is wrongly
///   treated as "already staged" (fixable with `--force`), and with 64 bits
///   that is practically impossible at KB scale.
///
/// Hashes the exact text, so any edit to the source, including changing
/// line endings, produces a new hash and the document is processed again.
pub fn source_hash(text: &str) -> String {
    const OFFSET_BASIS: u64 = 0xcbf2_9ce4_8422_2325;
    const PRIME: u64 = 0x0000_0100_0000_01b3;
    let h = text
        .bytes()
        .fold(OFFSET_BASIS, |h, b| (h ^ u64::from(b)).wrapping_mul(PRIME));
    format!("fnv1a64:{h:016x}")
}

/// Split `text` into `(frontmatter_yaml, body)` if it starts with a YAML
/// frontmatter block.
///
/// Stricter than a plain `find("\n---")`: the opening `---` must be the very
/// first line, and the closing delimiter must be a line that is exactly
/// `---` (trailing `\r` allowed for CRLF files). So `----` or `---text`
/// inside the YAML does not end the block early. A leading UTF-8 BOM is
/// ignored. Returns `None` without a complete block; the whole text is then
/// body.
pub fn split_frontmatter(text: &str) -> Option<(&str, &str)> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let rest = text
        .strip_prefix("---\n")
        .or_else(|| text.strip_prefix("---\r\n"))?;

    let mut offset = 0;
    for line in rest.split_inclusive('\n') {
        if line.trim_end_matches(['\r', '\n']) == "---" {
            return Some((&rest[..offset], &rest[offset + line.len()..]));
        }
        offset += line.len();
    }
    None
}

/// `source_hash` from a staged note's frontmatter, if present and valid.
fn staged_source_hash(text: &str) -> Option<String> {
    let (yaml, _) = split_frontmatter(text)?;
    serde_yaml::from_str::<StagedHeader>(yaml).ok()?.source_hash
}

/// Turn an LLM-proposed filename into a safe file stem.
///
/// Keeps `a-z`, `0-9`, `-`; turns runs of whitespace/underscores into a single
/// `_`; drops everything else (including `/` and `.`, so no path traversal or
/// hidden files); caps the length at 50 chars. Falls back to `untitled_note`.
pub fn sanitize_filename(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut prev_us = false;
    for ch in raw.chars().map(|c| c.to_ascii_lowercase()) {
        if ch.is_ascii_lowercase() || ch.is_ascii_digit() || ch == '-' {
            out.push(ch);
            prev_us = false;
        } else if (ch == '_' || ch.is_whitespace()) && !prev_us && !out.is_empty() {
            out.push('_');
            prev_us = true;
        }
    }
    let stem: String = out.trim_matches('_').chars().take(50).collect();
    let stem = stem.trim_end_matches('_');
    if stem.is_empty() {
        "untitled_note".into()
    } else {
        stem.into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_util::TempDir;
    use crate::vocab::VocabFile;

    #[test]
    fn unique_path_uses_extension_and_counter() {
        let tmp = TempDir::new("unique-path");
        assert_eq!(
            unique_path(tmp.path(), "a", "yaml"),
            tmp.path().join("a.yaml")
        );
        tmp.write("a.yaml", "");
        assert_eq!(
            unique_path(tmp.path(), "a", "yaml"),
            tmp.path().join("a_2.yaml")
        );
    }
    use serde_json::Value;

    fn vocab() -> CompiledVocab {
        let v: VocabFile = serde_yaml::from_str(
            r#"
tags:
  - canonical: embedded-databases
    kind: topic
    aliases: [sqlite-storage]
  - canonical: sqlite
    kind: tool
    aliases: [SQLite, sqlite3]
  - canonical: version-control
    aliases: [github]
  - canonical: rust
    kind: language
    aliases: [cargo]
"#,
        )
        .unwrap();
        v.compile()
    }

    /// Minimal valid LLM reply with the given filename and no new terms.
    fn reply(filename: &str) -> String {
        format!(
            r#"{{"type":"Note","title":"T","description":"D","tags":[],"filename":"{filename}"}}"#
        )
    }

    fn open(tmp: &TempDir) -> Stage {
        let dir = tmp.path().join("stage");
        Stage::open(&dir, &dir.join("new_terms.jsonl")).unwrap()
    }

    // ---- candidates: note frontmatter + review queue ----

    /// The queue file's lines, parsed.
    fn queue_lines(tmp: &TempDir) -> Vec<Value> {
        match fs::read_to_string(tmp.path().join("stage/new_terms.jsonl")) {
            Ok(text) => text
                .lines()
                .map(|l| serde_json::from_str(l).unwrap())
                .collect(),
            Err(_) => Vec::new(),
        }
    }

    /// The note's frontmatter as YAML.
    fn frontmatter(note: &Path) -> serde_yaml::Value {
        let text = fs::read_to_string(note).unwrap();
        let (fm, _) = split_frontmatter(&text).unwrap();
        serde_yaml::from_str(fm).unwrap()
    }

    fn yaml_list(v: &serde_yaml::Value) -> Vec<String> {
        v.as_sequence()
            .map(|s| s.iter().map(|x| x.as_str().unwrap().to_string()).collect())
            .unwrap_or_default()
    }

    #[test]
    fn unknown_terms_become_candidates_in_note_and_queue() {
        let tmp = TempDir::new("cand");
        let mut stage = open(&tmp);
        let response = r#"{"type":"Reference","title":"Actors","description":"D",
            "tags":["Version Control","Message Passing","SQLite","Rust","Kafka","Tokio"],
            "filename":"actors"}"#;
        // Mentions SQLite, has Rust code.
        let doc = "# Actors\nTokio tasks and an SQLite cache.\n```rust\nfn main() {}\n```\n";

        let out = stage.ingest(response, doc, &vocab()).unwrap();

        let fm = frontmatter(&out);
        assert_eq!(
            yaml_list(&fm["tags"]),
            ["version-control", "sqlite", "rust"]
        );
        assert_eq!(
            yaml_list(&fm["x-candidates"]),
            ["message-passing", "kafka", "tokio"]
        );
        // Only tags: no old fields.
        assert!(fm.get("topics").is_none() && fm.get("technologies").is_none());

        let lines = queue_lines(&tmp);
        assert_eq!(lines.len(), 1);
        let line = &lines[0];
        assert_eq!(line["source_hash"], source_hash(doc));
        assert_eq!(line["note"], "actors.md");
        // What the document is about, for the vocabulary review.
        assert_eq!(line["title"], "Actors");
        assert_eq!(line["description"], "D");
        assert_eq!(
            line["candidates"],
            serde_json::json!(["message-passing", "kafka", "tokio"])
        );
        // No paths, no legacy keys.
        assert!(line.get("source_doc").is_none());
        assert!(line.get("new_terms").is_none());
    }

    #[test]
    fn unmentioned_known_tool_is_dropped() {
        let tmp = TempDir::new("guard");
        let mut stage = open(&tmp);
        let response = r#"{"type":"Note","title":"T","description":"D",
            "tags":["sqlite","rust"],"filename":"g"}"#;
        let out = stage.ingest(response, "about postgres", &vocab()).unwrap();
        let fm = frontmatter(&out);
        assert!(yaml_list(&fm["tags"]).is_empty(), "{fm:?}");
        assert!(fm.get("x-candidates").is_none());
    }

    #[test]
    fn note_without_candidates_has_no_key_and_no_queue_line() {
        let tmp = TempDir::new("nocand");
        let mut stage = open(&tmp);
        let response = r#"{"type":"Note","title":"T","description":"D",
            "tags":["github","sqlite3"],"filename":"plain"}"#;

        let out = stage.ingest(response, "uses sqlite3", &vocab()).unwrap();

        let text = fs::read_to_string(&out).unwrap();
        assert!(!text.contains("candidates"), "{text}");
        assert!(queue_lines(&tmp).is_empty());
    }

    #[test]
    fn restaging_without_candidates_supersedes_old_queue_line() {
        // `run --force` on a document whose new reply has no unknown terms:
        // an empty line must be written so the stale one no longer wins.
        let tmp = TempDir::new("restage");
        let mut stage = open(&tmp);
        let with = r#"{"type":"Note","title":"T","description":"D",
            "tags":["brand-new"],"filename":"doc"}"#;
        let without = r#"{"type":"Note","title":"T","description":"D",
            "tags":["github"],"filename":"doc"}"#;
        stage.ingest(with, "body", &vocab()).unwrap();
        stage.ingest(without, "body", &vocab()).unwrap();

        let lines = queue_lines(&tmp);
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[1]["source_hash"], source_hash("body"));
        assert_eq!(lines[1]["candidates"], serde_json::json!([]));
    }

    #[test]
    fn queue_note_name_is_actual_suffixed_file() {
        let tmp = TempDir::new("collide");
        let mut stage = open(&tmp);
        let with_new_tag = r#"{"type":"Note","title":"T","description":"D","tags":["x-new"],
            "filename":"same"}"#;

        stage.ingest(&reply("same"), "doc one", &vocab()).unwrap();
        let second = stage.ingest(with_new_tag, "doc two", &vocab()).unwrap();

        assert_eq!(second.file_name().unwrap(), "same_2.md");
        assert_eq!(queue_lines(&tmp)[0]["note"], "same_2.md");
    }

    // ---- duplicate detection (review bug #7) ----

    #[test]
    fn staged_source_is_found_after_reopening_the_stage() {
        let tmp = TempDir::new("dedup-reopen");
        let doc = "# WAL\nSome text\n";
        let out = open(&tmp).ingest(&reply("wal"), doc, &vocab()).unwrap();

        // Fresh `Stage`, as in the next `run` invocation: index rebuilt from disk.
        let stage = open(&tmp);
        assert_eq!(stage.find_source(doc), Some(out.as_path()));
        assert_eq!(stage.find_source("# WAL\nSome other text\n"), None);
    }

    #[test]
    fn note_with_unprefixed_source_hash_is_still_found() {
        let tmp = TempDir::new("dedup-legacy");
        let p = tmp.write(
            "stage/old.md",
            &format!(
                "---\ntitle: x\nsource_hash: {}\n---\nbody",
                source_hash("doc")
            ),
        );
        assert_eq!(open(&tmp).find_source("doc"), Some(p.as_path()));
    }

    #[test]
    fn staged_source_is_found_within_the_same_batch() {
        let tmp = TempDir::new("dedup-same");
        let mut stage = open(&tmp);
        let out = stage.ingest(&reply("a"), "same text", &vocab()).unwrap();
        assert_eq!(stage.find_source("same text"), Some(out.as_path()));
    }

    #[test]
    fn notes_without_source_hash_and_non_md_files_are_ignored() {
        let tmp = TempDir::new("dedup-ignore");
        tmp.write("stage/handwritten.md", "---\ntitle: x\n---\nbody");
        tmp.write("stage/no_frontmatter.md", "just text");
        tmp.write(
            "stage/notes.txt",
            &format!("---\nsource_hash: {}\n---\n", source_hash("doc")),
        );
        let stage = open(&tmp);
        assert!(stage.staged.is_empty(), "{:?}", stage.staged);
    }

    #[test]
    fn source_frontmatter_is_replaced_and_hash_recorded() {
        let tmp = TempDir::new("body");
        let doc = "---\nstale: old\n---\n\n# Body\n";
        let out = open(&tmp).ingest(&reply("b"), doc, &vocab()).unwrap();
        let note = fs::read_to_string(out).unwrap();
        assert!(!note.contains("stale"), "{note}");
        assert!(note.ends_with("---\n\n# Body\n"), "{note}");
        assert!(note.contains(&format!("x-source_hash: {}", source_hash(doc))));
    }

    #[test]
    fn generated_is_okf_v02_by_at_mapping() {
        let tmp = TempDir::new("generated");
        let out = open(&tmp).ingest(&reply("g"), "text", &vocab()).unwrap();
        let note = fs::read_to_string(out).unwrap();
        let (fm, _) = split_frontmatter(&note).unwrap();
        let fm: serde_yaml::Value = serde_yaml::from_str(fm).unwrap();
        assert_eq!(fm["generated"]["by"], "process:kb-meta");
        let at = fm["generated"]["at"].as_str().unwrap();
        assert!(chrono::DateTime::parse_from_rfc3339(at).is_ok(), "{at}");
        assert!(fm.get("timestamp").is_none(), "{note}");
        assert_eq!(fm["status"], "draft");
        assert!(fm.get("sources").is_none(), "no url, no sources: {note}");
    }

    #[test]
    fn clipper_metadata_becomes_title_and_okf_source() {
        let tmp = TempDir::new("clip");
        let doc = "---\ntitle: \"10 GitHub Repos\"\nauthor: \"Arham Ali\"\nsource: \"Medium\"\n\
            url: \"https://medium.com/x\"\ndate_saved: \"2026-12-12T13:13:33.011Z\"\n\
            date_published: \"2026-11-28T06:30:12Z\"\nword_count: \"1661\"\n\
            description: \"Teaser.\"\n---\n# Repos\nbody\n";
        let out = open(&tmp).ingest(&reply("r"), doc, &vocab()).unwrap();
        let text = fs::read_to_string(&out).unwrap();
        let fm = frontmatter(&out);
        assert_eq!(fm["title"], "10 GitHub Repos", "source title wins");
        assert_eq!(fm["description"], "D", "LLM description wins");
        let src = &fm["sources"][0];
        assert_eq!(src["resource"], "https://medium.com/x");
        assert_eq!(src["title"], "10 GitHub Repos");
        assert_eq!(src["author"], "human:arham-ali");
        assert_eq!(src["last_modified"], "2026-11-28T06:30:12Z");
        for dropped in ["source", "date_saved", "word_count", "url", "author"] {
            assert!(fm.get(dropped).is_none(), "{dropped} kept: {text}");
        }
        // OKF canonical order (`okf lint` L2).
        let keys: Vec<_> = fm
            .as_mapping()
            .unwrap()
            .keys()
            .map(|k| k.as_str().unwrap())
            .collect();
        assert_eq!(
            keys,
            [
                "type",
                "title",
                "description",
                "tags",
                "status",
                "generated",
                "sources",
                "x-source_hash"
            ]
        );
        assert!(text.ends_with("---\n\n# Repos\nbody\n"), "{text}");
    }

    #[test]
    fn clip_metadata_edge_cases() {
        // `source_url` alias, date-only, no author.
        let c = clip_metadata("source_url: https://a.b\ndate_published: 2026-01-02\n");
        assert_eq!(
            c.source,
            Some(Source {
                resource: "https://a.b".into(),
                title: None,
                author: None,
                last_modified: Some("2026-01-02T00:00:00Z".into()),
            })
        );
        // Title without url: title kept, no source. Non-string url ignored.
        let c = clip_metadata("title: T\nurl: 5\n");
        assert_eq!((c.title.as_deref(), c.source), (Some("T"), None));
        // Bad YAML or a bad date never fails the note.
        assert_eq!(clip_metadata("[oops"), Clip::default());
        let c = clip_metadata("url: u\ndate_published: last week\n");
        assert_eq!(c.source.unwrap().last_modified, None);
    }

    #[test]
    fn author_actor_slugifies_names_and_keeps_actors() {
        assert_eq!(
            author_actor("Arham Ali").as_deref(),
            Some("human:arham-ali")
        );
        assert_eq!(
            author_actor("  J. R. Smith ").as_deref(),
            Some("human:j-r-smith")
        );
        assert_eq!(
            author_actor("team:ga4-docs").as_deref(),
            Some("team:ga4-docs")
        );
        assert_eq!(author_actor("Re: Ali").as_deref(), Some("human:re-ali"));
        assert_eq!(author_actor("@@").as_deref(), None);
    }

    #[test]
    fn source_hash_is_stable_fnv1a64() {
        // Reference values of 64-bit FNV-1a. If these change, every hash
        // already stored in staged notes becomes stale.
        assert_eq!(source_hash(""), "fnv1a64:cbf29ce484222325");
        assert_eq!(source_hash("a"), "fnv1a64:af63dc4c8601ec8c");
    }

    // ---- frontmatter splitting ----

    #[test]
    fn split_frontmatter_basic_and_crlf() {
        assert_eq!(
            split_frontmatter("---\na: 1\n---\nbody"),
            Some(("a: 1\n", "body"))
        );
        assert_eq!(
            split_frontmatter("---\r\na: 1\r\n---\r\nbody"),
            Some(("a: 1\r\n", "body"))
        );
        assert_eq!(split_frontmatter("---\n---\nbody"), Some(("", "body")));
        assert_eq!(
            split_frontmatter("\u{feff}---\na: 1\n---\n"),
            Some(("a: 1\n", ""))
        );
    }

    #[test]
    fn split_frontmatter_rejects_incomplete_or_lookalike_delimiters() {
        assert_eq!(split_frontmatter("# no frontmatter"), None);
        assert_eq!(split_frontmatter("---\na: 1\nnever closed"), None);
        assert_eq!(split_frontmatter("---\na: 1\n----\n---text\n"), None);
        assert_eq!(split_frontmatter(" ---\na: 1\n---\n"), None);
    }

    // ---- filenames ----

    #[test]
    fn sanitize_filename_cases() {
        assert_eq!(sanitize_filename("SQLite WAL  Mode"), "sqlite_wal_mode");
        assert_eq!(sanitize_filename("../etc/passwd.md"), "etcpasswdmd");
        assert_eq!(sanitize_filename("  __ "), "untitled_note");
        assert_eq!(sanitize_filename(&"a".repeat(80)).len(), 50);
    }
}
