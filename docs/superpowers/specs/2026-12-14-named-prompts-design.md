# Named prompts for `run` — short design

## Why

One knowledge base may need several system prompts for `run` (e.g. one for
technical notes, one for articles). Today there is a single prompt file
(`paths.prompt`). The tool is personal first: keep it simple.

## Approaches

- A1. Folder is the list: `prompts/<name>.md`, the file name is the name.
  Rejected: fits one person's layout only; files can't live elsewhere.
- **A2. Prompts listed in `config.toml`, each under an alias (picked).**
  Any file anywhere; the config is the one place that says which prompts
  exist.

## Decided

- New `[prompts]` section: `alias = "path"`, paths relative to the KB root
  like every other config path.

  ```toml
  [run]
  prompt = "tech"        # alias used when --prompt is not given

  [prompts]
  tech    = ".kb-meta/pipeline/prompts/tech.md"
  article = ".kb-meta/pipeline/prompts/article.md"
  ```

- `run --prompt <alias>` picks one; without the flag `run.prompt` is used,
  default alias `default`.
- No `[prompts]` section: one built-in alias,
  `default = ".kb-meta/pipeline/prompt.md"`. So a KB with a single prompt
  needs no config, and this repo needs no file moves.
- A `[prompts]` section replaces the built-in list entirely (no merging).
- Unknown alias: error listing the known ones, e.g.
  `prompt "artcle" not in [prompts]; known: article, tech`.
  A known alias whose file is missing: the usual `Failed to read <path>`.
- `paths.prompt` and the old path-valued `--prompt` are removed.
- `okf-meta config` prints the `[prompts]` section (file or built-in) and
  `run.prompt`. The example config from `init` shows a commented
  `[prompts]` example.
- One schema for all prompts (`paths.schema`, unchanged). The tag-audit
  prompt is unaffected.

## Non-goals

Per-prompt schemas, prompt paths on the command line, picking a prompt
automatically per inbox subfolder, checking prompt files exist before
they're used.

## Left to the builder

Exact message wording; order of aliases in messages (sorted).
