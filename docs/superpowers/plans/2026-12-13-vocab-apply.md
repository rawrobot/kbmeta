# vocab-apply Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** `okf-meta vocab-apply <reply|-> [--dry-run]` validates a tag-audit reply and rewrites `vocab.yaml` (adds, aliases, a new `rejected:` list) all-or-nothing.

**Architecture:** `vocab.rs` gains `note`, `Rejected`, a rejected set in `CompiledVocab` and a deterministic `render()`. New module `src/vocab_apply/` parses reply lines into `Advice` and builds a validated `ApplyPlan`. `src/cmd/vocab_apply.rs` wires CLI, dry-run diff, backup and atomic write.

**Tech Stack:** Rust 2024, clap derive, serde + serde_yaml 0.9, anyhow. No new crates.

**Spec:** `docs/superpowers/specs/2026-12-13-vocab-apply-design.md`

## Global Constraints

- Shell commands prefixed with `rtk` (CLAUDE.md).
- OOP style: logic in methods on types; detailed doc comments; tests in the same file (`#[cfg(test)] mod tests`).
- Terms are compared by `crate::vocab::tag_slug`.
- All-or-nothing: any parse or validation error, nothing written.
- Apply order: all `add`, then `alias`, then `reject`, regardless of reply order.
- `deny_unknown_fields` stays on `VocabFile`.
- Kind group order in rendered file: language, topic, tool, concept, then no kind.
- Summary line format: `[VOCAB-APPLY] {a} added, {b} aliases, {c} rejected, {d} skipped, {e} ignored`.
- Clippy clean: `rtk cargo clippy --all-targets -- -D warnings`.

## Review Focus

- Reply with Windows line endings or trailing spaces: lines still parse (trim each line).
- Alias whose term equals an existing spelling of the *same* entry (case only): ignored, not an error.
- `add` alias list containing another candidate also `reject`ed in the same reply: decided-twice error.
- Rendered file with `note:` containing `:` or `#`: must re-load identically (quote via serde_yaml, not by hand).
- `--dry-run` must not create `vocab.yaml.bak`.

---

### Task 1: rejected list and note field in the vocab model

**Files:**
- Modify: `src/vocab.rs`
- Modify: `src/tag_audit/queue.rs`

**Interfaces:**
- Produces:
  - `VocabEntry { canonical, aliases, kind, note: Option<String> }` (`note` with `#[serde(default)]`), derives `PartialEq`.
  - `pub struct Rejected { pub term: String, pub reason: String }` (Deserialize, Clone, Debug, PartialEq, `deny_unknown_fields`).
  - `VocabFile { tags, rejected: Vec<Rejected> }` (`#[serde(default)]`), derives `PartialEq`.
  - `CompiledVocab::is_rejected(&self, term: &str) -> bool` (slug compare).
  - `Kind` derives `PartialOrd, Ord` is NOT needed; add `Kind::ALL: [Kind; 4]` in render order language, topic, tool, concept.

- [ ] **Step 1: Write failing tests** in `src/vocab.rs` tests:
  - `note_is_kept`: yaml entry with `note: Local engines` → `v.tags[0].note == Some("Local engines")`.
  - `rejected_section_loads`: `rejected:\n  - {term: component, reason: generic}` → `v.rejected[0].term == "component"`.
  - `rejected_tag_is_dropped_by_classify`: vocab rejects `component`; `classify(["component","x"])` → `known == []`, `candidates == ["x"]`.
  - In `queue.rs`: `rejected_terms_are_dropped`: vocab with `rejected: [{term: x, reason: generic}]`; `CURRENT` line → candidates `["tokio"]`.
- [ ] **Step 2: Run** `rtk cargo test vocab:: tag_audit::queue` — Expected: compile errors / FAIL.
- [ ] **Step 3: Implement.** `CompiledVocab` gets `rejected: HashSet<String>` (slugs). `classify` skips items whose slug is rejected (before the known/unknown match). `ReviewQueue::parse` retains `!vocab.knows(t) && !vocab.is_rejected(t)`. Update module docs of both files.
- [ ] **Step 4: Run** `rtk cargo test` — Expected: all pass.
- [ ] **Step 5: Commit** `vocab: rejected list, keep note field`.

