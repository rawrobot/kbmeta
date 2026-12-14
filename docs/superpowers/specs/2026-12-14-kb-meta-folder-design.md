# Knowledge-base metadata folder (`.kb-meta/`) — design

## Why

Durable state is scattered across files that are either disposable or just
clutter:

- Config, prompts, schema and vocabulary sit loose in the current directory
  (`okf-meta.toml`, `prompt.md`, `tag_audit_prompt.md`, `schema.yaml`,
  `vocab.yaml`, `vocab.yaml.bak`), mixed with whatever else lives there
  (in this repo: the Rust sources).
- `stage/` holds staged notes, which are output meant to be reviewed and then
  removed, **and** `new_terms.jsonl`, `tag_audit_request.md` and the
  `--dump-requests` files. Clearing `stage/` by mistake loses the queue of
  vocabulary candidates.

The user thinks in terms of a **knowledge base** (KB); OKF is the format the
KB is stored in. So the folder carries the KB name (`.kb-meta`), and the binary
keeps its name (`okf-meta`).

## Goals

- One folder, `.kb-meta/`, in the KB root holds everything durable: config,
  prompts, schema, vocabulary, vocab backups, the new-terms queue, the
  tag-audit request and request dumps.
- `stage/` holds only disposable output: deleting it loses nothing that can't
  be regenerated.
- Every path is settable in the config; the tool ships a good, fully commented
  example config.
- One global option selects the KB: `--root <dir>`.
- The input folder is called `inbox` (was `raw`) and has a default, so `run`
  no longer needs `--input`.
- Each vocab write keeps a timestamped backup (useful during development).

## Non-goals

- No user-level config (`~/.config/...`): a user can have several KBs with
  different kinds of content, each fully self-contained.
- No automatic backup pruning or count limit — delete old backups by hand.
  Keep the tool simple.
- No searching parent folders for `.kb-meta/` (git-style): it is surprising
  when run from the wrong tree, and `--root` covers the need.
- No automatic migration of an old layout.

## Anti-goals

- A command silently running with defaults against the wrong folder because
  `.kb-meta/` wasn't found. Missing `.kb-meta/` must be a clear error.
- An example config that drifts from the settings the code really reads.

## Approaches considered

- **A. KB root = current directory, or `--root` (picked).** The tool looks
  only at `<root>/.kb-meta/`. Relative paths in the config resolve against the
  root. `init` writes the example config. Simple and predictable.
- B. Search upward through parent folders like git. Rejected: extra logic, and
  from inside the wrong tree it quietly uses another KB's config.
- C. No `init`; ship `examples/.kb-meta/` in the repo for users to copy.
  Rejected: the example drifts from the code, and setting up a new KB is a
  manual copy.

## Decided

### Layout

```
<root>/
  .kb-meta/
    config.toml              settings (all keys optional)
    pipeline/                note processing (`run`, `ingest`, `prepare`)
      prompt.md              system prompt for `run`
      schema.yaml
      dumps/reqYYMMDD_HHMMSS.md
    vocab/                   vocabulary review cycle (queue, audit, apply)
      vocab.yaml
      new_terms.jsonl        vocabulary candidate queue (moved out of stage/)
      tag_audit_prompt.md    prompt for `tag-audit`
      tag_audit_request.md   `tag-audit` output
      backups/vocab-YYMMDD_HHMMSS.yaml
  inbox/                     input notes (was raw/)
  stage/                     staged notes only — disposable
  archive/                   optional, only when paths.archive is set
```

### Finding the KB

- Root = `--root <dir>` (global flag), else env `KB_META_ROOT`, else the
  current directory.
- The config file is always `<root>/.kb-meta/config.toml`. `--config` is
  removed.
- If `<root>/.kb-meta/` does not exist, every command except `init` fails
  with: `no .kb-meta/ in <root>; run 'okf-meta init' or pass --root`.
- `config.toml` inside an existing `.kb-meta/` is optional (missing = all
  defaults).

### Path resolution

