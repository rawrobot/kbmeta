# opencode engine Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** `kb-meta run --engine opencode [-m provider/model]` gets note metadata from `opencode run`.

**Architecture:** One more `Engine` variant beside `Codex`. `src/pipeline/opencode.rs` spawns `opencode run --archived --agent plan [-m MODEL]` per note in an empty scratch folder, prompt on stdin, answer from stdout. Parsing, staging, vocab stay unchanged.

**Tech Stack:** Rust 2024, clap 4 derive, anyhow, serde_json, `std::process::Command`.

**Spec:** `docs/superpowers/specs/2026-12-22-opencode-engine-design.md`

## Global Constraints

- Command line exactly: `opencode run --archived --agent plan [-m MODEL]`; never `--auto`.
- Prompt goes on stdin, never as an argv message.
- Working dir of opencode = fresh empty scratch folder, removed after the call.
- `-m` passed only when the user gave `--model`; `llm.model` stays llama's.
- No timeout, no trait refactor, no generic command template.
- Repo rules: read files with `rtk read`/`rtk grep`, edit with the Edit tool; no python scripts. Commits without Co-Authored-By trailer.

## Review Focus

- opencode not installed: error says to install it / put it on PATH, not a raw ENOENT. (Task 1, by code review; no test, PATH-dependent.)
- opencode exits 0 but prints nothing (bad model name, auth problem): error "opencode gave no answer" with stderr tail, not "Invalid LLM JSON". (Task 1 test on `answer_from`.)
- Model chats around the JSON: still fails that note with the existing parse error; nothing staged. (Existing `LlmResponse::parse` behavior; no new test.)
- Big note (60k+ chars): goes through stdin, not argv. (Task 1 args test asserts no message argument.)
- `--engine opencode` in config file (`llm.engine = "opencode"`) accepted, unknown names still rejected. (Task 2 test.)

---

### Task 1: `OpenCode` engine module

**Files:**
- Create: `src/pipeline/opencode.rs`
- Modify: `src/pipeline/codex.rs` (share scratch folder helper)
- Modify: `src/pipeline/mod.rs:11` (`pub mod opencode;`), `:41-66` (`Engine::OpenCode`)

**Interfaces:**
- Produces: `pub struct OpenCode`; `OpenCode::new(model: Option<String>) -> Self`; `OpenCode::generate_metadata(&self, system_prompt: &str, document: &str, schema: &Value) -> Result<String>`; `Engine::OpenCode(opencode::OpenCode)`.
- Changes: `codex::scratch_dir()` becomes `pub(super) fn scratch_dir(tool: &str) -> Result<PathBuf>`, folder name `kb-meta-{tool}-{pid}-{n}`; codex calls it with `"codex"`.

- [ ] **Step 1: Write the failing tests** in `src/pipeline/opencode.rs` `mod tests`:

```rust
#[test]
fn args_are_archived_read_only_agent_model_only_when_given() {
    assert_eq!(OpenCode::new(None).args(), ["run", "--archived", "--agent", "plan"]);
    assert_eq!(
        OpenCode::new(Some("opencode/x-free".into())).args(),
        ["run", "--archived", "--agent", "plan", "-m", "opencode/x-free"]
    );
}

#[test]
fn input_has_prompt_schema_rule_then_marked_document() {
    let s = OpenCode::input("P", "D", &serde_json::json!({"type": "object"}));
    assert!(s.starts_with("P\n"), "{s}");
    assert!(s.contains(r#"{"type":"object"}"#), "{s}");
    assert!(s.contains("only the JSON object"), "{s}");
    assert!(s.ends_with("\n\n--- DOCUMENT ---\nD"), "{s}");
}

#[test]
fn empty_stdout_is_no_answer_error_with_stderr_tail() {
    let err = answer_from(b"  \n", b"line1\nModel not found").unwrap_err().to_string();
    assert!(err.contains("opencode gave no answer"), "{err}");
    assert!(err.contains("Model not found"), "{err}");
    assert_eq!(answer_from(b"{\"a\":1}\n", b"").unwrap(), "{\"a\":1}\n");
}
```

- [ ] **Step 2: Run to see them fail**

Run: `cargo test opencode`
Expected: compile error (module/items missing).

- [ ] **Step 3: Implement `src/pipeline/opencode.rs`**

