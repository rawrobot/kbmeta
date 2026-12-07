# Vocabulary Search Aliases Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Approved synonym groups stored in SQLite, edited through YAML
(`vocabulary dump | diff | import`), and used by `kbmeta search`, which also
gains `+`/`-` term syntax.

**Architecture:** New pure module `src/vocabulary_groups.rs` holds the YAML
model, validation and diff (no I/O). `src/database/concepts.rs` reads/writes
groups in SQLite. `src/command/vocabulary.rs` wires dump/diff/import and the
post-import snapshot. `src/query/search.rs` parses text with the shared
`SignedFilterParser`, loads an in-memory alias map, and applies
required/excluded/bare semantics after scoring.

**Tech Stack:** Rust 2024, rusqlite 0.32, clap 4 derive, `okf::yaml`
(parse + emit; already a dependency), tempfile for tests.

**Spec:** `doc/specs/2026-12-07-vocabulary-search-aliases-design.md` — read
it before any task. Section numbers below refer to it.

## Global Constraints

- No new crates. YAML via `okf::yaml::Value` (`Value::parse`, `to_yaml_string`).
- Do not touch `src/vocabulary.rs`, `cook`, `query`, `.kb/vocab/{tags,topics,technologies,doc-types}.yaml`, prompts.
- Namespaces: SQL `tag|topic|technology|language`; YAML keys `tags|topics|technologies|languages`.
- Case folding everywhere: `str::to_lowercase` (same as `search::tokenize` / `kb_lower`).
- YAML `version` must be `1`.
- Snapshot path `.kb/vocab/search-aliases.yaml`, previous `.kb/vocab/search-aliases.prev.yaml` (relative to `--root`).
- Factors: exact 1.0, alias 0.9 (new `ALIAS_FACTOR`), prefix 0.7, substring 0.4.
- Search text without signs and with no groups imported: identical results and scores to today.
- Run tests with `rtk test cargo test`; every task ends green on the full suite.
- Commits: conventional prefix (`feat:`, `test:`, `refactor:`, `docs:`), no `Co-Authored-By` trailer; show the message to the user and wait for OK before committing.

## Review Focus

1. YAML scalars that parse as non-strings (`1.0`, `true`, `3d`, `c++`) must be accepted as terms and round-trip unchanged through dump → import → dump — test in Task 1.
2. Importing the snapshot file itself (`import .kb/vocab/search-aliases.yaml`) must not lose data when the file is renamed to `.prev` — test in Task 5.
3. Search text with punctuation-only or sign-only terms (`"-"`, `"git,+"`, `","`) must not error and must behave as today — test in Task 6.
4. An alias that is also a substring of unrelated values (`scm` inside `scmd`) must not add alias-factor hits — aliases are whole-value equality only — test in Task 7.
5. A dev DB created by the uncommitted Phase 2 code (old `concepts` without `canonical_key`, plus `concept_values`) must open without error — test in Task 2.

---

### Task 1: Group document model, YAML parse/emit, validation

**Files:**
- Create: `src/vocabulary_groups.rs`
- Modify: `src/main.rs` (add `mod vocabulary_groups;`)

**Interfaces:**
- Produces:
  ```rust
  pub enum Namespace { Tag, Topic, Technology, Language }
  impl Namespace {
      pub const ALL: [Namespace; 4];               // order: Tag, Topic, Technology, Language
      pub fn sql(self) -> &'static str;            // "tag" ...
      pub fn yaml_key(self) -> &'static str;       // "tags" ...
      pub fn table(self) -> &'static str;          // "tags","topics","technologies","languages"
  }
  pub struct Group { pub canonical: String, pub aliases: Vec<String> }
  pub struct NamespaceGroups { pub groups: Vec<Group>, pub no_aliases: Vec<String> }
  pub struct GroupDocument { /* one NamespaceGroups per Namespace */ }
  impl GroupDocument {
      pub fn get(&self, ns: Namespace) -> &NamespaceGroups;
      pub fn get_mut(&mut self, ns: Namespace) -> &mut NamespaceGroups;
      pub fn parse(text: &str) -> Result<GroupDocument, Vec<ValidationError>>; // parse + validate
      pub fn to_yaml(&self) -> String;            // sorted, all 4 namespaces, version: 1
      pub fn normalize(&mut self);                 // sort groups by canonical (binary), aliases and no_aliases sorted
  }
  pub struct ValidationError { pub namespace: Option<Namespace>, pub term: Option<String>, pub message: String }
  impl Display for ValidationError  // "<namespace>: <term>: <message>" (omit missing parts)
  pub fn term_key(term: &str) -> String;           // to_lowercase
  ```