- Relative paths **in the config file** resolve against the root (not the
  config file's folder, as today). So `inbox = "inbox"`,
  `prompt = ".kb-meta/pipeline/prompt.md"`.
- Relative paths **on the command line** stay relative to the current
  directory (normal shell behaviour).
- Built-in defaults are root-relative.

### Settings and defaults

Precedence unchanged: CLI flag > env var > config file > built-in default.

| Key | Default | Note |
|---|---|---|
| `vocab` | `.kb-meta/vocab/vocab.yaml` | |
| `paths.inbox` | `inbox` | **new**; default for `run --input` |
| `paths.stage` | `stage` | |
| `paths.archive` | unset | |
| `paths.schema` | `.kb-meta/pipeline/schema.yaml` | |
| `paths.prompt` | `.kb-meta/pipeline/prompt.md` | |
| `paths.queue` | `.kb-meta/vocab/new_terms.jsonl` | moved out of stage |
| `paths.dumps` | `.kb-meta/pipeline/dumps` | **new**; was the stage folder |
| `paths.backups` | `.kb-meta/vocab/backups` | **new** |
| `tag_audit.prompt` | `.kb-meta/vocab/tag_audit_prompt.md` | |
| `tag_audit.output` | `.kb-meta/vocab/tag_audit_request.md` | |

`[llm]`, `[run]` and the remaining `[tag_audit]` keys are unchanged.
`run --input` becomes optional and falls back to `paths.inbox`.

### Vocab backups

Before `vocab-apply` (and any other command that rewrites the vocabulary)
writes it, the current file is copied to
`<backups>/vocab-YYMMDD_HHMMSS.yaml` (local time, same stamp style as request
dumps; on a name clash in the same second, add a suffix like the dumps do).
The folder is created on demand. This replaces `vocab.yaml.bak`. No pruning.

### `okf-meta init`

There is only one KB to test against for now, so **no default prompts,
schema or vocabulary are shipped** (no `defaults/` folder, nothing embedded
with `include_str!`). They may come later, when a second KB needs them.

- Creates `<root>/.kb-meta/` with only `config.toml`, and creates
  `<root>/inbox/`.
- `config.toml` is the "good example": every key present, commented out,
  with its default value and a one-line explanation, grouped by section. It
  is generated from the same key/default list `okf-meta config` uses, so it
  cannot drift from the code.
- Never overwrites: an existing file is skipped and reported.
- After `init`, the user copies in `prompt.md`, `schema.yaml`, `vocab.yaml`
  and `tag_audit_prompt.md` from an existing KB. A missing file gives the
  usual "Failed to read <path>" error naming the expected path.

### `okf-meta config`

Also prints the root and whether `.kb-meta/config.toml` was found (replaces
the current `# config: <path>` line).

### This repo

- The repo's working KB moves into the new layout (`git mv`): `prompt.md`,
  `schema.yaml` into `.kb-meta/pipeline/`; `vocab.yaml`,
  `tag_audit_prompt.md` into `.kb-meta/vocab/`; `okf-meta.toml` becomes `.kb-meta/config.toml`,
  `raw/` becomes `inbox/`, `stage/new_terms.jsonl` moves to
  `.kb-meta/vocab/new_terms.jsonl`. `vocab.yaml.bak` is deleted.
  `raw/sqlite_wal_test.md` was already dropped.
- `.gitignore`: `/inbox`, `/stage`, `/.kb-meta/pipeline/dumps`, `/.kb-meta/vocab/backups`
  (replacing `/raw` and `/vocab.yaml.bak`). The rest of `.kb-meta/` is
  tracked.
- Both tests in `src/vocab.rs` that read the repo's `vocab.yaml` (via
  `CARGO_MANIFEST_DIR` and via `include_str!("../vocab.yaml")`) point at
  `.kb-meta/vocab/vocab.yaml`. With one KB, checking that its live vocabulary
  loads is useful; revisit when shipped defaults appear.
- Test sources that use `raw/` as a folder name switch to `inbox/` for
  consistency.

### Source layout

The Rust sources mirror the same split (pure move, no behaviour change):

```
src/
  main.rs, config.rs, search.rs, test_util.rs
  cmd/                       one file per subcommand (unchanged)
  pipeline/                  mod.rs (was pipeline.rs), archive, digest, dump,
                             llama, stage
  vocab/                     mod.rs (was vocab.rs), mention,
                             tag_audit/ (was src/tag_audit/),
                             apply/ (was src/vocab_apply/)
```

`mention` goes under `vocab` (the vocabulary uses it; `stage` imports it from
there). `search` stays top-level: it reads staged notes through the
vocabulary and belongs to neither side.

## Left to the builder

- Module layout (e.g. a small `kb` module holding the root and resolving
  paths) and how settings structs receive the root.
- Exact wording of the commented example config and of messages.
- Whether `ingest`, `tag-audit`, `search` etc. need any change beyond the new
  defaults.
- Updating README/help text and older specs' references where they would now
  mislead.
