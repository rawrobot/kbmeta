# Named Prompts Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** `run --prompt <alias>` picks a system prompt from a `[prompts]` alias list in `config.toml`.

**Architecture:** `ConfigFile` gains a `prompts` map (alias → root-resolved path) and one lookup method; `Run::settings` resolves the alias to a path (and so becomes fallible). Everything after `RunSettings.prompt` is unchanged.

**Tech Stack:** Rust 2024, clap 4, serde/toml.

**Spec:** `docs/superpowers/specs/2026-12-14-named-prompts-design.md`

## Global Constraints

- `[prompts]`: `alias = "path"`, paths resolved against the KB root like every config path.
- Alias used: `--prompt <alias>` > `run.prompt` > `default`.
- No `[prompts]` section (or an empty one) = built-in list `{ default = ".kb-meta/pipeline/prompt.md" }`. A non-empty section replaces the built-in list (no merging).
- Unknown alias error, aliases sorted: `prompt "<alias>" not in [prompts]; known: <a>, <b>`.
- `paths.prompt` and path-valued `--prompt` are removed (`paths.prompt` in a file is now an unknown-key error).
- One schema for all prompts; tag-audit prompt unchanged.
- Keep `[llm]` and `search` untouched (next steps add run engines and search activities).

## Review Focus

1. A config that still has `paths.prompt` must fail loudly as an unknown key, not be silently ignored — test in Task 1.
2. `run.prompt` naming an alias absent from `[prompts]` must give the "known: …" error, not a file-read error — test in Task 1.
3. `[prompts]` with relative and absolute paths: relative ones join the root, absolute ones stay — test in Task 1.
4. The example config written by `init` must still parse when every example line is uncommented — existing test extended in Task 1.
5. A KB with no `[prompts]` section must behave exactly as before (`.kb-meta/pipeline/prompt.md`) — test in Task 1.

---

### Task 1: `[prompts]` aliases and `run --prompt <alias>`

**Files:**
- Modify: `src/config.rs` (`ConfigFile`, `PathsSection`, `RunSection`, `defaults`, `parse`, new methods, `effective_with`, `example_config`, tests)
- Modify: `src/cmd/run.rs` (`Run.prompt`, `settings`, `Run::run`, tests)
- Modify: `src/cmd/config.rs` (`render`, test)
- Modify: `src/main.rs` (parse test)

**Interfaces:**
- Produces:
  - `defaults::PROMPT_ALIAS: &str = "default"`; `defaults::PROMPT` stays `.kb-meta/pipeline/prompt.md` (path of the built-in alias).
  - `ConfigFile.prompts: BTreeMap<String, PathBuf>` (`#[serde(default)]`), relative values joined to `root` in `parse`.
  - `RunSection.prompt: Option<String>`; `PathsSection.prompt` removed.
  - `ConfigFile::prompt_list(&self) -> BTreeMap<String, PathBuf>` — the file's map if non-empty, else `{PROMPT_ALIAS: self.at(defaults::PROMPT)}`.
  - `ConfigFile::prompt_path(&self, alias: &str) -> Result<PathBuf>` — lookup in `prompt_list()`, else the exact error from Global Constraints.
  - `Run.prompt: Option<String>` (`-p, --prompt <ALIAS>`); `Run::settings(self, cfg: &ConfigFile) -> Result<RunSettings>`; `RunSettings.prompt: PathBuf` unchanged.

- [ ] **Step 1: Write the failing tests in `src/config.rs`**

```rust
#[test]
fn prompts_default_to_builtin_alias() {
    let c = ConfigFile::parse("", Path::new("/kb")).unwrap();
    assert_eq!(c.prompt_path("default").unwrap(), PathBuf::from("/kb/.kb-meta/pipeline/prompt.md"));
}

#[test]
fn prompts_section_replaces_builtin_and_resolves_against_root() {
    let c = ConfigFile::parse("[prompts]\ntech = \"p/tech.md\"\nabs = \"/x/a.md\"\n", Path::new("/kb")).unwrap();
    assert_eq!(c.prompt_path("tech").unwrap(), PathBuf::from("/kb/p/tech.md"));
    assert_eq!(c.prompt_path("abs").unwrap(), PathBuf::from("/x/a.md"));
    assert_eq!(
        c.prompt_path("default").unwrap_err().to_string(),
        "prompt \"default\" not in [prompts]; known: abs, tech"
    );
}

#[test]
fn paths_prompt_key_is_rejected() {
    assert!(ConfigFile::parse("[paths]\nprompt = \"p.md\"\n", Path::new("")).is_err());
}
```

