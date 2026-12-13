//! The staging area: where processed notes are written for human review
//! before they go into the KB.
//!
//! [`Stage`] owns the stage folder and the new-terms queue file. It also keeps
//! an index of which source documents are already staged, so re-running a
//! batch does not produce `foo_2.md`, `foo_3.md`... duplicates.

use crate::mention::MentionText;
use crate::vocab::{CandidateStyle, CompiledVocab, Guard};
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

/// The `new_terms` block of replies from older schemas, where the model had
/// to sort out unknown terms itself. Only parsed, never written: its terms are
/// merged into the main lists and classified like any other value (see
/// [`Stage::ingest`]). Kept so old saved replies still work with `ingest`.
#[derive(Debug, Deserialize, Default, Clone)]
pub struct NewTerms {
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub topics: Vec<String>,
    #[serde(default)]
    pub technologies: Vec<String>,
}

/// Terms the vocabulary does not know yet, per field: the input for the
/// periodic vocabulary review. Written to the note's `candidates:` and to the
/// review queue.
///
/// Empty fields are left out of the note (`skip_serializing_if`), so a note
/// shows only what was actually found. The queue serializes all four fields
/// through [`Candidates::queue_json`], so every queue line has the same shape.
///
/// Also deserialized: the tag audit reads queue lines back (missing fields
/// default to empty).
#[derive(Debug, Serialize, Deserialize, Default, Clone, PartialEq, Eq)]
pub struct Candidates {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub topics: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub technologies: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub languages: Vec<String>,
}

impl Candidates {
    pub fn is_empty(&self) -> bool {
        self.tags.is_empty()
            && self.topics.is_empty()
            && self.technologies.is_empty()
            && self.languages.is_empty()
    }

    /// Remove every candidate the vocabulary knows in any field (see
    /// [`CompiledVocab::knows`]).
    pub fn drop_known(&mut self, vocab: &CompiledVocab) {
        for field in [
            &mut self.tags,
            &mut self.topics,
            &mut self.technologies,
            &mut self.languages,
        ] {
            field.retain(|term| !vocab.knows(term));
        }
    }

    /// All four fields, empty ones included, for the fixed-shape queue line.
    fn queue_json(&self) -> serde_json::Value {
        serde_json::json!({
            "tags": self.tags,
            "topics": self.topics,
            "technologies": self.technologies,
            "languages": self.languages,
        })
    }
}

/// Most candidates kept per field. The main fields have their own, smaller
/// caps (5/3/6/3, matching the schema); candidates get more room because they
/// are for review, but still a cap, so one chatty reply can't flood the queue.
const MAX_CANDIDATES: usize = 8;

/// The JSON object the LLM returns (shape defined by `schema.yaml`).
#[derive(Debug, Deserialize)]
struct LlmResponse {
    r#type: DocType,
    title: String,
    description: String,
    #[serde(default)]
    tags: Vec<String>,
    #[serde(default)]
    topics: Vec<String>,
    #[serde(default)]
    technologies: Vec<String>,
    #[serde(default)]
    languages: Vec<String>,
    filename: String,
    /// Only in replies from older schemas; see [`NewTerms`].
    #[serde(default)]
    new_terms: NewTerms,
}

impl LlmResponse {
    /// Parse the model's reply. Tolerates a Markdown code fence around the
    /// JSON (```` ```json ... ``` ````): some models add one when constrained
    /// decoding is off, e.g. when the JSON is pasted into `ingest` by hand.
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
/// here is the order in the file.
#[derive(Debug, Serialize)]
struct Frontmatter {
    r#type: DocType,
    title: String,
    description: String,
    timestamp: String,
    generated: &'static str,
    /// Fingerprint of the exact source text this note was produced from (see
    /// [`source_hash`]). [`Stage::open`] reads it back to detect sources
    /// that are already staged.
    source_hash: String,
    tags: Vec<String>,
    topics: Vec<String>,
    technologies: Vec<String>,
    languages: Vec<String>,
    /// Unknown terms awaiting vocabulary review. Left out when empty.
    #[serde(skip_serializing_if = "Candidates::is_empty")]
    candidates: Candidates,
}

/// The only frontmatter field `Stage::open` needs from existing notes. Every
/// other key is ignored, so hand-edited notes still parse.
#[derive(Debug, Deserialize)]
struct StagedHeader {
    #[serde(default)]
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