- [ ] **Step 1: Write failing tests** in `src/vocabulary_groups.rs` `mod tests`:
  - `parses_spec_example` — section 6 example parses; `technologies` has groups `Git` (aliases `["git scm"]`) and `GitHub`; `tags` empty.
  - `missing_namespaces_are_empty` — `"version: 1\n"` parses to 4 empty namespaces.
  - `emit_roundtrip_is_stable` — `parse(to_yaml(d)) == d` and `to_yaml` twice is byte-identical; output contains all four keys and `version: 1`.
  - `non_string_scalars_are_terms` — `no_aliases: [1.0, true, c++]` and canonical `3d` parse to strings `"1.0"`, `"true"`, `"c++"`, `"3d"` and re-emit so they re-parse identically.
  - One test per rule in section 6 (rules 1–9), each asserting `parse` returns `Err` containing an error whose `message` names the rule: `rejects_bad_version`, `rejects_unknown_namespace`, `rejects_unknown_group_key`, `rejects_whitespace_term`, `rejects_empty_term`, `rejects_case_duplicate_canonical` (`Git` + `git`), `rejects_alias_owned_by_other_group`, `rejects_alias_equal_to_own_canonical` (`Git` alias `git`), `rejects_duplicate_alias_in_group`, `rejects_duplicate_no_aliases`, `rejects_no_aliases_overlapping_group`.
  - `reports_all_errors` — a document with 3 independent violations returns 3 errors.
  - `same_term_allowed_across_namespaces` — `git` group in tags and technologies is valid.

- [ ] **Step 2: Run** `rtk test cargo test vocabulary_groups` — expected: compile failure / FAIL.

- [ ] **Step 3: Implement.** Walk `okf::yaml::Value` by hand (as `src/vocabulary.rs::load_one` does). Read scalar terms with `Value::as_display_string()` so numbers/bools become their source text; reject mappings/sequences where a term is expected. For emit, build a `Value::Mapping` (key order: `version`, `tags`, `topics`, `technologies`, `languages`; per namespace `groups`, `no_aliases`; per group `aliases`) from a normalized copy and call `to_yaml_string()`. Empty `groups`/`no_aliases` must re-parse as empty: if the `okf::yaml` parser does not accept the emitter's `{}`/`[]`, omit empty keys instead (`parse` treats missing as empty). `emit_roundtrip_is_stable` decides which.

- [ ] **Step 4: Run** `rtk test cargo test` — expected: all pass.

- [ ] **Step 5: Commit** `feat(vocabulary): add YAML group document model and validation`

---

### Task 2: Concept tables schema and SQLite store

**Files:**
- Modify: `src/database/schema.rs` (section 8 DDL + migration)
- Create: `src/database/concepts.rs`; Modify: `src/database/mod.rs`
- Test: `src/database/concepts.rs` `mod tests`, `src/database/rebuild.rs` tests

**Interfaces:**
- Consumes: Task 1 `GroupDocument`, `Namespace`, `Group`, `term_key`.
- Produces:
  ```rust
  pub fn read_groups(conn: &Connection) -> Result<GroupDocument>;   // no_aliases empty, normalized
  pub fn replace_groups(tx: &Transaction, doc: &GroupDocument) -> Result<()>; // delete all, insert all
  pub fn has_groups(conn: &Connection) -> Result<bool>;
  ```