In `FULL`: drop `prompt = "p.md"` from `[paths]`, add `prompt = "tech"` under `[run]` and a `[prompts]\ntech = "t.md"` section; in `full_file_sets_every_key` replace the `paths.prompt` assert with `c.run.prompt.as_deref() == Some("tech")` and `c.prompt_path("tech") == /kb/t.md`. In `config_paths_resolve_against_root_not_meta_dir` use `[prompts]\nmine = ".kb-meta/p.md"` and assert `prompt_path("mine")`. In `meta_dir_without_config_is_all_defaults` assert `c.prompt_path("default")` instead of `c.at(defaults::PROMPT)`. In `effective_reports_source` assert `get("run.prompt").value.as_deref() == Some("\"default\"")` and that no key `paths.prompt` exists. In `example_config_uncommented_is_valid` add `assert_eq!(c.prompt_path("tech").unwrap(), PathBuf::from("/kb/.kb-meta/pipeline/prompts/tech.md"))`.

- [ ] **Step 2: Write the failing tests in `src/cmd/run.rs`, `src/cmd/config.rs`, `src/main.rs`**

`run.rs` (every existing `.settings(&cfg)` / `.settings(&ConfigFile::default())` call becomes `.settings(..).unwrap()`; the `[paths] prompt` line in `every_config_key_reaches_settings` moves to `[run] prompt = "t"` + `[prompts] t = "p.md"`, assertion unchanged `/kb/p.md`):

```rust
#[test]
fn prompt_flag_beats_run_prompt_beats_default() {
    let cfg = ConfigFile::parse("[run]\nprompt = \"a\"\n[prompts]\na = \"a.md\"\nb = \"b.md\"\n", Path::new("/kb")).unwrap();
    assert_eq!(parse_run(&[]).settings(&cfg).unwrap().prompt, PathBuf::from("/kb/a.md"));
    assert_eq!(parse_run(&["--prompt", "b"]).settings(&cfg).unwrap().prompt, PathBuf::from("/kb/b.md"));
}

#[test]
fn unknown_prompt_alias_is_error() {
    let cfg = ConfigFile::parse("[prompts]\na = \"a.md\"\n", Path::new("/kb")).unwrap();
    let err = parse_run(&["-p", "zz"]).settings(&cfg).unwrap_err().to_string();
    assert_eq!(err, "prompt \"zz\" not in [prompts]; known: a");
}
```

`config.rs` `renders_sections_and_sources`: assert text contains `"\n[prompts]\ndefault = \"/kb/.kb-meta/pipeline/prompt.md\"  # default\n"`; a second render with `[prompts]\nt = \"t.md\"` contains `t = "/kb/t.md"  # file`.

`main.rs` `every_subcommand_parses`: add `&["okf-meta", "run", "--prompt", "tech"]`.

- [ ] **Step 3: Run tests to verify they fail**

Run: `cargo test`
Expected: compile errors (`prompt_path`, `prompts`, `RunSection.prompt`, `settings` not a `Result`).

- [ ] **Step 4: Implement**

- `config.rs`: fields and methods per Interfaces; `parse` joins relative `prompts` values to `root`; `effective_with` drops `paths.prompt`, adds `run.prompt` (default `"default"`, help `alias from [prompts] used when run gets no --prompt`); `example_config` ends with an uncommented `[prompts]` header, a help comment (`alias = "path"; without this section: default = ".kb-meta/pipeline/prompt.md"`) and two commented lines `# tech = ".kb-meta/pipeline/prompts/tech.md"`, `# article = ".kb-meta/pipeline/prompts/article.md"`. Module doc: mention `[prompts]`.
- `run.rs`: `Run.prompt` help `Prompt alias from [prompts] [config: run.prompt; default: default]`; `settings` returns `Result`, `prompt: cfg.prompt_path(&pick(self.prompt, cfg.run.prompt.clone(), defaults::PROMPT_ALIAS.into()))?`; `Run::run` uses `self.settings(cfg)?.run(vocab)`.
- `cmd/config.rs::render`: after the effective keys, `\n[prompts]\n` then each `prompt_list()` entry as `alias = "path"  # file|default` (file when the config's map is non-empty).

- [ ] **Step 5: Run tests and lints**

Run: `cargo fmt && cargo test && cargo clippy --all-targets && cargo run -q -- config | tail -4`
Expected: all pass, no warnings; output ends with `[prompts]` / `default = "./.kb-meta/pipeline/prompt.md"  # default`.

- [ ] **Step 6: Commit**

```bash
git add src docs/superpowers/plans/2026-12-14-named-prompts.md
git commit -m "run: named prompts via [prompts] aliases and --prompt <alias>"
```
