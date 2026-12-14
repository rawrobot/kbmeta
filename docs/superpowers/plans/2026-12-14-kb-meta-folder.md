# `.kb-meta/` Folder Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Move every durable file of a knowledge base into `<root>/.kb-meta/`, select the KB with `--root`, default the input to `inbox/`, back up the vocabulary with timestamps, and add `okf-meta init`.

**Architecture:** `ConfigFile` learns the KB root: it loads `<root>/.kb-meta/config.toml`, resolves relative config paths against the root, and offers `cfg.at(default)` so built-in defaults are root-relative too. `main` resolves the root (`--root` > `KB_META_ROOT` > `.`), refuses to run without `.kb-meta/` (except `init`), and every command keeps its `pick(cli, file, default)` shape with `cfg.at(...)` as the default.

**Tech Stack:** Rust 2024, clap 4 (derive + env), serde/toml, chrono.

**Spec:** `docs/superpowers/specs/2026-12-14-kb-meta-folder-design.md`

## Global Constraints

- Folder name `.kb-meta`; config file `.kb-meta/config.toml`; binary name stays `okf-meta`.
- Root: `--root <dir>` (global flag) > env `KB_META_ROOT` > current directory. `--config` is removed.
- Missing `.kb-meta/`: every command except `init` fails with exactly `no .kb-meta/ in <root>; run 'okf-meta init' or pass --root` (`<root>` = root as displayed by `Path::display`).
- Relative paths in the config file resolve against the root; relative paths on the command line stay relative to the current directory; built-in defaults are root-relative.
- Precedence unchanged: CLI flag > env var > config file > built-in default.
- Defaults (root-relative): `vocab` `.kb-meta/vocab/vocab.yaml`; `paths.inbox` `inbox`; `paths.stage` `stage`; `paths.archive` unset; `paths.schema` `.kb-meta/pipeline/schema.yaml`; `paths.prompt` `.kb-meta/pipeline/prompt.md`; `paths.queue` `.kb-meta/vocab/new_terms.jsonl`; `paths.dumps` `.kb-meta/pipeline/dumps`; `paths.backups` `.kb-meta/vocab/backups`; `tag_audit.prompt` `.kb-meta/vocab/tag_audit_prompt.md`; `tag_audit.output` `.kb-meta/vocab/tag_audit_request.md`.
- Vocab backup name: `vocab-YYMMDD_HHMMSS.yaml` (chrono `%y%m%d_%H%M%S`, local time), `_2`, `_3`… on clash. No pruning. Replaces `vocab.yaml.bak`.
- No shipped default prompts/schema/vocab, no `include_str!` of KB files, no parent-folder search, no user-level config.
- Every flag help text that names a default (`[config: ...; default: ...]`) must show the new default.

## Review Focus