- [ ] **Step 1: Write failing tests:**
  - `replace_then_read_roundtrip` — replace with a doc (Git: [git scm]; topic version-control: [source control, scm]) then `read_groups` equals the normalized doc minus `no_aliases`.
  - `replace_removes_missing_groups` — second replace without `GitHub` leaves no `GitHub` row and no orphan aliases.
  - `alias_keys_are_lowercase` — `SELECT alias_key FROM concept_aliases` returns `"git scm"` for alias `Git SCM`.
  - `migrates_phase2_tables` — create old DDL (`concepts` without `canonical_key`, `concept_values`) in an in-memory DB, insert a row, run `ensure_schema`; succeeds, `concept_values` gone, `concepts` has `canonical_key`.
  - In `rebuild.rs` tests: `rebuild_keeps_concept_tables` — after `replace_groups`, a rebuild leaves `read_groups` unchanged.

- [ ] **Step 2: Run** `rtk test cargo test concepts rebuild_keeps` — FAIL.

- [ ] **Step 3: Implement.** DDL exactly as section 8. Migration before the `CREATE`s: `DROP TABLE IF EXISTS concept_values`; if `pragma_table_info('concepts')` has rows but no `canonical_key`, drop `concept_aliases` then `concepts`. `replace_groups` uses prepared statements, `DELETE FROM concept_aliases; DELETE FROM concepts;` then inserts.

- [ ] **Step 4: Run** `rtk test cargo test` — all pass.

- [ ] **Step 5: Commit** `feat(database): store vocabulary groups with case-folded keys`

---

### Task 3: `vocabulary dump` and CLI restructuring

**Files:**
- Modify: `src/cli.rs`, `src/command/mod.rs`, `src/command/vocabulary.rs`
- Test: `src/command/vocabulary.rs` tests, `tests/integration_cli.rs`

**Interfaces:**
- Consumes: Task 1, Task 2 `read_groups`; existing `read_values(conn, table)`.
- Produces:
  ```rust
  // cli.rs
  pub enum VocabularyCommand {
      Dump { #[arg(long)] output: Option<PathBuf> },
      Diff { input: PathBuf },
      Import { input: PathBuf },
  }
  // Command::Vocabulary { format, #[command(subcommand)] command: Option<VocabularyCommand> }
  // command/vocabulary.rs
  pub(crate) fn build_dump(conn: &Connection) -> Result<GroupDocument>; // groups + uncovered indexed values
  pub(crate) fn dump(root: &Path, output: Option<&Path>) -> Result<()>;
  ```
  Remove `VocabularyGroupsCommand`, `export_groups`, `import_groups`, JSON `GroupFile`/`ConceptGroup`, `validate_groups` and their tests. Keep `run` (Phase 1) and `read_values`.

- [ ] **Step 1: Write failing tests:**
  - unit `dump_lists_uncovered_values` — index values tags `["Git","git","rust"]`, no groups → tags `no_aliases == ["Git","rust"]` (case-folded dedupe keeps first in binary order).
  - unit `dump_omits_grouped_values` — group `Git: [git scm]` in technologies, indexed technologies `["Git","git","GitHub"]` → `no_aliases == ["GitHub"]`, group present.
  - unit `dump_keeps_unindexed_groups` — group whose terms are not indexed is still dumped.
  - integration `vocabulary_dump_writes_yaml` — `init`, `index`, `vocabulary dump --output x.yaml` succeeds; file parses with `GroupDocument::parse` semantics (assert it contains `version: 1` and `no_aliases:`); without `--output` stdout equals file content.
  - existing `vocabulary_exports_all_namespaces_including_empty_ones` still passes.

- [ ] **Step 2: Run** `rtk test cargo test vocabulary` — FAIL.

- [ ] **Step 3: Implement** per section 7 "dump". Dispatch in `command/mod.rs`: `None => vocabulary::run(root)`.

