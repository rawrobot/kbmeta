# CLI agent backends (codex, opencode)

## Why

The local LLM machine is too slow (Qwen3-4B on mistral.rs, ~8–11 tok/s decode).
The user has token subscriptions for codex and opencode and wants `run` to use
them so batches finish faster.

## Goals

- `run --backend llama|codex|opencode` (default `llama`, current behavior).
- Everything after "get JSON from the model" stays the same: vocab normalization,
  new-terms queue, staging, duplicate skip, archive, `--dump-requests`, `--timeout`.
- `--model` is passed through to the chosen tool.
- `run --no-think` for the llama backend: switch off hybrid-model thinking (Qwen3).
  Measured on the user's mistral.rs + Qwen3-4B: "Say OK" went from 91 to 21 tokens
  and from 7.9 s to 1.7 s.

## Non-goals (for this change)

- Running several documents at the same time: next step, separate change.
- Several documents in one call (dropped: one bad answer spoils the group).
- A generic user-defined command template (approach B), which can be added later
  as one more backend.

## Anti-goals (a failure even if it "works")

- The agent modifies files or runs commands on the user's machine.
- A run hangs forever (permission prompt, stuck agent).
- Invalid or incomplete metadata is staged silently.

## Approaches considered

| | Approach | Trade-off | Verdict |
|---|---|---|---|
| A | Built-in presets per tool | One flag, strict schema for codex; code must follow tool flag changes | **Picked** |
| B | Generic command template with `{schema}`/`{out}` placeholders | Any tool, no code change on flag drift; user writes and debugs the command line | Later, as an extra backend |
| C | Several documents per call | Saves startup; fragile, breaks per-doc duplicate check | Dropped |

## Design

**Interface.** New trait in `src/backend.rs`:

```rust
pub trait MetadataBackend {
    /// Raw model answer (expected to be the metadata JSON).
    fn generate_metadata(&self, system_prompt: &str, document: &str, schema: &Value) -> Result<String>;
    /// What would be sent, for `--dump-requests`: target (URL or command line) + body.
    fn describe_request(&self, system_prompt: &str, document: &str, schema: &Value) -> RequestPreview;
}
```

`LlamaServer` implements it unchanged. `Pipeline` holds `Box<dyn MetadataBackend>`.
`RequestDump` renders `RequestPreview` instead of calling `LlamaServer` directly.

**`CliAgent`** (`src/cli_agent.rs`): `kind: Codex | OpenCode`, `program`
(default `codex` / `opencode` on `PATH`, override with `--agent-bin`),
`model: Option<String>`, `timeout: Option<Duration>`.

Each call:

1. Creates a private temporary working folder. The agent runs **there**, never in
   the project, so it has no project files to read or change.
2. Builds one prompt: system prompt + JSON schema + strict instructions ("answer
   with only the JSON object, no prose, no code fences, do not use tools") +
   the document between clear delimiters.
3. Runs the tool with `std::process::Command` and the prompt on stdin (or in a file).
   stdout/stderr are read on threads (no pipe deadlock). On timeout the
   process is killed and the error names `--timeout`. A non-zero exit gives an
   error with the tail of stderr.
4. Deletes the temporary folder.

**codex** command:
`codex exec --skip-git-repo-check -s read-only --ephemeral --color never
-C <tmp> --output-schema <tmp>/schema.json -o <tmp>/answer.txt [-m MODEL] -`
with the prompt on stdin. The answer is read from `answer.txt`. `--output-schema`
gives strict, schema-shaped output, as llama-server's grammar does.

**opencode** command: `opencode run --archived [-m MODEL]`, run in `<tmp>`.
No schema support, so the shape comes from the prompt alone. How the prompt gets
in (stdin, `-f <tmp>/prompt.md`, or the message argument) is **verified with
the installed v2.4.5 first**. Message arguments are limited to 128 KiB on Linux,
so large documents must not go through argv. No `--auto`: permission requests
are not auto-approved. If that makes opencode block, the timeout kills it and
the error says so.

**`--no-think`** (llama backend only, step 1, independent of the rest): adds
`"enable_thinking": false` (mistral.rs) **and** `"chat_template_kwargs":
{"enable_thinking": false}` (llama.cpp / vLLM) to the request body. Verified that
the user's mistral.rs accepts both together (HTTP 200, no thinking). Off by default:
models without a thinking mode don't need it, and other servers may handle unknown
fields differently. Shown in `--dump-requests` like every other body field.

**Forgiving parsing** (all backends): `LlmResponse::parse` strips code fences
and, if needed, takes the text from the first `{` to its matching `}`. Prose
before or after the JSON no longer breaks ingest. Missing required fields
still fail with a clear error, so nothing invalid is staged.

**Flags** (`run`): `--backend`, `--agent-bin`. `--model` becomes optional:
llama falls back to `local-model`, and CLI backends pass `-m` only when it is
given (otherwise the tool's own default model). `--endpoint` / `--api-key`
apply to llama only. `--timeout` (default 600 s) applies to all backends.

## Testing

- `--no-think`: both fields present in the payload when set, absent when not.

- Command-line building per tool (exact args, `-m` only when set).
- Prompt building (schema and document included; document delimiters safe).
- Forgiving parser: fences, leading/trailing prose, nested braces, braces inside strings.
- End-to-end with a **fake agent**: a small shell script passed via `--agent-bin`
  that writes canned JSON (codex: to the `-o` file; opencode: to stdout). Cases:
  success, non-zero exit (stderr shown), and hang (killed by timeout).
- Manual smoke test with the real codex and opencode on `raw/sqlite_wal_test.md`.

## Left to the builder

Module layout details, the exact prompt wording, and the temp-folder naming.