1. `--root` pointing at a folder without `.kb-meta/` (or a typo'd path) must give the exact error above, not a confusing "Failed to read vocab" — test in Task 1.
2. A CLI path such as `--stage-dir out` with `--root /kb` must stay `out` (cwd-relative), not become `/kb/out` — test in Task 1.
3. `run` with no `--input` and no `inbox/` folder must fail with a message naming the missing path instead of reporting one failed file — test in Task 2.
4. Two vocab writes in the same second must not overwrite the first backup; `--dry-run` must write no backup — tests in Task 3.
5. `init` run twice, or in a KB that already has `.kb-meta/config.toml`, must not overwrite anything — test in Task 4.

---

### Task 1: KB root, root-relative config and defaults

**Files:**
- Modify: `src/config.rs` (whole loading path, `defaults`, `PathsSection`, `effective`, tests)
- Modify: `src/main.rs` (`Cli`, `main`, tests)
- Modify: `src/cmd/mod.rs` (doc of `Config` variant)
- Modify: `src/cmd/config.rs` (`render` header, test)
- Modify: `src/cmd/prepare.rs`, `src/cmd/run.rs` (`settings`), `src/cmd/ingest.rs`, `src/cmd/tag_audit.rs` (defaults via `cfg.at`, help texts)

**Interfaces:**
- Produces:
  - `config::META_DIR: &str = ".kb-meta"`, `config::CONFIG_FILE: &str = "config.toml"`.
  - `defaults` consts with the values from Global Constraints, plus new `INBOX = "inbox"`, `DUMPS = ".kb-meta/pipeline/dumps"`, `BACKUPS = ".kb-meta/vocab/backups"`.
  - `PathsSection` gains `inbox`, `dumps`, `backups: Option<PathBuf>` (resolved like the other paths).
  - `ConfigFile.root: PathBuf` (`#[serde(skip)]`), `ConfigFile::load(root: &Path) -> Result<Self>`, `ConfigFile::parse(text: &str, root: &Path) -> Result<Self>` (sets `root`), `ConfigFile::at(&self, rel: &str) -> PathBuf` (= `self.root.join(rel)`).
  - `Effective` gains `help: &'static str` (one line per key); `effective()` lists `paths.inbox`, `paths.dumps`, `paths.backups` too.
  - `Cli.root: PathBuf` (`#[arg(long, global = true, env = "KB_META_ROOT", default_value = ".")]`).

- [ ] **Step 1: Write the failing tests in `src/config.rs`**

Replace `load_from`-based tests with root-based ones:

```rust
#[test]
fn missing_meta_dir_is_error() {
    let dir = TempDir::new("cfg-nometa");
    let err = ConfigFile::load(dir.path()).unwrap_err().to_string();
    assert_eq!(err, format!(
        "no .kb-meta/ in {}; run 'okf-meta init' or pass --root",
        dir.path().display()
    ));
}

#[test]
fn meta_dir_without_config_is_all_defaults() {
    let dir = TempDir::new("cfg-empty");
    fs::create_dir(dir.path().join(META_DIR)).unwrap();
    let c = ConfigFile::load(dir.path()).unwrap();
    assert!(c.origin.is_none());
    assert_eq!(c.root, dir.path());
    assert_eq!(c.at(defaults::PROMPT), dir.path().join(".kb-meta/pipeline/prompt.md"));
}

#[test]
fn config_paths_resolve_against_root_not_meta_dir() {
    let dir = TempDir::new("cfg-root");
    dir.write(".kb-meta/config.toml", "[paths]\ninbox = \"in\"\nprompt = \".kb-meta/p.md\"\n");
    let c = ConfigFile::load(dir.path()).unwrap();
    assert_eq!(c.paths.inbox, Some(dir.path().join("in")));
    assert_eq!(c.paths.prompt, Some(dir.path().join(".kb-meta/p.md")));
    assert_eq!(c.origin, Some(dir.path().join(".kb-meta/config.toml")));
}
```

Extend `FULL` and `full_file_sets_every_key` with `inbox = "in"`, `dumps = "d"`, `backups = "b"` under `[paths]` asserting `/kb/in`, `/kb/d`, `/kb/b`. Keep `relative_paths_resolve_against_file_dir` renamed to `relative_paths_resolve_against_root` (same assertions). Keep `invalid_file_error_names_the_file` (write `.kb-meta/config.toml` with bad content, call `load(dir)`, error contains `config.toml`). Add to `effective_reports_source`: `get("paths.inbox").value.as_deref() == Some("\"inbox\"")` and `get("paths.queue").value.as_deref() == Some("\".kb-meta/vocab/new_terms.jsonl\"")`, and every entry has non-empty `help`.

- [ ] **Step 2: Write the failing tests in `src/main.rs` and `src/cmd/config.rs`**

In `src/main.rs`: change `every_subcommand_parses` — replace `["okf-meta", "--config", "c.toml", "run", "-i", "raw"]` with `["okf-meta", "--root", "/kb", "run", "-i", "inbox"]`, and `"raw"` elsewhere with `"inbox"`. Add:

```rust
#[test]
fn root_defaults_to_current_dir_and_flag_works_after_subcommand() {
    let cli = Cli::try_parse_from(["okf-meta", "config"]).unwrap();
    assert_eq!(cli.root, PathBuf::from("."));  // assumes KB_META_ROOT unset in test env
    let cli = Cli::try_parse_from(["okf-meta", "config", "--root", "/kb"]).unwrap();
    assert_eq!(cli.root, PathBuf::from("/kb"));
}

#[test]
fn config_flag_is_gone() {
    assert!(Cli::try_parse_from(["okf-meta", "--config", "c.toml", "config"]).is_err());
}
```

In `src/cmd/run.rs` tests add (Review Focus 2):

```rust
#[test]
fn cli_paths_stay_cwd_relative_defaults_follow_root() {
    let cfg = ConfigFile::parse("", Path::new("/kb")).unwrap();
    let s = parse_run(&["run", "-i", "x", "--stage-dir", "out"]).settings(&cfg);
    assert_eq!(s.stage_dir, PathBuf::from("out"));
    assert_eq!(s.prompt, PathBuf::from("/kb/.kb-meta/pipeline/prompt.md"));
    assert_eq!(s.new_terms_queue, PathBuf::from("/kb/.kb-meta/vocab/new_terms.jsonl"));
}
```

`parse_run(args: &[&str]) -> Run` is a new test helper in `run.rs`: a `#[derive(Parser)] struct W { #[command(flatten)] run: Run }` parsed with `W::try_parse_from(args).unwrap().run`. Task 2 reuses it.

In `src/cmd/config.rs` `renders_sections_and_sources`: parse with root `Path::new("/kb")`; assert text starts with `"# root: /kb\n# config: none\n"`.

- [ ] **Step 3: Run tests to verify they fail**

Run: `cargo test`
Expected: compile errors (`META_DIR`, `root`, `at`, `inbox` not found).

- [ ] **Step 4: Implement in `src/config.rs`**

- `load(root)`: if `!root.join(META_DIR).is_dir()` bail with the exact message; if `root/.kb-meta/config.toml` is not a file, return `Self { root: root.into(), ..Default }`; else read, `parse(text, root)` with context `Invalid config {path:?}`, set `origin`.
- `parse(text, root)`: as today, but base is `root`, the slot list gains `inbox`, `dumps`, `backups`, and it sets `cfg.root = root.to_path_buf()`.
- Remove `DEFAULT_CONFIG`, `load_from`, the `explicit` parameter. Update module doc: root rule, `.kb-meta/config.toml`, resolution against root.
- `effective_with`: add the three new keys (order: `paths.inbox`, `paths.stage`, `paths.archive`, `paths.schema`, `paths.prompt`, `paths.queue`, `paths.dumps`, `paths.backups`) and a `help` line for every key (short, e.g. `"input folder for run"`, `"vocabulary backups, one file per write"`).

- [ ] **Step 5: Implement in `src/main.rs` and commands**

- `Cli`: drop `config`; add `root` as in Interfaces with doc `Knowledge-base root holding .kb-meta/ [env: KB_META_ROOT; default: current directory]`. Update `vocab` help default to `.kb-meta/vocab/vocab.yaml`.
- `main`: `let cfg = ConfigFile::load(&cli.root)?; let vocab_path = pick(cli.vocab, cfg.vocab.clone(), cfg.at(config::defaults::VOCAB));` then as today.
- `prepare.rs`, `run.rs::settings`, `ingest.rs`, `tag_audit.rs`: every path default `defaults::X.into()` becomes `cfg.at(defaults::X)`; update their help texts (`[config: paths.queue; default: .kb-meta/vocab/new_terms.jsonl]`, etc.).
- `cmd/config.rs::render`: first line `# root: {cfg.root.display()}`, then `# config: <origin or none>`.
- `cmd/mod.rs`: `Config` doc → `Print the effective settings (.kb-meta/config.toml, env vars, defaults)`.

- [ ] **Step 6: Run tests to verify they pass**

Run: `cargo test`
Expected: all pass. Run `cargo clippy --all-targets` — no new warnings.

- [ ] **Step 7: Commit**

```bash
git add src/
git commit -m "config: KB root with .kb-meta/config.toml, --root/KB_META_ROOT, root-relative defaults"
```

---

### Task 2: `run` reads `inbox/` by default, dumps go to `.kb-meta/pipeline/dumps`

**Files:**
- Modify: `src/cmd/run.rs` (`Run.input`, `RunSettings`, `settings`, `RunSettings::run`, tests)
- Modify: `src/dump.rs` (doc comment only: dumps folder)

**Interfaces:**
- Consumes: `cfg.at`, `cfg.paths.inbox`, `cfg.paths.dumps`, `defaults::INBOX`, `defaults::DUMPS` (Task 1).
- Produces: `Run.input: Option<PathBuf>`; `RunSettings.dumps_dir: PathBuf` (new field).

- [ ] **Step 1: Write the failing tests in `src/cmd/run.rs`**

```rust
#[test]
fn input_defaults_to_inbox_and_dumps_to_meta() {
    let cfg = ConfigFile::parse("", Path::new("/kb")).unwrap();
    let s = parse_run(&["run"]).settings(&cfg);
    assert_eq!(s.input, PathBuf::from("/kb/inbox"));
    assert_eq!(s.dumps_dir, PathBuf::from("/kb/.kb-meta/pipeline/dumps"));
    let cfg = ConfigFile::parse("[paths]\ninbox = \"in\"\ndumps = \"d\"\n", Path::new("/kb")).unwrap();
    let s = parse_run(&["run"]).settings(&cfg);
    assert_eq!(s.input, PathBuf::from("/kb/in"));
    assert_eq!(s.dumps_dir, PathBuf::from("/kb/d"));
}

#[test]
fn missing_input_is_error_naming_path() {
    let tmp = TempDir::new("run-noinbox");
    // settings with input = tmp/inbox (absent), prompt/schema present
    let err = settings_for(&tmp).run(vocab()).unwrap_err().to_string();
    assert!(err.contains("inbox") && err.contains("not found"), "{err}");
}
```

`settings_for(tmp)` builds a `RunSettings` literal with `input = tmp/inbox` (absent); the other fields may point anywhere because the input check runs first. `vocab()` = any small `VocabFile` (reuse existing helpers in this module if present). Update the existing `-i raw` test inputs to `inbox`.

- [ ] **Step 2: Run tests to verify they fail**

Run: `cargo test cmd::run`
Expected: compile error (`dumps_dir`, `input` type).

- [ ] **Step 3: Implement**

- `Run.input`: `Option<PathBuf>`, help `Path to a single .md file OR a folder containing .md files [config: paths.inbox; default: inbox]`.
- `settings`: `input: pick(self.input, cfg.paths.inbox.clone(), cfg.at(defaults::INBOX))`, `dumps_dir: pick(None, cfg.paths.dumps.clone(), cfg.at(defaults::DUMPS))` (no CLI flag).
- `RunSettings::run`: first thing, `if !self.input.exists() { bail!("Input {:?} not found", self.input) }`; `RequestDump::new(&self.dumps_dir)`; update the comment there and the `--dump-requests` help (`write each full LLM request to <dumps>/reqYYMMDD_HHMMSS.md [config: run.dump_requests, paths.dumps]`).
- `dump.rs`: module/struct docs say "the dumps folder (`.kb-meta/pipeline/dumps` by default)".

- [ ] **Step 4: Run tests to verify they pass**

Run: `cargo test`
Expected: all pass.

- [ ] **Step 5: Commit**

```bash
git add src/cmd/run.rs src/dump.rs
git commit -m "run: default input inbox/, request dumps in .kb-meta/pipeline/dumps"
```

---

### Task 3: Timestamped vocab backups

**Files:**
- Modify: `src/stage.rs` (`unique_md_path` → generic helper)
- Modify: `src/dump.rs` (call site)
- Modify: `src/cmd/vocab_apply.rs` (backup, signature, tests, module doc)
- Modify: `src/cmd/mod.rs` (pass `cfg` to `VocabApply::run`)

**Interfaces:**
- Consumes: `cfg.paths.backups`, `cfg.at(defaults::BACKUPS)` (Task 1).
- Produces:
  - `stage::unique_path(dir: &Path, stem: &str, ext: &str) -> PathBuf` (`<stem>.<ext>`, then `<stem>_2.<ext>`…); `unique_md_path(dir, stem)` stays as `unique_path(dir, stem, "md")`.
  - `VocabApply::run(self, vocab: VocabFile, vocab_path: &Path, cfg: &ConfigFile) -> Result<()>`; `execute(self, vocab, vocab_path, backups: &Path, input, out)`.
  - `fn backup_vocab(backups: &Path, old_text: &str) -> Result<PathBuf>` in `vocab_apply.rs`: creates the folder, writes `unique_path(backups, &format!("vocab-{}", Local::now().format("%y%m%d_%H%M%S")), "yaml")`.

- [ ] **Step 1: Write the failing tests in `src/cmd/vocab_apply.rs`**

Change the test `run` helper to pass `backups = dir/backups` and drop `bak()`. Tests:

```rust
#[test]
fn write_keeps_timestamped_backup_of_old_file() {
    let (dir, path) = setup();
    run(&path, "{action: add, canonical: rauc, kind: tool}", "", false).unwrap();
    let backups: Vec<_> = fs::read_dir(dir.path().join("backups")).unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
    assert_eq!(backups.len(), 1);
    let name = &backups[0];
    assert!(name.starts_with("vocab-") && name.ends_with(".yaml") && name.len() == "vocab-YYMMDD_HHMMSS.yaml".len(), "{name}");
    assert_eq!(fs::read_to_string(dir.path().join("backups").join(name)).unwrap(), VOCAB);
}

#[test]
fn two_writes_in_one_second_keep_both_backups() {
    let (dir, path) = setup();
    run(&path, "{action: add, canonical: rauc, kind: tool}", "", false).unwrap();
    run(&path, "{action: add, canonical: yocto, kind: tool}", "", false).unwrap();
    assert_eq!(fs::read_dir(dir.path().join("backups")).unwrap().count(), 2);
}

#[test]
fn dry_run_writes_no_backup() {
    let (dir, path) = setup();
    run(&path, "{action: add, canonical: rauc, kind: tool}", "", true).unwrap();
    assert!(!dir.path().join("backups").exists());
}
```

(Use canonical names valid for the test `VOCAB`; the existing tests show valid lines.) Existing tests that checked `vocab.yaml.bak` switch to the backups folder. In `src/stage.rs` add `unique_path_uses_extension_and_counter`: create `d/a.yaml`, assert `unique_path(d, "a", "yaml") == d/a_2.yaml`.

- [ ] **Step 2: Run tests to verify they fail**

Run: `cargo test vocab_apply stage`
Expected: compile errors (`unique_path`, `execute` arity).

- [ ] **Step 3: Implement**

`unique_path` in `stage.rs` (update its doc: used for notes, dumps, backups); `backup_vocab` as in Interfaces; in `execute` replace the `.bak` write with `let bak = backup_vocab(backups, &old_text)?;` before `new.save`, keep the `Written … (old file: …)` message with the backup path. `run` computes `backups = pick(None, cfg.paths.backups.clone(), cfg.at(defaults::BACKUPS))`. `cmd/mod.rs`: `Command::VocabApply(cmd) => cmd.run(vocab, vocab_path, cfg)`. Module doc: `.bak` → `.kb-meta/vocab/backups/vocab-YYMMDD_HHMMSS.yaml`.

- [ ] **Step 4: Run tests to verify they pass**

Run: `cargo test`
Expected: all pass.

- [ ] **Step 5: Commit**

```bash
git add src/
git commit -m "vocab-apply: timestamped backups in .kb-meta/vocab/backups"
```

---

### Task 4: `okf-meta init` with the commented example config

**Files:**
- Create: `src/cmd/init.rs`
- Modify: `src/cmd/mod.rs` (variant, re-export)
- Modify: `src/config.rs` (`example_config`)
- Modify: `src/main.rs` (run `init` before loading config/vocab; parse test)

**Interfaces:**
- Consumes: `ConfigFile::effective_with`, `Effective.help`, `META_DIR`, `CONFIG_FILE`, `defaults::INBOX` (Task 1).
- Produces:
  - `config::example_config() -> String`: built from `ConfigFile::default().effective_with(|_| None)`; top-level `vocab` first, then per section an uncommented `[section]` header; each key as a `# <help>` line followed by `# <name> = <default>` (unset keys: `# <name> = (unset)`). Header comment: what the file is, precedence rule, "relative paths are relative to the knowledge-base root".
  - `cmd::Init` (`#[derive(Args)] pub struct Init {}`), `Init::run(self, root: &Path) -> Result<()>`, `Init::execute(self, root: &Path, out: &mut dyn Write) -> Result<()>`.
  - `Command::Init(Init)` with doc `Create .kb-meta/ with an example config.toml, and inbox/`.

- [ ] **Step 1: Write the failing tests**

In `src/config.rs`:

```rust
#[test]
fn example_config_parses_and_names_every_key() {
    let text = example_config();
    // All commented out: parses to an empty config.
    let c = ConfigFile::parse(&text, Path::new("/kb")).unwrap();
    assert!(c.paths.inbox.is_none() && c.llm.endpoint.is_none());
    for e in ConfigFile::default().effective_with(|_| None) {
        let name = e.key.rsplit('.').next().unwrap();
        assert!(text.contains(&format!("# {name} =")), "missing {}", e.key);
    }
    assert!(text.contains("# inbox = \"inbox\""), "{text}");
}

#[test]
fn example_config_uncommented_is_valid() {
    // Uncommenting every key line must give a file the parser accepts
    // (catches a typo in a key or a badly quoted default).
    let text: String = example_config().lines()
        .map(|l| match l.strip_prefix("# ") {
            Some(kv) if kv.contains(" = ") && !kv.contains("(unset)") => kv.to_string(),
            _ => l.to_string(),
        })
        .collect::<Vec<_>>().join("\n");
    ConfigFile::parse(&text, Path::new("/kb")).unwrap();
}
```

In `src/cmd/init.rs`:

```rust
#[test]
fn creates_meta_config_and_inbox() {
    let tmp = TempDir::new("init");
    let mut out = Vec::new();
    Init {}.execute(tmp.path(), &mut out).unwrap();
    assert_eq!(fs::read_to_string(tmp.path().join(".kb-meta/config.toml")).unwrap(), example_config());
    assert!(tmp.path().join("inbox").is_dir());
    ConfigFile::load(tmp.path()).unwrap();
}

#[test]
fn never_overwrites() {
    let tmp = TempDir::new("init-twice");
    tmp.write(".kb-meta/config.toml", "[llm]\nmodel = \"mine\"\n");
    let mut out = Vec::new();
    Init {}.execute(tmp.path(), &mut out).unwrap();
    assert_eq!(fs::read_to_string(tmp.path().join(".kb-meta/config.toml")).unwrap(), "[llm]\nmodel = \"mine\"\n");
    let out = String::from_utf8(out).unwrap();
    assert!(out.contains("skipped") && out.contains("config.toml"), "{out}");
}
```

In `src/main.rs` `every_subcommand_parses` add `&["okf-meta", "init"]` and `&["okf-meta", "--root", "/kb", "init"]`.

- [ ] **Step 2: Run tests to verify they fail**

Run: `cargo test`
Expected: compile errors (`example_config`, `Init`).

- [ ] **Step 3: Implement**

- `example_config()` in `config.rs` as described in Interfaces.
- `Init::execute`: `create_dir_all(root/.kb-meta)`; write `config.toml` only if absent (`created .kb-meta/config.toml` / `skipped .kb-meta/config.toml (exists)`); `create_dir_all(root/inbox)` reporting `created inbox/` or `skipped inbox/ (exists)`; finally print a hint: `copy prompt.md and schema.yaml into .kb-meta/pipeline/, vocab.yaml and tag_audit_prompt.md into .kb-meta/vocab/`.
- `main`: after `Cli::parse()`, `if let cmd::Command::Init(init) = cli.command { return init.run(&cli.root); }` before `ConfigFile::load` (init must work without `.kb-meta/` and without a vocabulary). `Command::run` gets an `Init(_) => unreachable!("handled in main")` arm.

- [ ] **Step 4: Run tests to verify they pass**

Run: `cargo test && cargo clippy --all-targets`
Expected: all pass, no new warnings.

- [ ] **Step 5: Commit**

```bash
git add src/
git commit -m "init: create .kb-meta/ with commented example config and inbox/"
```

---

### Task 5: Move this repo's knowledge base into the new layout

**Files:**
- Move (git): `okf-meta.toml` → `.kb-meta/config.toml`; `prompt.md`, `schema.yaml` → `.kb-meta/pipeline/`; `vocab.yaml`, `tag_audit_prompt.md` → `.kb-meta/vocab/`
- Move (untracked, plain `mv`): `raw/` → `inbox/`; `stage/new_terms.jsonl` → `.kb-meta/vocab/new_terms.jsonl`; `stage/tag_audit_request.md` → `.kb-meta/vocab/` if present
- Delete: `vocab.yaml.bak`
- Modify: `.gitignore`
- Modify: `src/vocab.rs` tests `shipped_vocab_renders_and_reloads`, `shipped_schema_has_tags_only`, `shipped_vocab_loads`
- Modify: `src/pipeline.rs` tests (`raw/doc.md` → `inbox/doc.md`), `src/archive.rs` tests (`raw` → `inbox`)

**Interfaces:**
- Consumes: everything above; the binary must run against this repo afterwards.

- [ ] **Step 1: Move files**

```bash
mkdir -p .kb-meta/pipeline .kb-meta/vocab
git mv okf-meta.toml .kb-meta/config.toml
git mv prompt.md schema.yaml .kb-meta/pipeline/
git mv vocab.yaml tag_audit_prompt.md .kb-meta/vocab/
mv raw inbox
mv stage/new_terms.jsonl .kb-meta/vocab/new_terms.jsonl
[ -f stage/tag_audit_request.md ] && mv stage/tag_audit_request.md .kb-meta/vocab/
rm vocab.yaml.bak
```

Check `.kb-meta/config.toml`: it has no path keys today; if any relative paths were added, rewrite them root-relative.

- [ ] **Step 2: Update `.gitignore`** to exactly:

```
/target
/stage
/inbox
/.kb-meta/pipeline/dumps
/.kb-meta/vocab/backups
```

- [ ] **Step 3: Point the three `src/vocab.rs` tests at `.kb-meta/`**

`CARGO_MANIFEST_DIR` join `.kb-meta/vocab/vocab.yaml`; `include_str!("../.kb-meta/pipeline/schema.yaml")`; `include_str!("../.kb-meta/vocab/vocab.yaml")`. Rename `raw` test folders in `pipeline.rs`/`archive.rs` to `inbox` (behaviour unchanged).

- [ ] **Step 4: Verify**

Run: `cargo test && cargo run -q -- config && cargo run -q -- prepare > /dev/null && cargo run -q -- --root /tmp config`
Expected: tests pass; `config` prints `# root: .` and `# config: ./.kb-meta/config.toml` with `model = "default"  # file`; `prepare` exits 0; the last command fails with `no .kb-meta/ in /tmp; run 'okf-meta init' or pass --root`.

- [ ] **Step 5: Update older docs that would mislead**

In `docs/superpowers/specs/2026-12-12-config-file-design.md` add one line at the top: `> Superseded in part by 2026-12-14-kb-meta-folder-design.md (file location, --config, path resolution).` No other doc edits.

- [ ] **Step 6: Commit**

```bash
git add -A .kb-meta .gitignore src docs
git commit -m "move this KB into .kb-meta/, raw/ -> inbox/"
```

---

### Task 6: Split the sources into `pipeline/` and `vocab/`

Pure move, no behaviour change (spec, "Source layout").

**Files:**
- Move: `src/pipeline.rs` → `src/pipeline/mod.rs`; `src/{archive,digest,dump,llama,stage}.rs` → `src/pipeline/`
- Move: `src/vocab.rs` → `src/vocab/mod.rs`; `src/mention.rs` → `src/vocab/mention.rs`; `src/tag_audit/` → `src/vocab/tag_audit/`; `src/vocab_apply/` → `src/vocab/apply/`
- Modify: `src/main.rs` (mod list), `src/pipeline/mod.rs` and `src/vocab/mod.rs` (`pub mod` lines), every `use crate::…` path, `src/cmd/*.rs` imports

**Interfaces:**
- Produces: paths `crate::pipeline::{archive, digest, dump, llama, stage}`, `crate::vocab::{mention, tag_audit, apply}`; the items in them keep their names. `main.rs` declares only `cmd`, `config`, `pipeline`, `search`, `test_util`, `vocab`.

- [ ] **Step 1: Move with `git mv`** (keeps history)

```bash
mkdir -p src/pipeline src/vocab
git mv src/pipeline.rs src/pipeline/mod.rs
git mv src/archive.rs src/digest.rs src/dump.rs src/llama.rs src/stage.rs src/pipeline/
git mv src/vocab.rs src/vocab/mod.rs
git mv src/mention.rs src/vocab/mention.rs
git mv src/tag_audit src/vocab/tag_audit
git mv src/vocab_apply src/vocab/apply
```

- [ ] **Step 2: Fix module declarations and imports**

Add `pub mod archive; pub mod digest; pub mod dump; pub mod llama; pub mod stage;` to `src/pipeline/mod.rs` and `pub mod apply; pub mod mention; pub mod tag_audit;` to `src/vocab/mod.rs`; rewrite `use crate::stage` → `use crate::pipeline::stage`, `crate::vocab_apply` → `crate::vocab::apply`, `crate::tag_audit` → `crate::vocab::tag_audit`, `crate::mention` → `crate::vocab::mention`, etc. In `src/vocab/mod.rs` tests the `include_str!` paths gain one `../`: `include_str!("../../.kb-meta/vocab/vocab.yaml")`, `include_str!("../../.kb-meta/pipeline/schema.yaml")`.

- [ ] **Step 3: Verify**

Run: `cargo test && cargo clippy --all-targets && cargo run -q -- config > /dev/null`
Expected: same test count as before the task, all pass, no new warnings.

- [ ] **Step 4: Commit**

```bash
git add -A src
git commit -m "split sources into pipeline/ and vocab/ modules"
```
