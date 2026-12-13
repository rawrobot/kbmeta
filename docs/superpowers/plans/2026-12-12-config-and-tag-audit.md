# Config File + tag-audit Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Optional `okf-meta.toml` for all settings, then a `tag-audit` command that turns `new_terms.jsonl` into one budgeted, paste-able request for a powerful LLM.

**Architecture:** `src/config.rs` loads the TOML (paths resolved against the file's folder); each command's clap fields become `Option<T>` and resolve `cli/env → file → default` through one `pick` helper. `src/review.rs` reads the queue (`ReviewQueue`), aggregates rows (`CandidateTable`) and renders with stepwise compaction (`ReviewRequest`); `src/cmd/tag_audit.rs` wires it to the CLI.

**Tech Stack:** Rust 2024, clap 4 derive+env, serde, serde_json, serde_yaml, strsim, new dep `toml`.

**Spec:** `docs/superpowers/specs/2026-12-12-config-file-design.md`, `docs/superpowers/specs/2026-12-12-tag-audit-design.md`

## Global Constraints

- Precedence, highest first: CLI flag > env var > config file > built-in default.
- No config file at `./okf-meta.toml` = all defaults, no error. `--config <path>` missing = error.
- Unknown TOML keys/sections = error naming the file (`#[serde(deny_unknown_fields)]`).
- API key never in the file: `[llm] api_key_env` names the env var.
- `--input`, `--doc`, `--response`, `--force` stay CLI-only.
- Relative paths in the file resolve against the file's folder; CLI paths against cwd.
- Review default budget 30000 chars; 0 = unlimited. Description cut to 120 chars.
- Review output byte-identical for identical input; no timestamps in the body.
- Default review output `./stage/tag_audit_request.md`; prompt `tag_audit_prompt.md`.
- Code style: methods on types, detailed doc comments, tests in each module.
- Never commit `raw/` articles. Commit only when the user says so — the commit steps below run after user approval of the task batch.

## Review Focus

1. Budget smaller than rules + vocab + reply format → still writes them, warns, all rows omitted with marker (test in Task 7).
2. `--config ../kb/okf-meta.toml` from another cwd → `stage = "./stage"` resolves to `../kb/stage` (test in Task 1).
3. Blank / whitespace-only queue lines → skipped silently, not counted as bad (test in Task 5).
4. Same technology spelled `Tokio` / `tokio` across docs → one row, most frequent spelling (test in Task 6).
5. Long non-ASCII description → cut at 120 chars on a char boundary, no panic (test in Task 7).

---

### Task 1: `ConfigFile` load + `pick`

**Files:**
- Create: `src/config.rs`
- Modify: `Cargo.toml` (add `toml = "0.8"`), `src/main.rs` (`mod config;`)

**Interfaces:**
- Produces:
  ```rust
  pub const DEFAULT_CONFIG: &str = "okf-meta.toml";
  #[derive(Debug, Default, Deserialize)] #[serde(deny_unknown_fields)]
  pub struct ConfigFile { pub vocab: Option<PathBuf>, #[serde(default)] pub llm: LlmSection,
      #[serde(default)] pub paths: PathsSection, #[serde(default)] pub run: RunSection,
      #[serde(default)] pub tag_audit: TagAuditSection, #[serde(skip)] pub origin: Option<PathBuf> }
  pub struct LlmSection { endpoint: Option<String>, model: Option<String>, timeout: Option<u64>,
      no_think: Option<bool>, api_key_env: Option<String> }          // all pub, deny_unknown_fields
  pub struct PathsSection { schema, prompt, stage, queue, archive: Option<PathBuf> }
  pub struct RunSection { max_chars: Option<usize>, vocab_hint: Option<bool>, dump_requests: Option<bool> }
  pub struct TagAuditSection { max_chars: Option<usize>, prompt: Option<PathBuf>, output: Option<PathBuf> }
  impl ConfigFile {
      pub fn load(explicit: Option<&Path>) -> Result<Self>;          // None → DEFAULT_CONFIG if it exists
      pub fn parse(text: &str, base_dir: &Path) -> Result<Self>;     // resolves every relative PathBuf
  }
  pub fn pick<T>(cli: Option<T>, file: Option<T>, default: T) -> T;
  pub mod defaults { VOCAB="vocab.yaml", ENDPOINT="http://127.0.0.1:8080", MODEL="local-model",
      TIMEOUT=600, SCHEMA="schema.yaml", PROMPT="prompt.md", STAGE="./stage",
      QUEUE="./stage/new_terms.jsonl", RUN_MAX_CHARS=8000, TAG_AUDIT_MAX_CHARS=30000,
      TAG_AUDIT_PROMPT="tag_audit_prompt.md", TAG_AUDIT_OUTPUT="./stage/tag_audit_request.md" }
  ```

- [ ] **Step 1: Write failing tests** in `src/config.rs`:
  `full_file_sets_every_key` (TOML with every key → each `Some`, path values joined to base dir);
  `relative_paths_resolve_against_file_dir` (base `/kb`, `stage = "./stage"` → `/kb/./stage` or `/kb/stage`; absolute path unchanged);
  `unknown_key_is_error` (`[llm] endpont = "x"` → `Err`, message contains `endpont`);
  `missing_default_file_is_empty` (`load(None)` in a temp cwd without the file → `ConfigFile::default()`; use a tempdir and `parse`-level check if cwd change is unsafe in parallel tests — then test `load(None)` via a helper `load_from(dir)`);
  `missing_explicit_file_is_error`;
  `pick_prefers_cli_then_file_then_default` (`pick(Some(1),Some(2),3)==1`, `pick(None,Some(2),3)==2`, `pick(None,None,3)==3`).
- [ ] **Step 2:** `cargo test config::` — Expected: compile FAIL (module missing).
- [ ] **Step 3:** Implement. Path resolution: `if p.is_relative() { base_dir.join(p) }` on every `Option<PathBuf>` field incl. `vocab`. Error context: `format!("Invalid config {:?}", path)`.
- [ ] **Step 4:** `cargo test config::` — Expected: all PASS.
- [ ] **Step 5: Commit** `add okf-meta.toml config file loader`.

### Task 2: Commands resolve settings from config

**Files:**
- Modify: `src/main.rs`, `src/cmd/mod.rs`, `src/cmd/run.rs`, `src/cmd/ingest.rs`, `src/cmd/prepare.rs`, `src/cmd/audit.rs`

**Interfaces:**
- Consumes: Task 1 `ConfigFile`, `pick`, `defaults`.
- Produces:
  - `Cli` gains global `--config <PATH>` (`Option<PathBuf>`); `--vocab` becomes `Option<PathBuf>` (no default).
  - `main`: `let cfg = ConfigFile::load(cli.config.as_deref())?; let vocab_path = pick(cli.vocab, cfg.vocab.clone(), defaults::VOCAB.into()); cli.command.run(VocabFile::load(&vocab_path)?, &cfg)`.
  - `Command::run(self, vocab: VocabFile, cfg: &ConfigFile) -> Result<()>`; each command `run(self, vocab, cfg)`.
  - `run.rs`: `pub struct RunSettings { prompt, schema, endpoint, api_key: Option<String>, timeout: u64, model, stage_dir, new_terms_queue, archive_dir: Option<PathBuf>, max_chars: usize, vocab_hint: bool, dump_requests: bool, no_think: bool }`; `impl Run { fn settings(&self, cfg: &ConfigFile) -> RunSettings }`. Clap fields lose `default_value*`, become `Option<T>`; `env =` attributes stay. Bool flags map via `flag.then_some(true)`. `api_key`: CLI/env `LLAMA_API_KEY`, else `cfg.llm.api_key_env.and_then(|v| std::env::var(v).ok())`.
  - `ingest.rs`: `stage_dir`, `new_terms_queue` → `Option`, resolved from `[paths] stage/queue`.
  - `prepare.rs`: `schema` → `Option`, resolved from `[paths] schema`.
  - `audit.rs`: unchanged flags, new signature only.

- [ ] **Step 1: Write failing tests** in `run.rs` tests (wrapper `#[derive(Parser)] struct T { #[command(flatten)] run: Run }`):
  `config_values_used_when_no_flags` (cfg with `[llm] endpoint/model/no_think=true`, `[run] max_chars=4000` → settings carry them);
  `flag_beats_config` (`--max-chars 100` + cfg 4000 → 100; `--model m` beats cfg model);
  `defaults_without_config` (settings == old defaults: endpoint `http://127.0.0.1:8080`, timeout 600, max_chars 8000, stage `./stage`).
  In `main.rs`: extend `every_subcommand_parses` with `["okf-meta","--config","c.toml","run","-i","raw"]`.
- [ ] **Step 2:** `cargo test` — Expected: compile FAIL (`settings` missing).
- [ ] **Step 3:** Implement as in Interfaces; `Run::run` uses only `RunSettings`.
- [ ] **Step 4:** `cargo test && cargo clippy --all-targets -- -D warnings` — Expected: all PASS, no warnings.
- [ ] **Step 5: Commit** `resolve command settings from flag, env, config file, default`.

### Task 3: `config` subcommand

**Files:**
- Create: `src/cmd/config.rs`
- Modify: `src/cmd/mod.rs`, `src/config.rs`

**Interfaces:**
- Produces: `pub enum Source { Env, File, Default }`; `impl ConfigFile { pub fn effective(&self) -> Vec<(&'static str, String, Source)> }` — one entry per key (`vocab`, `llm.endpoint`, `llm.model`, `llm.timeout`, `llm.no_think`, `llm.api_key_env`, `paths.*`, `run.*`, `tag_audit.*`), env checked for `LLAMA_ENDPOINT`/`LLAMA_TIMEOUT`. `Command::Config(ShowConfig)` prints TOML grouped by section, each line `key = value  # file|env|default`, plus `# config: <origin or "none">` header. Unset optional keys (`archive`, `api_key_env`) print as comment `# paths.archive = (unset)`.

- [ ] **Step 1: Failing test** `effective_reports_source`: cfg with `[run] max_chars=4000` → entry `("run.max_chars","4000",File)`; `("llm.model","local-model",Default)`.
- [ ] **Step 2:** `cargo test effective_reports_source` — Expected: FAIL.
- [ ] **Step 3:** Implement; add `config` to `every_subcommand_parses`.
- [ ] **Step 4:** `cargo test` — Expected: PASS. Manual: `target/release/kbmeta-light config` prints all keys.
- [ ] **Step 5: Commit** `add config subcommand showing effective settings`.

### Task 4: Queue lines carry title and description

**Files:**
- Modify: `src/stage.rs`

**Interfaces:**
- Produces: `append_candidates(&self, timestamp, source_hash, note, title: &str, description: &str, candidates)`; queue line keys `timestamp, source_hash, note, title, description, candidates`. `Candidates` additionally derives `Deserialize` with `#[serde(default)]` on each field (used by Task 5).

- [ ] **Step 1:** Extend test `unknown_terms_become_candidates_in_note_and_queue`: parsed queue line has `title` and `description` equal to the reply's.
- [ ] **Step 2:** `cargo test unknown_terms_become_candidates` — Expected: FAIL.
- [ ] **Step 3:** Pass `fm.title`, `fm.description` from `ingest`; update doc comment example line.
- [ ] **Step 4:** `cargo test` — Expected: PASS.
- [ ] **Step 5: Commit** `queue lines carry title and description for the review`.

### Task 5: `ReviewQueue`

**Files:**
- Create: `src/review.rs` (module doc: why the queue, not the KB)
- Modify: `src/main.rs` (`mod review;`)

**Interfaces:**
- Consumes: `Candidates` (Deserialize), `CompiledVocab::knows`.
- Produces:
  ```rust
  #[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug, Hash)]
  pub enum Field { Tags, Topics, Technologies, Languages }   // this order = sort order
  impl Field { pub const ALL: [Field; 4]; pub fn as_str(self) -> &'static str; }
  impl Candidates { pub fn field(&self, f: Field) -> &[String]; }   // in stage.rs
  pub struct QueueEntry { pub key: String, pub note: String, pub title: Option<String>,
                          pub description: Option<String>, pub candidates: Candidates }
  pub struct ReviewQueue { pub entries: Vec<QueueEntry>, pub lines: usize,
                           pub superseded: usize, pub bad_lines: Vec<usize> }
  impl ReviewQueue {
      pub fn parse(text: &str, vocab: &CompiledVocab) -> Self;
      pub fn load(path: &Path, vocab: &CompiledVocab) -> Result<Self>;   // missing file = error with path
  }
  ```
  `key` = `source_hash`, or `legacy:<line number>` for legacy lines (`source_doc` + `new_terms`, note = `source_doc`, no languages). Same hash again: replace the earlier entry, keep position of the **last** line, `superseded += 1`. Known-now terms removed via `knows`; entries left with no candidates are dropped. `lines` counts non-blank lines.

- [ ] **Step 1: Failing tests:** `reads_current_and_legacy_lines`; `same_hash_last_line_wins` (superseded == 1, candidates from 2nd line); `bad_line_reported_and_skipped` (bad_lines == [2]); `blank_lines_ignored` (not bad, not counted); `known_now_candidates_dropped` (vocab with `sqlite` alias → `SQLite` candidate gone; entry with nothing left dropped).
- [ ] **Step 2:** `cargo test review::` — Expected: FAIL.
- [ ] **Step 3:** Implement; deserialize each line into an untagged-free struct with all optional keys (`source_hash`, `source_doc`, `note`, `title`, `description`, `candidates`, `new_terms`) and decide shape in code.
- [ ] **Step 4:** `cargo test review::` — Expected: PASS.
- [ ] **Step 5: Commit** `read the review queue: last line per document wins`.

### Task 6: `CandidateTable`

**Files:**
- Modify: `src/review.rs`

**Interfaces:**
- Consumes: Task 5 `ReviewQueue`, `Field`; `VocabFile`; `CandidateStyle::Kebab`.
- Produces:
  ```rust
  pub struct Example { pub title: String, pub description: Option<String> }   // title = title or note
  pub struct CandidateRow { pub field: Field, pub term: String, pub docs: usize,
                            pub also: Vec<Field>, pub near: Option<String>, pub examples: Vec<Example> }
  pub struct CandidateTable { pub rows: Vec<CandidateRow>, pub documents: usize }
  impl CandidateTable { pub fn build(queue: &ReviewQueue, vocab: &VocabFile) -> Self; }
  ```
  Grouping key per field: lowercase term. Display spelling: most frequent, ties first seen. `docs` = distinct entry keys. `also` = other fields with the same `CandidateStyle::Kebab` form, sorted. `near` = vocab canonical in the same field with the best `strsim::normalized_levenshtein` (lowercase) over canonical and aliases, if ≥ 0.8. Examples in queue order. Order: `docs` desc, `field`, term lowercase.

- [ ] **Step 1: Failing tests:** `groups_case_insensitively_with_frequent_spelling` (`Tokio`×2, `tokio`×1 → one row `Tokio`, docs 3); `counts_distinct_documents`; `also_lists_other_fields` (`fault-tolerance` tag+topic → each row `also` the other); `near_finds_similar_canonical` (`concurency` → `concurrency`; `xyz` → None); `rows_sorted_by_docs_field_term`.
- [ ] **Step 2:** `cargo test review::` — Expected: FAIL.
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** `cargo test review::` — Expected: PASS.
- [ ] **Step 5: Commit** `aggregate review candidates per field and term`.

### Task 7: `ReviewRequest` rendering + compaction; `tag_audit_prompt.md`

**Files:**
- Modify: `src/review.rs`
- Create: `tag_audit_prompt.md` (rules: keep vocab small; kebab-case tags/topics; official spelling for technologies; reject code identifiers, generic words, wrong-language fences; prefer `alias` to an existing canonical over `add`; reply only with the YAML list)

**Interfaces:**
- Consumes: Task 6 `CandidateTable`; `VocabEntry::compact_label`.
- Produces:
  ```rust
  pub const REPLY_FORMAT: &str;   // the "## Reply format" section, text from the spec, verbatim actions/fields/rules
  pub struct ReviewRequest { pub text: String, pub rows_total: usize, pub rows_shown: usize, pub over_budget: bool }
  impl ReviewRequest { pub fn build(rules: &str, vocab: &VocabFile, table: &CandidateTable, max_chars: usize) -> Self; }
  ```
  Layout: `rules` + `\n## Current vocabulary\n` (`### <field>` then `- <compact_label>` per entry; `(none)` if empty) + `\n## Candidates\n` + rows + `\n` + `REPLY_FORMAT`.
  Row (Full): `- <field>: <term> — docs <n>[; also <f1>, <f2>][; near <canonical>]`, then per example `  - <title> — <description cut 120 chars + "…">`.
  Levels, first that fits `max_chars` (chars, not bytes; 0 = unlimited): Full (2 examples) → TitlesOnly (2) → OneExample → Folded (OneExample for docs > 1; docs == 1 rows of a field become `- <field> (1 doc each): a, b, c` placed after the multi-doc rows) → tail cut (drop last rows of the Folded rendering one by one, append `… <N> more terms omitted (they stay candidates)`). If even zero rows don't fit: `over_budget = true`, text = fixed parts + marker for all rows.

- [ ] **Step 1: Failing tests:** `full_layout_when_budget_allows` (contains row line and description); `titles_only_step` / `one_example_step` / `folded_step` / `tail_cut_with_marker` (choose budgets as `len(level N) ` and assert the next-finer level text absent); `over_budget_keeps_fixed_parts`; `unlimited_when_zero`; `description_cut_on_char_boundary` (200 × `ж` → 120 chars + `…`); `deterministic_output` (build twice → equal); `reply_format_included`.
- [ ] **Step 2:** `cargo test review::` — Expected: FAIL.
- [ ] **Step 3:** Implement with `enum Detail { Full, TitlesOnly, OneExample, Folded }` and `fn render_rows(rows, detail) -> String`.
- [ ] **Step 4:** `cargo test review::` — Expected: PASS.
- [ ] **Step 5: Commit** `render the vocab review request within a character budget`.

### Task 8: `tag-audit` command

**Files:**
- Create: `src/cmd/tag_audit.rs`
- Modify: `src/cmd/mod.rs`, `src/main.rs` (parse test)

**Interfaces:**
- Consumes: Tasks 1, 5–7.
- Produces: `Command::TagAudit(TagAudit)` (clap name `tag-audit`); args `--queue`, `--max-chars`, `--prompt`, `--output` (all `Option`, resolved via `[paths] queue`, `[tag_audit] max_chars/prompt/output`), `--dump` (bool). Empty table: print `Nothing to review.` and write nothing. Otherwise write output (create parent dir) or print to stdout with `--dump`. Always to stderr: `[TAG-AUDIT] <lines> queue lines, <documents> documents, <rows_total> terms, <chars/1000:.1>k/<budget/1000>k chars, <omitted> omitted, <superseded> superseded line(s)[, <bad> bad line(s)]`; budget `unlimited` when 0; extra `warning:` line when `over_budget`.

- [ ] **Step 1: Failing tests:** `dump_writes_no_file` and `writes_output_file` (temp dir, queue with one line, prompt file; call a `TagAudit::execute(&self, vocab, cfg, out: &mut impl Write)` seam); add `["okf-meta","tag-audit","--dump","--max-chars","5000"]` to `every_subcommand_parses`.
- [ ] **Step 2:** `cargo test` — Expected: FAIL.
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** `cargo test && cargo clippy --all-targets -- -D warnings && cargo build --release` — Expected: PASS. Manual: `target/release/kbmeta-light tag-audit --dump | head -60` on the real `stage/new_terms.jsonl` shows rules, vocab, rows, reply format; stats line on stderr.
- [ ] **Step 5: Commit** `add tag-audit: build a request for vocabulary advice`.