- `fn args(&self) -> Vec<String>`: as the test pins.
- `fn input(system_prompt: &str, document: &str, schema: &Value) -> String`: system prompt, then a line telling the model to answer with only the JSON object matching this schema (no prose, no code fence, no tools), then the compact schema JSON, then `DOC_MARKER` (`"\n\n--- DOCUMENT ---\n"`, same as codex) and the document.
- `fn answer_from(stdout: &[u8], stderr: &[u8]) -> Result<String>`: stdout as UTF-8 (lossy); if it trims to empty, `bail!("opencode gave no answer: {tail}")` with the last 5 stderr lines joined by ` | ` (same tail logic as codex).
- `generate_metadata`: `scratch_dir("opencode")`, spawn `opencode` with `args()`, `current_dir(dir)`, stdin/stdout/stderr piped; context on spawn `"Failed to start opencode (is it installed and on PATH?)"`; write `input(..)` to stdin and drop it; `wait_with_output`; non-zero exit → `bail!("opencode exited with {status}: {tail}")`; else `answer_from`. Always `remove_dir_all` the folder (as codex does).
- Module doc comment in the style of `codex.rs`, naming `--agent plan` as read-only and `--archived`.
- `mod.rs`: `pub mod opencode;`, variant `OpenCode(opencode::OpenCode)` with doc line, match arm in `Engine::generate_metadata`.

- [ ] **Step 4: Run tests**

Run: `cargo test` — Expected: all pass, including codex tests. `cargo clippy --all-targets` — no new warnings.

- [ ] **Step 5: Commit**

```bash
git add src/pipeline/opencode.rs src/pipeline/codex.rs src/pipeline/mod.rs
git commit -m "feat(run): opencode engine module"
```

### Task 2: Wire `--engine opencode` into `run`, config and README

**Files:**
- Modify: `src/cmd/run.rs` (`LlmEngine`, `--engine` help, `RunSettings`, `settings()`, engine match, test at `:529`)
- Modify: `src/config.rs:93` and `:352` (help texts)
- Modify: `README.md:39-43`, `:196-197`

**Interfaces:**
- Consumes: `OpenCode::new(model: Option<String>)`, `Engine::OpenCode` from Task 1.
- Changes: `RunSettings::codex_model` renamed `agent_model` (used by codex and opencode; doc: "`--model` from the command line only, for codex/opencode: llm.model belongs to llama").

- [ ] **Step 1: Extend the failing test** `engine_defaults_to_llama_flag_beats_config_unknown_is_error` (rename uses of `codex_model` to `agent_model`) and add:

```rust
let cfg = ConfigFile::parse("[llm]\nengine = \"opencode\"\n", Path::new("")).unwrap();
let s = parse_run(&["-m", "opencode/x-free"]).settings(&cfg).unwrap();
assert_eq!((s.engine.as_str(), s.agent_model.as_deref()), ("opencode", Some("opencode/x-free")));
assert_eq!(parse_run(&["--engine", "opencode"]).settings(&ConfigFile::default()).unwrap().engine, "opencode");
```

and change the possible-values assertion to `"possible values: llama, codex, opencode, reply"`.

- [ ] **Step 2: Run to see it fail**

Run: `cargo test engine_defaults` — Expected: FAIL (compile error on `agent_model` / invalid value `opencode`).

- [ ] **Step 3: Implement**

- `LlmEngine::Opencode` between `Codex` and `Reply`, `as_str` → `"opencode"`.
- Name check: `"llama" | "codex" | "opencode" | "reply"`, message `known: codex, llama, opencode, reply`.
- Engine match: `"opencode" => Engine::OpenCode(OpenCode::new(self.agent_model))`.
- `--engine` help: add `opencode (\`opencode run\`, its own default model unless --model is given, e.g. -m opencode/deepseek-v4.1-flash-free)`.
- `config.rs`: doc comment and `llm.engine` help text list `opencode (opencode run)`.
- README: one sentence after the codex one (`--engine opencode`, `-m provider/model`, raise `--max-chars` for bigger context) and a line in the command list: `kb-meta run --engine opencode       # \`opencode run\` instead of llama-server`.

- [ ] **Step 4: Run tests**

Run: `cargo test` — Expected: all pass. `cargo clippy --all-targets` — no new warnings.

- [ ] **Step 5: Smoke run with real opencode**

Copy one note from the inbox (or any small `.md`) into a scratch folder, then:
`cargo run -- run -i <scratch>/note.md --engine opencode -m opencode/deepseek-v4.1-flash-free`
Expected: note staged with type/title/description/tags/filename; no files changed in the scratch folder besides staging output. Report the per-note time.

- [ ] **Step 6: Commit**

```bash
git add src/cmd/run.rs src/config.rs README.md
git commit -m "feat(run): --engine opencode"
```