### Task 2: deterministic render of vocab.yaml

**Files:**
- Modify: `src/vocab.rs`, `vocab.yaml` (re-rendered once at the end)

**Interfaces:**
- Produces: `VocabFile::render(&self) -> String`; `VocabFile::save(&self, path: &Path) -> Result<()>` (writes `path.tmp` then renames).

- [ ] **Step 1: Write failing tests:**
  - `render_round_trips`: VocabFile with entries of every kind, one without kind, a `note` containing `": # x"`, aliases, two rejected with input already in render order (language, topic, tool, concept, none; rejected sorted) → `serde_yaml::from_str::<VocabFile>(&v.render()).unwrap() == v`.
  - `render_groups_by_kind`: input order tool, language → rendered text has `canonical: rust` (language) before `canonical: sqlite` (tool); blank line between groups; starts with `# Controlled tags.`.
  - `render_sorts_rejected`: rejected `[zz, aa]` → `aa` line before `zz`.
  - `shipped_vocab_renders_and_reloads`: load `vocab.yaml`, render, re-parse, same entries.
- [ ] **Step 2: Run** `rtk cargo test vocab::tests::render` — Expected: FAIL (no `render`).
- [ ] **Step 3: Implement `render`.** Header comment: the existing four header lines of `vocab.yaml` plus `# \`rejected\` terms never become candidates again (set by vocab-apply).`. Then `tags:`; per group in `Kind::ALL` then `None`: blank line between non-empty groups; entry lines `  - canonical: X`, `    kind: k`, `    note: N`, `    aliases: [a, b]` (omit empty). Scalars (canonical, note, alias, term, reason) go through one helper `fn yaml_scalar(s: &str) -> String` that uses `serde_yaml::to_string` and trims the trailing newline, so quoting is serde's. Then `rejected:` (omitted if empty), sorted by term, `  - {term: T, reason: R}`.
- [ ] **Step 4: Run** `rtk cargo test` — Expected: pass.
- [ ] **Step 5:** Re-render shipped `vocab.yaml` via a temporary test or the finished command later; NOT here (Task 5 does it with `vocab-apply` on an empty reply). Commit `vocab: deterministic render and save`.

### Task 3: parse reply lines into Advice

**Files:**
- Create: `src/vocab_apply/mod.rs` (module docs, `pub mod advice; pub mod plan;`), `src/vocab_apply/advice.rs`
- Modify: `src/main.rs` (`mod vocab_apply;`)

**Interfaces:**
- Produces:
  - `pub enum Advice { Add { canonical: String, kind: Kind, aliases: Vec<String> }, Alias { term: String, to: String }, Reject { term: String, reason: String }, Skip { term: String } }` — `#[serde(tag = "action", rename_all = "lowercase", deny_unknown_fields)]`, Debug, Clone, PartialEq.
  - `pub struct AdviceLine { pub line: usize, pub advice: Advice }`.
  - `pub struct ParseError { pub line: usize, pub text: String, pub message: String }` with `Display` `line {line}: {message}: {text}`.
  - `pub fn parse_reply(text: &str) -> Result<Vec<AdviceLine>, Vec<ParseError>>` — collects all errors.

- [ ] **Step 1: Write failing tests** in `advice.rs`:
  - `parses_dash_and_dashless_lines`: `"- {action: add, canonical: rauc, kind: tool, aliases: [rauc-daemon]}\n{action: skip, term: x}"` → two lines, numbers 1 and 2, `Add{canonical:"rauc",kind:Tool,aliases:["rauc-daemon"]}`.
  - `skips_blank_fences_comments`: text with ```` ```yaml ````, `# note`, blank, ```` ``` ```` around one reject line → 1 advice, line number of the reject line.
  - `crlf_and_trailing_spaces`: `"{action: skip, term: x}  \r\n"` → ok.
  - `collects_all_errors`: `"{action: add, canonical: x}\nnot yaml: [\n{action: frob, term: y}"` → 3 `ParseError`s with lines 1, 2, 3 (missing kind, bad yaml, unknown action).
  - `unknown_field_is_error`: `{action: skip, term: x, why: y}` → error.