- [ ] **Step 4: Run** `rtk test cargo test` — all pass.

- [ ] **Step 5: Commit** `feat(vocabulary): add dump command, drop JSON group commands`

---

### Task 4: `vocabulary diff`

**Files:**
- Modify: `src/vocabulary_groups.rs` (pure diff), `src/command/vocabulary.rs`, `src/command/mod.rs`
- Test: unit in `vocabulary_groups.rs`, integration in `tests/integration_cli.rs`

**Interfaces:**
- Consumes: Tasks 1–3.
- Produces:
  ```rust
  pub enum Change {
      AddedGroup { ns: Namespace, canonical: String },
      RemovedGroup { ns: Namespace, canonical: String },
      RenamedGroup { ns: Namespace, from: String, to: String },     // same key, different display
      AddedAlias { ns: Namespace, canonical: String, alias: String },
      RemovedAlias { ns: Namespace, canonical: String, alias: String },
      RenamedAlias { ns: Namespace, canonical: String, from: String, to: String },
  }
  pub fn diff(current: &GroupDocument, proposed: &GroupDocument) -> Vec<Change>; // ignores no_aliases; order: namespace, canonical key, alias key
  pub fn render_diff(changes: &[Change]) -> String; // "no changes\n" when empty
  pub(crate) fn diff_file(root: &Path, input: &Path) -> Result<()>; // command
  ```
  Line format (one per change): `+ technologies: GitHub`, `- topics: scm`, `~ technologies: Git -> GIT`, `+ technologies: Git: alias git scm`, `- ...: alias ...`, `~ ...: alias A -> B`.

- [ ] **Step 1: Write failing tests:** `diff_empty`, `diff_added_and_removed_group`, `diff_alias_add_remove`, `diff_display_only_change` (`Git`→`GIT`), `diff_canonical_rename_is_remove_plus_add` (`Git`→`Git SCM`), `diff_ignores_no_aliases`; integration `vocabulary_diff_is_read_only` (diff a file with a new group; DB `read_groups` unchanged; stdout has `+ `); `vocabulary_diff_rejects_invalid` (exit non-zero, stderr lists errors).

- [ ] **Step 2: Run** — FAIL.

- [ ] **Step 3: Implement.** Command prints validation errors one per line (Display of `ValidationError`) and fails with `bail!("invalid vocabulary file: N errors")`.

- [ ] **Step 4: Run** `rtk test cargo test` — all pass.

- [ ] **Step 5: Commit** `feat(vocabulary): add diff command`

---

### Task 5: `vocabulary import` with snapshot

**Files:**
- Modify: `src/command/vocabulary.rs`, `src/command/mod.rs`
- Test: `tests/integration_cli.rs`, unit tests in `vocabulary.rs`

**Interfaces:**
- Consumes: Tasks 1–4 (`GroupDocument::parse`, `diff`, `render_diff`, `replace_groups`, `build_dump`).
- Produces: `pub(crate) fn import(root: &Path, input: &Path) -> Result<()>;` and `fn write_snapshot(root: &Path, conn: &Connection) -> Result<(PathBuf, Option<PathBuf>)>`.

- [ ] **Step 1: Write failing tests:**
  - `import_replaces_groups` — import A (Git, GitHub) then B (Git only) → `read_groups` has only Git.
  - `import_invalid_leaves_db_and_snapshot_untouched` — prior import of A, then invalid file → groups still A, snapshot bytes unchanged, no `.prev` created by this run.
  - `import_writes_snapshot_equal_to_dump` — after import, `.kb/vocab/search-aliases.yaml` content == `build_dump(conn).to_yaml()`.
  - `import_rotates_previous_snapshot` — second import moves first snapshot bytes to `.prev`.
  - `import_from_snapshot_path_itself` — edit snapshot to add a group, import it; DB has the group, `.prev` holds the edited file's bytes (it was renamed), new snapshot contains the group.
  - `import_roundtrip_stable` — dump → import → dump is byte-identical.
  - `import_snapshot_failure_warns` — make `.kb/vocab` a regular file; import exits 0, groups imported, stderr contains `warning:`.
  - integration `vocabulary_import_cli` — prints diff to stdout and snapshot paths to stderr.