        // The model described the document freely; here the code decides
        // what is known (canonical name, main field) and what is a candidate
        // (note's `candidates:` + review queue). Old replies may still carry
        // a `new_terms` block: its terms simply join the lists.
        //
        // Technologies must be mentioned in the document (whole word, URLs
        // ignored); languages must be mentioned if known, and have a code
        // block if unknown. That drops invented values. Tags and topics are
        // abstract and not checked. See `Guard`.
        let mentions = MentionText::new(original_md);
        let joined = |main: &[String], legacy: &[String]| -> Vec<String> {
            main.iter().chain(legacy).cloned().collect()
        };
        let tags = vocab.tags.classify(
            &joined(&parsed.tags, &parsed.new_terms.tags),
            5,
            MAX_CANDIDATES,
            CandidateStyle::Kebab,
            Guard::Off,
        );
        let topics = vocab.topics.classify(
            &joined(&parsed.topics, &parsed.new_terms.topics),
            3,
            MAX_CANDIDATES,
            CandidateStyle::Kebab,
            Guard::Off,
        );
        let technologies = vocab.technologies.classify(
            &joined(&parsed.technologies, &parsed.new_terms.technologies),
            6,
            MAX_CANDIDATES,
            CandidateStyle::AsIs,
            Guard::Mentioned(&mentions),
        );
        let languages = vocab.languages.classify(
            &parsed.languages,
            3,
            MAX_CANDIDATES,
            CandidateStyle::Lower,
            Guard::CodeLanguage(&mentions),
        );
        let mut candidates = Candidates {
            tags: tags.candidates,
            topics: topics.candidates,
            technologies: technologies.candidates,
            languages: languages.candidates,
        };
        // `classify` checks each field against its own vocab; a term known in
        // another field is not new either.
        candidates.drop_known(vocab);

        let hash = source_hash(original_md);
        let fm = Frontmatter {
            r#type: parsed.r#type,
            title: parsed.title.trim().into(),
            description: parsed.description.trim().into(),
            timestamp: Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
            generated: "agent",
            source_hash: hash.clone(),
            tags: tags.known,
            topics: topics.known,
            technologies: technologies.known,
            languages: languages.known,
            candidates,
        };

        // Any frontmatter the source already had is replaced by ours, not
        // merged: the generated metadata is authoritative for staged notes.
        let body = match split_frontmatter(original_md) {
            Some((_, body)) => body.trim_start_matches(['\r', '\n']),
            None => original_md,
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
                timestamp: &fm.timestamp,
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
    ///  "candidates":{"tags":[…],"topics":[…],"technologies":[…],"languages":[…]}}
    /// ```
    ///
    /// `title` and `description` tell the reviewing LLM what the document was
    /// about, even after the note was moved or deleted.
    ///
    /// Lines written by older versions (`source_doc` + `new_terms`) stay in
    /// the file; readers should accept both shapes.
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
            "candidates": q.candidates.queue_json(),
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
    candidates: &'a Candidates,
}

/// `<dir>/<stem>.md`, or `<stem>_2.md`, `<stem>_3.md`... if taken.
///
/// Never overwrites: used for staged notes and for request dumps, which can
/// share a name (two notes with the same proposed filename, two requests in
/// the same second).
pub fn unique_md_path(dir: &Path, stem: &str) -> PathBuf {
    let mut candidate = dir.join(format!("{}.md", stem));
    let mut counter = 2usize;
    while candidate.exists() {
        candidate = dir.join(format!("{}_{}.md", stem, counter));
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
    use serde_json::Value;

    fn vocab() -> CompiledVocab {
        let v: VocabFile = serde_yaml::from_str(
            r#"
topics:
  - canonical: embedded-databases
    aliases: [sqlite-storage]
technologies:
  - canonical: SQLite
    aliases: [sqlite3]
tags:
  - canonical: version-control
    aliases: [github]
languages:
  - canonical: rust
    aliases: [cargo]
"#,
        )
        .unwrap();
        v.compile()
    }

    /// Minimal valid LLM reply with the given filename and no new terms.
    fn reply(filename: &str) -> String {
        format!(
            r#"{{"type":"Note","title":"T","description":"D","tags":[],"topics":[],
                "technologies":[],"languages":[],"filename":"{filename}",
                "new_terms":{{"tags":[],"topics":[],"technologies":[]}}}}"#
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
            "tags":["version-control","Message Passing"],
            "topics":["Actor Model","embedded-databases"],
            "technologies":["Tokio","SQLite","Kafka"],
            "languages":["Rust","sql"],
            "filename":"actors"}"#;
        // Mentions Tokio and SQLite (not Kafka), has Rust code, no "sql" word.
        let doc = "# Actors\nTokio tasks and an SQLite cache.\n```rust\nfn main() {}\n```\n";

        let out = stage.ingest(response, doc, &vocab()).unwrap();

        let fm = frontmatter(&out);
        assert_eq!(yaml_list(&fm["tags"]), ["version-control"]);
        assert_eq!(yaml_list(&fm["topics"]), ["embedded-databases"]);
        assert_eq!(yaml_list(&fm["technologies"]), ["SQLite"]);
        assert_eq!(yaml_list(&fm["languages"]), ["rust"]);
        let cand = &fm["candidates"];
        assert_eq!(yaml_list(&cand["tags"]), ["message-passing"]);
        assert_eq!(yaml_list(&cand["topics"]), ["actor-model"]);
        assert_eq!(yaml_list(&cand["technologies"]), ["Tokio"]);
        // Empty fields are left out of the note.
        assert!(cand.get("languages").is_none(), "{cand:?}");

        let lines = queue_lines(&tmp);
        assert_eq!(lines.len(), 1);
        let line = &lines[0];
        assert_eq!(line["source_hash"], source_hash(doc));
        assert_eq!(line["note"], "actors.md");
        // What the document is about, for the vocabulary review.
        assert_eq!(line["title"], "Actors");
        assert_eq!(line["description"], "D");
        assert_eq!(
            line["candidates"]["topics"],
            serde_json::json!(["actor-model"])
        );
        assert_eq!(
            line["candidates"]["technologies"],
            serde_json::json!(["Tokio"])
        );
        // The queue line always has all four arrays, empty ones too.
        assert_eq!(line["candidates"]["languages"], serde_json::json!([]));
        // No paths, no legacy keys.
        assert!(line.get("source_doc").is_none());
        assert!(line.get("new_terms").is_none());
    }

