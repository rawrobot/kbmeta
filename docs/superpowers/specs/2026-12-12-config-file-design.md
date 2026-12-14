# Config file (`okf-meta.toml`) — design

> Superseded in part by 2026-12-14-kb-meta-folder-design.md (file location, --config, path resolution).

## Why

`run` has ~15 flags, `ingest` repeats stage/queue paths, and `tag-audit`
will add more. Typing them every time is error-prone; a run should be
reproducible from one file kept next to the KB.

## Goals

- One optional TOML file holds every setting a flag can set.
- Precedence, highest first: **CLI flag > env var > config file > built-in default**.
- Same behaviour as today when no config file exists.
- Typos in the file are errors, not silently ignored.

## Non-goals

- No secrets in the file: the API key stays in an env var.
- No per-project inheritance / merging several config files.
- No interactive editing.

## Approaches considered

1. **Clap fields become `Option<T>`, merge in one `Settings` type (picked).**
   Clap already resolves "flag or env" (`env = ...`); a `None` then falls back
   to the file, then to the default. Simple, explicit, testable.
2. Keep clap defaults and compare against them to guess "not given".
   Rejected: a user who passes the default value explicitly would be
   overridden by the file.
3. Layered config crate (`figment`, `config`). Rejected: extra dependency and
   magic for ~20 keys.

## File

Looked up as `./okf-meta.toml`; `--config <path>` (global flag) picks another.
Missing default file = fine (all defaults). Missing `--config` file = error.

```toml
vocab = "vocab.yaml"

[llm]
endpoint = "http://127.0.0.1:1234"
model = "default"
timeout = 600            # seconds, 0 = no limit
no_think = true
api_key_env = "LLAMA_API_KEY"   # name of the env var, never the key

[paths]
schema = "schema.yaml"
prompt = "prompt.md"
stage = "./stage"
queue = "./stage/new_terms.jsonl"
archive = "./processed"  # optional

[run]
max_chars = 8000
vocab_hint = false
dump_requests = false

[tag_audit]                 # used by tag-audit (separate design)
max_chars = 30000
prompt = "tag_audit_prompt.md"
output = "./stage/tag_audit_request.md"
```

Every key is optional. Unknown keys and sections fail to load
(`#[serde(deny_unknown_fields)]`) with the file name in the error.

Per-invocation flags stay CLI-only: `--input`, `--doc`, `--response`,
`--force`.

## Code shape

- New `src/config.rs`: `ConfigFile` (serde, all `Option`), `ConfigFile::load(path, explicit)`.
- Each command's clap struct: defaults removed, fields `Option<T>`.
- Each command gets `fn settings(self, &ConfigFile) -> XxxSettings` that does
  `cli.or(file).unwrap_or(DEFAULT)`; the rest of the command uses only the
  resolved settings. Defaults live in one place per key (consts).
- `bool` flags: CLI can only switch on (`--no-think`); the file can set true
  or false. (Turning a file `true` off from CLI is not needed now.)
- Keys must not drift: a test loads a config file that sets every key and
  checks each lands in the resolved settings; a test checks a flag beats the file.

## Calls I made (check these)

- **Relative paths in the file resolve against the file's own folder**, not
  the current directory, so `okf-meta --config ~/kb/okf-meta.toml run ...`
  works from anywhere. CLI paths stay relative to the current directory.
- `okf-meta config` subcommand prints the effective settings (as TOML, with a
  comment per key saying where the value came from: flag / env / file /
  default). Cheap, and it answers "why did it use that endpoint?".
- File name `okf-meta.toml` matches the clap command name.
- New dependency: `toml`.

## Left to the builder

Exact field names inside the settings structs, error wording, test layout.