- [ ] **Step 2: Run** `rtk cargo test vocab_apply::advice` — Expected: FAIL.
- [ ] **Step 3: Implement** `parse_reply`: per line trim; skip empty, ```` ``` ````-prefixed, `#`-prefixed; strip `- ` prefix; `serde_yaml::from_str::<Advice>`. `Kind` must derive `Deserialize` already; nothing new.
- [ ] **Step 4: Run** `rtk cargo test` — Expected: pass.
- [ ] **Step 5: Commit** `vocab-apply: parse reply lines`.

### Task 4: validated apply plan

**Files:**
- Create: `src/vocab_apply/plan.rs`

**Interfaces:**
- Consumes: `VocabFile`, `Rejected`, `tag_slug` (Task 1), `AdviceLine` (Task 3).
- Produces:
  - `pub enum Change { Added { canonical, kind, aliases }, Merged { canonical, aliases }, Aliased { term, to }, Rejected { term, reason }, Skipped { term }, Ignored { line, why } }` with `Display` (one human line each).
  - `pub struct ApplyPlan { pub changes: Vec<Change> }`.
  - `ApplyPlan::build(vocab: &VocabFile, advice: &[AdviceLine]) -> Result<ApplyPlan, Vec<String>>` — every error string starts `line N: `.
  - `ApplyPlan::apply(&self, vocab: VocabFile) -> VocabFile`.
  - `ApplyPlan::summary(&self) -> String` — the Global Constraints summary line.

Rules (from spec, exact): errors — canonical whose `tag_slug` ≠ given text or empty; canonical that is an alias of another entry; canonical existing with different kind; alias `to` neither canonical nor added in reply; alias / add-alias term owned by a different entry; same term (slug) decided twice across all actions incl. add aliases; reject of a known spelling. Ignored — add of existing canonical with same kind (aliases merge → `Merged`); alias equal by slug to a spelling of the target entry. Skip → `Skipped`. Aliases are stored as given (trimmed), rejected `term` stored as slug.

- [ ] **Step 1: Write failing tests** (vocab fixture: `rust` language aliases `[rs]`, `sqlite` tool aliases `[SQLite]`):
  - `alias_before_add_works`: `alias build-pipeline to ci-cd` then `add ci-cd topic` → applied vocab resolves `build-pipeline` to `ci-cd`.
  - `add_new_entry_with_aliases`: `add rauc tool [rauc-daemon]` → new entry kind Tool, `summary()` = `[VOCAB-APPLY] 1 added, 0 aliases, 0 rejected, 0 skipped, 0 ignored`.
  - `add_existing_same_kind_merges`: `add sqlite tool [sqlite3]` → `Merged`, sqlite aliases `[SQLite, sqlite3]`.
  - `case_only_alias_ignored`: `alias SQLITE to sqlite` → `Ignored`, no vocab change.
  - Error tests, each asserting `build` is `Err` and message contains `line 1`: `bad_slug` (`add Rauc`), `kind_conflict` (`add sqlite language`), `canonical_is_alias` (`add rs language`), `alias_unknown_target` (`alias x to nope`), `alias_owned_elsewhere` (`alias rs to sqlite`), `decided_twice` (`add a topic [b]` + `reject b generic`, error on line 2), `reject_known` (`reject rs generic`).
  - `reject_adds_slugged_term`: `reject Catch Unwind identifier` → `rejected == [{term: "catch-unwind", reason: "identifier"}]`.
  - `errors_collected_not_first_only`: two bad lines → 2 errors.
