# opencode engine for `run`

Follows `2026-12-12-cli-backends-design.md`, which planned codex and opencode
backends. codex shipped as `--engine codex` (`src/pipeline/codex.rs`); this adds
opencode the same way.

## Why

Use free/open models through opencode (e.g. `opencode/deepseek-v4.1-flash-free`):
faster than the local llama-server, bigger context, and no drain on the small
codex subscription. No provider login is needed: opencode's free models work
as installed.

## Goals

- `run --engine opencode [-m provider/model]`, also `llm.engine = "opencode"`.
- Everything after "get JSON from the model" unchanged (vocab, staging,
  duplicate skip, archive).

## Non-goals

- No trait refactor, no generic command template: one more `Engine` variant,
  like `Codex`.
- No timeout for opencode in this change (codex has none either).
- Bigger context is not automatic: digest still applies; use
  `--max-chars N` (or `0`) for opencode runs.

## Anti-goals

- The agent changes files or runs commands on the machine.
- Invalid metadata staged silently.

## Approaches

| | Approach | Trade-off | Verdict |
|---|---|---|---|
| A | `opencode run` per note, like codex | Works now, no key; JSON shape from prompt only | **Picked** |
| B | llama engine pointed at OpenCode Zen's OpenAI-compatible API | Little code, strict schema; needs a Zen API key, `json_schema` support for free models unverified | Later, if A's answers are unreliable |

## Design

`src/pipeline/opencode.rs`, `OpenCode { model: Option<String> }`, same shape as
`Codex`. Per note:

1. Fresh empty scratch folder (as codex); opencode runs there.
2. Command: `opencode run --archived --agent plan [-m MODEL]`, cwd = scratch
   folder, prompt on **stdin** (verified with v2.6.6; avoids argv size limits).
   `--agent plan` is opencode's read-only agent; no `--auto`.
3. Prompt: system prompt + the JSON schema + "answer with only the JSON object"
   + `--- DOCUMENT ---` + note.
4. Answer = stdout (verified: stdout holds only the answer; banner goes to
   stderr). Non-zero exit: error with stderr tail, as codex.
5. Delete the scratch folder.

Parsing: existing `LlmResponse::parse` (strips code fences); a reply that
misses fields fails that note with a clear error.

Wiring: `Engine::OpenCode`, `LlmEngine::Opencode` in `run.rs`, engine name
check, config docs (`llm.engine` help text), `-m` goes to opencode only when
given (like codex: `llm.model` stays llama's).

## Testing

- Args: exact command line, `-m` only when set.
- Prompt contains schema and marked document.
- Engine flag/config parsing accepts `opencode`.
- Manual smoke run with a free model on a sample note.

## Left to the builder

Exact prompt wording; whether to share the scratch-folder helper with codex.
