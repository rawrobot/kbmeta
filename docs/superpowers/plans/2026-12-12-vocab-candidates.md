# Vocabulary Candidates Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** The LLM answers freely. The code sorts every tag, topic, technology and
language into either known (canonical name) or a candidate. Candidates are kept in
the note's `candidates:` field and in the queue, keyed by `source_hash`.

**Architecture:**
- A new `MentionText` type (in `src/mention.rs`) does whole-word, case-insensitive
  matching on a document with its URLs removed.
- `VocabIndex::classify` replaces `filter_new_terms`.
- `Stage::ingest` builds a `Candidates` value, writes it into the frontmatter and
  appends one queue line per note.
- The schema loses its enums and `new_terms`. The prompt stops saying "ONLY
  vocabulary".

**Tech Stack:** Rust 2024, serde/serde_yaml/serde_json, no new dependencies.

**Spec:** `docs/superpowers/specs/2026-12-12-vocab-candidates-design.md`

## Global Constraints

- Main-field caps stay: tags 5, topics 3, technologies 6, languages 3. Candidates are capped at 8 per field.
- Spelling of candidates:
  - tags and topics: lowercase-kebab.
  - languages: lowercase.
  - technologies: the first spelling seen.
- All matching and dedupe is case-insensitive.
- Word characters are alphanumerics plus `+` and `#`. `-`, `.` and `/` count as boundaries.
- URLs are removed before matching: from `http://` or `https://` up to the next
  whitespace, `)`, `]` or `>`.
- Only languages and technologies are guarded (they must be mentioned). Tags and topics are not guarded.
- The queue line is
  `{"timestamp","source_hash","note","candidates":{"tags","topics","technologies","languages"}}`.
  It is written only when there are candidates. It contains no path.
- `candidates:` in the frontmatter lists only non-empty fields, and is left out completely when there are none.
- Old replies with `new_terms` still parse, and their terms join classification.
- OOP style: behavior goes in methods on types. Write detailed doc comments explaining *why*.
- No commits without the user's OK. Each task ends with `cargo fmt && cargo clippy --all-targets && cargo test` green.

## Review Focus