- [ ] **Step 2: Run** `rtk cargo test vocab_apply::plan` — Expected: FAIL.
- [ ] **Step 3: Implement.** Build a slug → owner map from the vocab (canonical slug of owning entry); pass 1 over adds, pass 2 aliases, pass 3 rejects, skips anywhere; track `decided: HashMap<slug, line>`. `apply` mutates a clone in change order (Added appended to `tags`, render groups them).
- [ ] **Step 4: Run** `rtk cargo test` — Expected: pass.
- [ ] **Step 5: Commit** `vocab-apply: validated apply plan`.

### Task 5: vocab-apply command

**Files:**
- Create: `src/cmd/vocab_apply.rs`
- Modify: `src/cmd/mod.rs`, `src/main.rs`, `vocab.yaml`

**Interfaces:**
- Consumes: `parse_reply`, `ApplyPlan`, `VocabFile::{render, save}`.
- Produces:
  - `Command::run(self, vocab: VocabFile, vocab_path: &Path, cfg: &ConfigFile)` — new `vocab_path` arg; other commands ignore it.
  - `VocabApply { reply: PathBuf, dry_run: bool }` (`#[arg(long)] dry_run`), doc: "Apply a tag-audit reply to the vocabulary".
  - `VocabApply::execute(self, vocab: VocabFile, vocab_path: &Path, input: &mut dyn Read, out: &mut dyn Write) -> Result<()>` — `input` used when reply is `-`.
  - `fn line_diff(old: &str, new: &str) -> String` — LCS over lines, `-`/`+`/` ` prefixes, only changed lines plus no context (keep simple).

- [ ] **Step 1: Write failing tests** (tempdir via existing `crate::test_util`):
  - `dry_run_writes_nothing`: vocab file + reply `add rauc tool` → out contains `+  - canonical: rauc` and summary; vocab file unchanged; no `.bak`.
  - `apply_writes_backup_and_new_file`: same without dry-run → `.bak` equals old text; new file loads and resolves `rauc`.
  - `invalid_reply_writes_nothing`: reply with one good and one bad line → `Err`, file unchanged, error text has `line 2`.
  - `reads_stdin_dash`: reply `-`, input `{action: skip, term: x}` → ok, summary `0 added ... 1 skipped`.
  - `line_diff_marks_changes`: `line_diff("a\nb\n","a\nc\n")` contains `-b` and `+c`, not `-a`.
  - In `main.rs` `every_subcommand_parses`: add `&["okf-meta","vocab-apply","reply.yaml","--dry-run"]`.
- [ ] **Step 2: Run** `rtk cargo test cmd::vocab_apply` — Expected: FAIL.
- [ ] **Step 3: Implement.** Order: read reply → `parse_reply` (errors → `bail!` with all lines joined) → `ApplyPlan::build` (same) → print each `Change` → new = `plan.apply(vocab)`; text = `new.render()`; self-check `serde_yaml::from_str::<VocabFile>(&text)`; dry-run: print `line_diff(old_text, text)` + summary, return; else copy old to `<vocab>.bak`, `new.save(path)`, print summary. Note: rendered vocab is from `VocabFile` loaded in main — the loaded model, not raw text, so old text for diff/backup is re-read from `vocab_path`.
- [ ] **Step 4: Run** `rtk cargo test && rtk cargo clippy --all-targets -- -D warnings` — Expected: pass, clean.
- [ ] **Step 5: Real check.** Save the last Luna reply (16 lines, from conversation) to `stage/luna_reply_3.yaml`; run `rtk ./target/release/kbmeta-light vocab-apply stage/luna_reply_3.yaml --dry-run` after `rtk cargo build --release`. Expected: `[VOCAB-APPLY] 12 added, 0 aliases, 4 rejected, 0 skipped, 0 ignored`. Then run an empty reply (`printf '' | ... vocab-apply -`) to re-render `vocab.yaml` into canonical layout; inspect `git diff vocab.yaml` (only layout/header change).
- [ ] **Step 6: Commit** `vocab-apply command` (include re-rendered `vocab.yaml`; NOT the Luna-applied vocab — that is the user's call).