- [ ] **Step 2: Run** — FAIL.

- [ ] **Step 3: Implement** per section 7 "import" and "Snapshot after import": read + validate, print diff, transaction `replace_groups` + commit, then snapshot (create dir, rename existing to `.prev`, write); snapshot errors → `eprintln!("warning: ...")`, return `Ok(())`. Add `--help` text recommending keeping the snapshot under git.

- [ ] **Step 4: Run** `rtk test cargo test` — all pass.

- [ ] **Step 5: Commit** `feat(vocabulary): add import with snapshot and .prev backup`

---

### Task 6: Signed search text (`+`/`-`, bare OR) without aliases

**Files:**
- Modify: `src/query/search.rs`, `src/cli.rs` (search `text`: `allow_hyphen_values = true`), `src/command/search.rs` only if errors need mapping
- Test: `src/query/search.rs` tests, `tests/integration_cli.rs`

**Interfaces:**
- Consumes: `crate::query::signed_filter::{SignedFilterParser, ParsedSignedFilter}`.
- Produces (internal to `search.rs`, used by Task 7):
  ```rust
  struct Phrase { text: String, words: Vec<String> }      // words = tokenize(text)
  struct ParsedText { required: Vec<Phrase>, excluded: Vec<Phrase>, bare: Vec<Phrase> }
  fn parse_text(text: &str) -> Result<ParsedText>;
  ```
  `search(conn, text, filters, limit)` signature unchanged; it now returns `Err` for only-excluded text and for a `+`/`-` phrase whose words are all stop words, and for `+x,-x`.

- [ ] **Step 1: Write failing tests** (reuse `db()` fixture; add rows if needed):
  - `unsigned_text_scores_unchanged` — for texts `"git ssh"`, `"How to use SSH keys with Git"`, `"git, rust"` the `(path, score)` list equals the list produced before this task (capture by running the existing implementation first and hard-coding values in the test).
  - `required_terms_all_match` — `"+git,+ssh"` returns only doc 1.
  - `required_plus_bare_needs_one_bare` — `"+git,ssh"` returns only doc 1; `"+git,ssh,branching"` returns docs 1 and 2.
  - `excluded_term_drops_docs` — `"git,-ssh"` excludes doc 1.
  - `required_multiword_needs_all_words` — `"+ssh keys"` matches doc 1 only if both words match (assert doc with only `ssh` is excluded).
  - `only_excluded_errors` — `"-git"` → `Err` with message `search needs at least one positive term`.
  - `conflicting_signs_error` — `"+git,-git"` → `Err`.
  - `sign_only_terms_ignored` — `"-"`, `"git,+"`, `","` do not error; `"git,+"` equals `"git"` results; `"-"` and `","` return empty.
  - `signed_stopword_phrase_errors` — `"+the"` → `Err`.
  - integration `search_accepts_leading_hyphen_text` — `kbmeta search "-wip,git"` exits 0.

- [ ] **Step 2: Run** — FAIL.

- [ ] **Step 3: Implement.** Wrap `SignedFilterParser::parse` with a validator accepting any text; pre-filter raw comma terms that are exactly `+` or `-` (after trim) so they are dropped, not `MalformedTerm`. Candidate SQL terms = union of words of all phrases (required, excluded, bare), deduped, so excluded matches are visible. Keep the `(word_idx, field)` scoring map over that word list; after scoring compute per phrase "matches" (section 9.3: single word = any score>0 for that word; multiword required/excluded = every word matched; bare phrase = any word matched). Filter: all required match, none excluded match, and (no bare phrases or at least one bare matches). Score sums only words of required + bare phrases. Update module docs (Two inputs, Pipeline) and the `Search.text` clap doc.