1. A language that appears only as a code-fence info string (```` ```erlang ````) counts as mentioned. Test in Task 1.
2. A term that appears only inside a URL (`github.com/...`) is **not** mentioned. Test in Task 1.
3. A known term the model spells differently (`TOKIO`, an alias, `SQLite (sqlite3)`) goes to the main field, never to candidates. Test in Task 2.
4. A blank or whitespace-only value is ignored, never turned into an empty candidate `""`. Test in Task 2.
5. A note with no candidates has no `candidates:` key and gets no queue line. Test in Task 3.

---

### Task 1: Whole-word mention matching

**Files:**
- Create: `src/mention.rs` (and `mod mention;` in `src/main.rs`)
- Modify: `src/vocab.rs`: `VocabEntry::mentioned_in` and `VocabFile::compact_prompt`

**Interfaces:**
- Produces:
  - `pub struct MentionText` with `pub fn new(document: &str) -> Self`. It stores
    the lowercased document with URLs removed.
  - `pub fn contains_word(&self, term: &str) -> bool`: trims and lowercases `term`.
    An empty term gives false. It is true if any occurrence has a non-word
    character (or the start or end of the text) on both sides.
  - `VocabEntry::mentioned_in(&self, text: &MentionText) -> bool`, which replaces
    the `&str` version.

- [ ] **Step 1: Write failing tests in `src/mention.rs`**

```rust
#[test] fn whole_words_only() {
    let t = MentionText::new("We use Git daily. Shared state and crash.");
    assert!(t.contains_word("git"));
    assert!(t.contains_word("GIT"));
    assert!(!t.contains_word("sh"));          // not inside "shared"/"crash"
}
#[test] fn urls_are_ignored() {
    let t = MentionText::new("see https://github.com/x/git-tool) and [link](http://sqlite.org)");
    assert!(!t.contains_word("github"));
    assert!(!t.contains_word("git"));
    assert!(!t.contains_word("sqlite"));
}
#[test] fn fence_info_string_counts_as_mention() {
    assert!(MentionText::new("```erlang\nx\n```").contains_word("erlang"));
}
#[test] fn plus_and_hash_are_word_chars_dash_slash_dot_are_not() {
    let t = MentionText::new("C++ and C# with tokio-rs, Erlang/OTP, serde.json");
    assert!(t.contains_word("c++"));
    assert!(t.contains_word("c#"));
    assert!(!t.contains_word("c"));
    assert!(t.contains_word("tokio"));
    assert!(t.contains_word("otp"));
    assert!(t.contains_word("erlang/otp"));   // multi-token phrase
    assert!(t.contains_word("serde"));
}
#[test] fn unicode_and_empty() {
    let t = MentionText::new("Über Zürich");
    assert!(t.contains_word("zürich"));
    assert!(!t.contains_word("  "));
}
```

Also update `vocab.rs` test `mentioned_in_checks_canonical_and_aliases` to pass
`&MentionText::new(...)`, and add:

```rust
#[test] fn mentioned_in_uses_word_boundaries() {
    let e = entry("version-control", &["git"]);
    assert!(!e.mentioned_in(&MentionText::new("https://github.com/a/b")));
    assert!(e.mentioned_in(&MentionText::new("commit with git")));
}
```

- [ ] **Step 2: Run `cargo test mention`. Expected: compile FAIL (no `MentionText`).**

- [ ] **Step 3: Implement `MentionText`, switch `VocabEntry::mentioned_in`, and make `compact_prompt` build one `MentionText` from `md`.**
  - Lowercase both the text and the term with `str::to_lowercase`, and do all
    slicing in the lowered string, so byte offsets stay consistent.
  - Use `match_indices` and check the char before and the char after each match.

- [ ] **Step 4: Run `cargo fmt && cargo clippy --all-targets && cargo test`. Expected: all green.**

---

### Task 2: `VocabIndex::classify`

**Files:**
- Modify: `src/vocab.rs`. Add `CandidateStyle`, `Classified` and `VocabIndex::classify`; remove `filter_new_terms` and its tests.

**Interfaces:**
- Consumes: `MentionText::contains_word` (Task 1).
- Produces:
  - `pub enum CandidateStyle { Kebab, Lower, AsIs }` with
    `fn apply(self, s: &str) -> String`. Kebab means: lowercase, runs of
    whitespace or `_` become `-`, repeated `-` collapse, and leading or trailing `-` are trimmed.
  - `pub struct Classified { pub known: Vec<String>, pub candidates: Vec<String> }`.
  - `pub fn classify(&self, items: &[String], max_known: usize, max_candidates: usize, style: CandidateStyle, guard: Option<&MentionText>) -> Classified`. For each item, in order:
    1. Skip it if it is empty after trimming.
    2. Look it up with `resolve`. Known: when a guard is given, keep the item only
       if some spelling (canonical name or alias) of that canonical is a whole
       word in the guard text. Then push the canonical name to `known`, with
       case-insensitive dedupe, up to `max_known`.
    3. Unknown: apply the style. When a guard is given, keep the item only if
       the value as written is a whole word in the guard text. Then push it to
       `candidates`, with case-insensitive dedupe, up to `max_candidates`.
  - The guard check needs every spelling of a canonical. Add a
    `spellings: HashMap<String, Vec<String>>` (canonical lowercased → its
    spellings) to `VocabIndex`, filled in `from_entries`.

- [ ] **Step 1: Write failing tests (replacing the `filter_new_terms` tests)**

```rust
#[test] fn known_variants_go_to_known_never_candidates() {
    let c = index().classify(&strings(&["SQLITE", "sqlite3", "SQLite (sqlite3)", "Tokio"]), 6, 8, CandidateStyle::AsIs, None);
    assert_eq!(c.known, strings(&["SQLite"]));
    assert_eq!(c.candidates, strings(&["Tokio"]));
}
#[test] fn blank_values_are_ignored() {
    let c = index().classify(&strings(&["", "  ", "Nix"]), 6, 8, CandidateStyle::AsIs, None);
    assert!(c.known.is_empty());
    assert_eq!(c.candidates, strings(&["Nix"]));
}
#[test] fn candidates_are_styled_deduped_and_capped() {
    let c = VocabIndex::default().classify(
        &strings(&["Actor Model", "actor-model", "Fault_Tolerance", "a", "b"]), 3, 3, CandidateStyle::Kebab, None);
    assert_eq!(c.candidates, strings(&["actor-model", "fault-tolerance", "a"]));
}
#[test] fn technologies_keep_first_spelling() {
    let c = VocabIndex::default().classify(&strings(&["Tokio", "tokio"]), 6, 8, CandidateStyle::AsIs, None);
    assert_eq!(c.candidates, strings(&["Tokio"]));
}
#[test] fn guard_drops_unmentioned_known_and_unknown() {
    let langs = VocabIndex::from_entries(&[entry("rust", &["rs"]), entry("bash", &["sh"]), entry("sql", &["sqlite"])]);
    let doc = MentionText::new("```rust\nfn main(){}\n```\nShared state. Erlang too.");
    let c = langs.classify(&strings(&["Rust", "bash", "sql", "Erlang", "haskell"]), 3, 8, CandidateStyle::Lower, Some(&doc));
    assert_eq!(c.known, strings(&["rust"]));
    assert_eq!(c.candidates, strings(&["erlang"]));
}
#[test] fn guard_accepts_known_via_alias() {
    let langs = VocabIndex::from_entries(&[entry("rust", &["cargo"])]);
    let c = langs.classify(&strings(&["rust"]), 3, 8, CandidateStyle::Lower, Some(&MentionText::new("run cargo build")));
    assert_eq!(c.known, strings(&["rust"]));
}
```

Keep the `normalize_list` and `resolve` tests. `normalize_list` stays: `audit` and older callers may use it. Remove it only if clippy reports it as dead code after Task 3.

- [ ] **Step 2: Run `cargo test vocab`. Expected: compile FAIL.**
- [ ] **Step 3: Implement as described in Interfaces.**
- [ ] **Step 4: Run `cargo fmt && cargo clippy --all-targets && cargo test`. Expected: green.** (`stage.rs` still calls `filter_new_terms` until Task 3. Do Tasks 2 and 3 back to back, or keep `filter_new_terms` until Task 3 removes its last caller.)

---

### Task 3: Candidates in the note and the queue

**Files:**
- Modify: `src/stage.rs`: `Candidates`, `LlmResponse`, `Frontmatter`, `Stage::ingest`, `append_new_terms`, and the tests.

**Interfaces:**
- Consumes: `VocabIndex::classify`, `CandidateStyle`, `MentionText` (Tasks 1–2).
- Produces:
  - `pub struct Candidates { tags, topics, technologies, languages: Vec<String> }`
    (Serialize). Each field has `#[serde(skip_serializing_if = "Vec::is_empty")]`
    and the type has `fn is_empty(&self) -> bool`.
  - `NewTerms` stays as a Deserialize-only type for old replies (tags, topics,
    technologies), with a doc comment saying so.
  - `Frontmatter.candidates: Candidates` goes after `languages`, with
    `#[serde(skip_serializing_if = "Candidates::is_empty")]`.
  - The queue method becomes
    `fn append_candidates(&self, timestamp: &str, source_hash: &str, note: &str, candidates: &Candidates) -> Result<()>`.
    `note` is the file name **with** `.md`. The JSON always contains all four
    candidate arrays (empty ones too), so the line has a fixed shape for readers.