    #[test]
    fn term_known_in_another_field_is_never_a_candidate() {
        // Real run: topic `concurrency` (a known tag), technology `rust` (a
        // known language), tag `sqlite3` (alias of the technology SQLite).
        let tmp = TempDir::new("crossfield");
        let mut stage = open(&tmp);
        let response = r#"{"type":"Note","title":"T","description":"D",
            "tags":["sqlite3","Embedded Databases","wal"],
            "topics":["GitHub","wal"],
            "technologies":["Rust","Tokio"],
            "languages":[],"filename":"cross"}"#;
        let doc = "Rust with Tokio and sqlite3 on GitHub.";

        let out = stage.ingest(response, doc, &vocab()).unwrap();

        let fm = frontmatter(&out);
        let cand = &fm["candidates"];
        assert_eq!(yaml_list(&cand["tags"]), ["wal"]);
        assert_eq!(yaml_list(&cand["topics"]), ["wal"]);
        assert_eq!(yaml_list(&cand["technologies"]), ["Tokio"]);
    }

    #[test]
    fn note_without_candidates_has_no_key_and_no_queue_line() {
        let tmp = TempDir::new("nocand");
        let mut stage = open(&tmp);
        let response = r#"{"type":"Note","title":"T","description":"D",
            "tags":["github"],"topics":[],"technologies":["sqlite3"],
            "languages":[],"filename":"plain"}"#;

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
            "tags":["brand-new"],"topics":[],"technologies":[],
            "languages":[],"filename":"doc"}"#;
        let without = r#"{"type":"Note","title":"T","description":"D",
            "tags":["github"],"topics":[],"technologies":[],
            "languages":[],"filename":"doc"}"#;
        stage.ingest(with, "body", &vocab()).unwrap();
        stage.ingest(without, "body", &vocab()).unwrap();

        let lines = queue_lines(&tmp);
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[1]["source_hash"], source_hash("body"));
        assert_eq!(lines[1]["candidates"]["tags"], serde_json::json!([]));
    }

    #[test]
    fn legacy_new_terms_reply_still_parses_and_feeds_candidates() {
        let tmp = TempDir::new("legacy");
        let mut stage = open(&tmp);
        let response = r#"{"type":"Note","title":"T","description":"D",
            "tags":[],"topics":["sqlite-storage"],"technologies":[],"languages":[],
            "filename":"legacy",
            "new_terms":{"tags":[],"topics":["backup-strategies"],"technologies":[]}}"#;

        let out = stage.ingest(response, "body", &vocab()).unwrap();

        let fm = frontmatter(&out);
        assert_eq!(yaml_list(&fm["topics"]), ["embedded-databases"]);
        assert_eq!(
            yaml_list(&fm["candidates"]["topics"]),
            ["backup-strategies"]
        );
    }

    #[test]
    fn queue_note_name_is_actual_suffixed_file() {
        let tmp = TempDir::new("collide");
        let mut stage = open(&tmp);
        let with_new_tag = r#"{"type":"Note","title":"T","description":"D","tags":["x-new"],
            "topics":[],"technologies":[],"languages":[],"filename":"same"}"#;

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
        let doc = "---\ntitle: old\n---\n\n# Body\n";
        let out = open(&tmp).ingest(&reply("b"), doc, &vocab()).unwrap();
        let note = fs::read_to_string(out).unwrap();
        assert!(!note.contains("title: old"), "{note}");
        assert!(note.ends_with("---\n\n# Body\n"), "{note}");
        assert!(note.contains(&format!("source_hash: {}", source_hash(doc))));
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