- [ ] **Step 4: Run** `rtk test cargo test` — all pass.

- [ ] **Step 5: Commit** `feat(search): support +required and -excluded terms in search text`

---

### Task 7: Alias expansion in search

**Files:**
- Modify: `src/query/search.rs`
- Test: `src/query/search.rs` tests

**Interfaces:**
- Consumes: Task 2 tables (`concepts`, `concept_aliases`), Task 1 `Namespace`, `term_key`; Task 6 `Phrase`, `ParsedText`.
- Produces (internal):
  ```rust
  const ALIAS_FACTOR: f64 = 0.9;
  struct AliasMap { by_key: HashMap<String, Vec<(Namespace, i64)>>, keys_by_concept: HashMap<i64, Vec<String>> }
  fn load_alias_map(conn: &Connection) -> Result<Option<AliasMap>>; // None when concepts empty (no extra work)
  fn lookup_keys(phrase: &Phrase) -> Vec<String>; // whole phrase (whitespace-collapsed, lowercased), words joined by ' ' and by '-', each word
  ```
  `Namespace` ↔ `Field`: Tag↔Tag, Topic↔Topic, Technology↔Technology, Language↔Language.

- [ ] **Step 1: Write failing tests** (fixture: add topic `version-control` on doc 2, tag `github` on doc 3; import groups via `replace_groups`: topic `version-control: [source control, scm]`, technology `git: [git scm]`):
  - `alias_phrase_finds_canonical` — `"source control"` returns doc 2.
  - `alias_spelling_variants` — `"Source-Control"` and `"SOURCE CONTROL"` return doc 2.
  - `alias_namespace_scoped` — `"git scm"` matches docs via technology `git` only; a doc whose topic or title is `git` gets no alias-factor contribution (assert score equals the non-alias score for that doc).
  - `no_related_expansion` — `"git scm"` does not return doc 3 (tagged only `github`).
  - `alias_whole_value_only` — add tag `scmd` on doc 4; `"scm"` gives doc 4 no alias contribution (only substring/prefix as today).
  - `ranking_exact_over_alias_over_prefix` — technology value `git scm` exact-match doc scores above alias-only doc, which scores above prefix-only doc.
  - `required_alias_phrase` — `"+source control,branching"` returns doc 2.
  - `excluded_alias` — `"git,-scm"` excludes doc 2 (topic `version-control` via alias).
  - `no_groups_no_change` — with empty concept tables, results equal Task 6 results for the same text.

- [ ] **Step 2: Run** — FAIL.

- [ ] **Step 3: Implement** per section 9.2. Expansion predicates appended to the candidate SQL as `(f.kind = ? AND kb_lower(f.value) = ?)` with kind codes from `FIELD_VALUES_SQL`. Expansion hits score into the looked-up word's slot (single word) or a new `(phrase, field)` slot (whole multiword phrase), best factor wins (section 14). Phrase "matches" now also true via any expansion hit. Update module docs: match table gets the alias row; "Known limitations" no longer says "no synonyms".

- [ ] **Step 4: Run** `rtk test cargo test` — all pass.

- [ ] **Step 5: Commit** `feat(search): resolve approved aliases within their namespace`

---

### Task 8: Seed groups (manual, no code)

- [ ] **Step 1:** `kbmeta index` then `kbmeta vocabulary dump --output .kb/vocab/search-aliases.yaml`.
- [ ] **Step 2:** Move true synonyms / abbreviations / spelling variants from `.kb/vocab/{tags,topics,technologies}.yaml` into `groups` (spec section 10). Do not group related concepts.
- [ ] **Step 3:** Give the user the list of rejected groupings and the proposed groups; wait for review.
- [ ] **Step 4:** `kbmeta vocabulary diff ...`, then after user OK `kbmeta vocabulary import ...`.
- [ ] **Step 5:** Spot-check: `kbmeta search "source control" --format table` (or equivalent real terms) shows expected docs.