- In `ingest`, build one `MentionText::new(original_md)`, then classify each field:
  - tags: (5, 8, Kebab, no guard)
  - topics: (3, 8, Kebab, no guard)
  - technologies: (6, 8, AsIs, guard)
  - languages: (3, 8, Lower, guard)

  The input for each field is `parsed.<field>` followed by
  `parsed.new_terms.<field>` (languages have no legacy list). The `known` lists
  fill the main fields.

- [ ] **Step 1: Write failing tests (replace `ingest_queues_new_topics_and_terms_missing_from_main_arrays` and `queue_entry_references_suffixed_file_on_name_collision`)**

```rust
#[test] fn unknown_terms_become_candidates_in_note_and_queue() {
    // reply: topics ["Actor Model"], technologies ["Tokio","SQLite"], languages ["rust","sql"], tags ["concurrency"]
    // doc mentions "Tokio", "SQLite", has ```rust fence, no "sql" word
    // assert note frontmatter: technologies [SQLite], languages [rust],
    //   candidates: {topics: [actor-model], technologies: [Tokio]}  (no tags/languages keys)
    // assert queue line JSON: source_hash == note's source_hash, note == "<file>.md",
    //   candidates.languages == [], no "source_doc"/"new_terms" keys
}
#[test] fn note_without_candidates_has_no_key_and_no_queue_line() {
    // all values known and mentioned: frontmatter text lacks "candidates:", queue file absent
}
#[test] fn legacy_new_terms_reply_still_parses_and_feeds_candidates() {
    // reply with "new_terms":{"topics":["backup-strategies"],"tags":[],"technologies":[]}
    // assert candidates.topics == ["backup-strategies"]
}
#[test] fn queue_note_name_is_actual_suffixed_file() {
    // ingest twice with same filename: second queue line note == "<stem>_2.md"
}
```

Write these as real tests, using the existing test helpers in `stage.rs`
(`TempDir`, the reply-JSON pattern). Each assertion in the comments above becomes an `assert_eq!`/`assert!`.

- [ ] **Step 2: Run `cargo test stage`. Expected: FAIL.**
- [ ] **Step 3: Implement as described in Interfaces. Remove `filter_new_terms` if it is still there.**
- [ ] **Step 4: Run `cargo fmt && cargo clippy --all-targets && cargo test`. Expected: green.**

---

### Task 4: Schema, prompt, real run

**Files:**
- Modify: `schema.yaml`, `prompt.md`, and the `src/vocab.rs` `fill_schema` tests.

**Interfaces:**
- Consumes: everything above. `fill_schema` code does not change: it already
  skips fields without `items.enum`.

- [ ] **Step 1: Update the tests.**
  - `fill_schema_puts_canonicals_into_enums` uses an inline template that still
    has an enum, so `fill_enum` stays covered.
  - Add `shipped_schema_has_no_enums_and_no_new_terms`: after `fill_schema(template())`,
    - `/properties/topics/items/enum` is None,
    - `/properties/languages/items/enum` is None,
    - `/properties/new_terms` is None,
    - `required` does not contain `"new_terms"`.
  - Drop the `new_terms` assertion from the empty-category test, or move that
    test onto the inline template.
- [ ] **Step 2: Run `cargo test vocab`. Expected: FAIL (the schema still has enums).**
- [ ] **Step 3: Edit `schema.yaml`: remove both `enum: []`, the `new_terms` property and `new_terms` in `required`.** Edit `prompt.md`:
  - Remove "and controlled vocabulary" from the first rule.
  - The topics rule becomes "Max 3 primary subjects (short kebab-case); use the vocabulary spelling when one fits".
  - The tags rule becomes "Max 5 search concepts in lowercase-kebab-case; use the vocabulary spelling when one fits".
  - The technologies rule keeps "official casing", and adds "only tools named in the document".
  - The languages rule stays.
  - Remove the `new_terms` rule.
  - Add one line: "Describe what the document is about. Terms outside the vocabulary are welcome."
- [ ] **Step 4: Run `cargo fmt && cargo clippy --all-targets && cargo test`. Expected: green.**
- [ ] **Step 5: Real run.** `cargo build --release`, then run on the actor article and on `raw/sqlite_wal_test.md`. Output goes to the scratchpad; do not use `./stage`:
  `./target/release/kbmeta-light run --input <dir> --stage-dir <scratch>/stage3 --new-terms-queue <scratch>/stage3/new_terms.jsonl --endpoint http://127.0.0.1:1234 --model default --no-think --timeout 0`
  Expected:
  - The actor note has no `sql`, `bash`, `version-control` or `embedded-databases`.
  - Its `candidates:` lists terms like actor-model, Tokio, erlang.
  - Each queue line has `source_hash` and `note`.
  - Report time and frontmatter to the user.
- [ ] **Step 6: Ask the user to approve one commit** covering spec, plan and code ("classify vocab terms in code; collect unknown ones as candidates").
