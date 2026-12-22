# kb-meta

A small CLI that adds YAML frontmatter to Markdown notes with a local LLM,
keeps the tags inside a controlled vocabulary, and searches notes by that
metadata.

```
inbox/*.md ──run──▶ stage/*.md (frontmatter) ──search──▶ ranked notes
                         │
                         └─ unknown terms ─▶ review queue ─tag-audit─▶ LLM ─vocab-apply─▶ vocab.yaml
```

## Install

```
cargo build --release
cp target/release/kb-meta ~/.local/bin/
```

## Quick start

From the root of a new knowledge base:

```
kb-meta init
```

`init` creates `.kb-meta/config.toml` with a commented example of every
setting and creates `inbox/`. It does not ship a prompt, schema or vocabulary;
copy `prompt.md` and `schema.yaml` into `.kb-meta/pipeline/`, and
`vocab.yaml` and `tag_audit_prompt.md` into `.kb-meta/vocab/` from an existing
knowledge base. Then put Markdown notes in `inbox/` and run:

```
kb-meta run
kb-meta search "systemd service"
```

The default `run` engine is a local llama-server. Configure its endpoint in
`.kb-meta/config.toml` or with `LLAMA_ENDPOINT`. To use `codex exec`, set
`llm.engine = "codex"` or pass `--engine codex`. To use `opencode run` (e.g. a
free model: `--engine opencode -m opencode/deepseek-v4.1-flash-free`), set
`llm.engine = "opencode"` or pass `--engine opencode`; for bigger notes raise
`--max-chars`. To use a reply you got
elsewhere (e.g. a chat UI), save it as `note.json` next to `note.md` and pass
`--engine reply`.

## Workflow

kb-meta writes the metadata; `okf` (Open Knowledge Format toolkit) checks
and maintains the bundle (`kb/` is an OKF v0.3 bundle); Obsidian (or any
Markdown editor) is where you read and edit. One round:

```sh
kb-meta run                          # inbox/*.md -> stage/*.md, status: draft
okf validate stage                   # format check of the new notes
# read and fix the notes in stage/ (Obsidian)
kb-meta mark-verified stage/         # record your review (human-reviewed)
mv stage/*.md kb/<folder>/           # file them into the bundle
okf index kb                         # regenerate index.md files
okf validate kb && okf lint kb       # whole-bundle check
```

To normalize the tags of the whole bundle (see
[Vocabulary review](#vocabulary-review)), repeat until the review has
little left to say:

```sh
kb-meta tag-audit --from kb          # request from the notes themselves
# paste .kb-meta/vocab/tag_audit_request.md into a strong LLM, save reply.yaml
kb-meta vocab-apply reply.yaml
kb-meta retag kb && okf fmt -w kb    # apply the new vocabulary to the notes
```

Useful okf reports: `okf trust kb` (unverified / human-reviewed / stale
per note), `okf links kb` (broken links), `okf info kb` (summary).
Search skips the generated `index.md` files with
`[search] exclude = ["**/index.md"]` in `.kb-meta/config.toml`. In
Obsidian, turn off "Use [[Wikilinks]]" so links stay plain Markdown that
okf can follow.

## Knowledge-base layout

Run commands from the knowledge-base root (the folder that holds
`.kb-meta/`), or pass `--root <dir>` / set `KB_META_ROOT`.

```
.kb-meta/
  config.toml              settings (see `kb-meta config`)
  pipeline/prompt.md       default prompt sent with each note
  pipeline/schema.yaml     JSON schema of the LLM answer
  pipeline/prompts/        optional additional named prompts
  pipeline/dumps/          optional request dumps
  vocab/vocab.yaml         controlled tags, aliases and rejected terms
  vocab/new_terms.jsonl    review queue: candidates per note
  vocab/tag_audit_prompt.md rules for the vocabulary review
  vocab/backups/           vocabulary backups made by `vocab-apply`
inbox/                     raw notes to process
stage/                     processed notes with frontmatter
kb/                        optional notes searched by default
```

The `agent/search.md` instructions are optional and are included in this
repository under `.kb-meta/agent/`. Set `KB_META_ROOT` or pass `--root <dir>`
to select a knowledge base from another working directory. Config paths are
relative to the knowledge-base root; command-line paths are relative to the
current directory. `init` never overwrites existing files.

## Notes and tags

A processed note looks like this:

```yaml
---
type: Note
title: 10 Modern CLI Tools Worth Adding to Your Workflow
description: A guide to 10 modern CLI tools that enhance workflow efficiency.
tags:
- command-line
status: draft
generated:
  by: process:kb-meta
  at: 2026-12-13T12:47:43Z
sources:
- resource: https://medium.com/@author/10-modern-cli-tools
  title: 10 Modern CLI Tools Worth Adding to Your Workflow
  author: human:arham-ali
  last_modified: 2026-11-28T06:30:12Z
x-source_hash: fnv1a64:333b8b25de7bc496
x-candidates:
- workflow-optimization
---
```

Frontmatter on the source document is replaced, except what a web clipper
left there: its `title` beats the model's title, and `url` (or
`source_url`), `author` and `date_published` become an OKF `sources` entry
(§5.1; `Arham Ali` becomes `human:arham-ali`). Without a URL there is no
`sources`. Other clipper keys (`description`, `source`, `date_saved`,
`word_count`...) are dropped; the model writes the description. New notes
are `status: draft`.

The model proposes tags; the code classifies them. A tag found in
`vocab.yaml` (as `canonical` or one of its `aliases`) goes to `tags` in its
canonical spelling. Anything else goes to `x-candidates` and to the review
queue. Known `tool` and `language` tags are kept only if the document
mentions them.

```yaml
tags:
  - canonical: bash
    kind: language        # tool | language | topic | concept
    aliases: [sh, shell, zsh]
```

`generated` and `verified` follow OKF v0.2 (§5.2). `run` records the
pipeline as `process:kb-meta`. After you have read and checked notes,
`mark-verified` appends a review event, which raises their OKF trust tier
from `unverified` to `human-reviewed`:

```sh
kb-meta mark-verified stage/            # every note under stage/
kb-meta mark-verified kb/a.md --by alice
```

```yaml
verified:
- by: human:alice
  at: 2026-12-14T10:00:00Z
```

The reviewer defaults to `human:<git user.name>`, else `human:$USER`; a bare
`--by` name means `human:<name>`. Only the `verified` key is added (before
`sources` and `x-` keys, OKF canonical order); the rest of the note is
untouched. A note already verified by the same reviewer
since `generated.at` is skipped.

## Commands

| command | does |
|---|---|
| `init` | create `.kb-meta/config.toml` and `inbox/` |
| `config` | print effective settings (config file, env vars, defaults) |
| `run` | process one `.md` file or a folder through the LLM into `stage/` |
| `search` | find notes by metadata |
| `tag-audit` | build a request asking a strong LLM to review the candidates |
| `vocab-apply` | apply that LLM's reply to `vocab.yaml` |
| `retag` | re-sort notes' candidates (and legacy term lists) against the vocabulary |
| `mark-verified` | record your review of notes as an OKF `verified` event |

`kb-meta <command> --help` lists every flag. Most flags have a
`config.toml` key and a default, shown in the help.

### run

```
kb-meta run                         # all of inbox/
kb-meta run -i inbox/note.md --force
kb-meta run --engine codex          # `codex exec` instead of llama-server
kb-meta run --engine opencode       # `opencode run` instead of llama-server
kb-meta run --engine reply          # no LLM: read note.json next to each note.md
kb-meta run --prompt article        # select a named prompt alias
```

Named prompts are configured in `[prompts]` as `alias = "path"` entries;
paths are relative to the KB root. `run.prompt` selects the default alias
when `--prompt` is omitted. With no `[prompts]` entries, the built-in `default`
alias points to `.kb-meta/pipeline/prompt.md`; a non-empty section replaces
that alias list.

The default engine is `llama`: an OpenAI-compatible server
(`llm.endpoint`, default `http://127.0.0.1:8080`). Notes whose exact
content is already staged are skipped unless you pass `--force`. Long
documents go to the model as a digest (`--max-chars`, default 8000); the
staged note always keeps the full text. `--no-think` turns off thinking on
hybrid models like Qwen3. `--archive-dir` moves processed sources out of
the inbox.

`--engine reply` calls no LLM. For each `note.md` it reads `note.json`
(the JSON object the schema describes; a ```` ```json ```` fence around it is
fine). A missing reply fails that note only, and the batch goes on. To get a
request to paste into a chat UI, run once with `--dump-requests` on the
`llama` engine: the dump is written even if no server answers.

### search

```
kb-meta search "<query>" [folders...]    # default folder: kb/
```

The whole query is one quoted argument; anything after it is a folder.
Search reads Markdown frontmatter only (hidden folders skipped); it does not
search note bodies. Bare words rank notes by tag, title, candidate and
description matches. `word~` additionally accepts close prefix matches (for
example, `kube~` can match `kubernetes`). Use `+tag` and `-tag` for exact
required and excluded tag filters. Overlapping folder arguments do not
duplicate results. Unreadable files and files with missing or invalid
frontmatter are reported in a skipped-file summary.

`[search].exclude` in `config.toml` lists glob patterns for files and folders
skipped by every search, including when folders are passed on the command
line. Relative patterns are matched against the path from the knowledge-base
root; `*` stays within one folder, `**` crosses any number, and an excluded
folder is skipped with everything under it. An invalid pattern is reported
when the config loads.

```toml
[search]
exclude = ["**/index.md", "kb/private", "archive"]
```

| term | meaning |
|---|---|
| `word` | ranks results; with no `+` term, at least one word must match |
| `word~` | like `word`, but also accepts close matches (prefixes) |
| `+tag` | note must have this tag or candidate |
| `-tag` | note must not have this tag or candidate |

Synonyms go through the vocabulary: `sh` finds notes tagged `bash`.

Notes matching more words come first; the score orders notes that match
the same number. Each word scores its best field, plus 1 if it also
matches another field:

| field | exact | close (`~`) |
|---|---|---|
| tag | 4 | 2 |
| title word | 2 | 1 |
| candidate | 2 | 1 |
| description word | 1 | 1 |

Exact title/description matches are whole words, ignoring case and simple
plurals (`service` = `services`). Close matches need at least 3
characters: `kube~` finds the tag `kubernetes`, `compose~` finds
`docker-compose`, `boot~` finds "booting" in a title.

```
$ kb-meta search "systemd service boot~" stage
3/3  7  stage/user-services.md — Running user services  [tag:systemd title:service desc~booting]
1 of 33 notes matched
```

`3/3` is how many words matched, `7` the score; the brackets show where each term matched
(`:` exact, `~` close).

### Vocabulary review

Candidates pile up in `vocab/new_terms.jsonl`. To turn them into tags:

```
kb-meta tag-audit                 # writes .kb-meta/vocab/tag_audit_request.md
# paste the request into a strong LLM, save its reply as reply.yaml
kb-meta vocab-apply reply.yaml --dry-run
kb-meta vocab-apply reply.yaml
```

`tag-audit --from kb` reads the notes instead of the queue: each note's
`x-candidates` plus the tags the vocabulary does not know (free-form tags
from older notes), so they get reviewed too. Terms the vocabulary already
knows or rejects are left out, so each round is shorter than the last.

The reply is one command per line:

```yaml
- {action: add,    canonical: systemd, kind: tool, aliases: [systemd-service]}
- {action: alias,  term: bash-scripting, to: bash}
- {action: reject, term: catch-unwind, reason: identifier}
- {action: skip,   term: workflow}
```

If any line is invalid, nothing is written. Rejected terms never become
candidates again. `vocab-apply` rewrites `vocab.yaml`, so comments other
than the header are lost.

Notes already written keep their old candidates until you retag them:

```
kb-meta retag kb --dry-run
kb-meta retag kb && okf fmt -w kb   # okf fmt restores OKF's YAML style
```

`retag` sorts each note's `x-candidates` against the current vocabulary,
as `run` does (tools and languages need a mention in the body): known
terms join `tags`, the rest stay candidates, rejected terms go. `tags`
end up holding vocabulary terms only: known spellings become canonical,
unknown tags become candidates (search still finds them). So run the
review rounds (`tag-audit --from kb`) before the first `retag` of an old
bundle, or its free-form tags all turn into candidates. It also folds the
`topics`, `technologies` and `languages` lists of older notes into tags
and candidates and removes those keys, and turns old web clipper keys
(`url`/`source_url`, `author`, `date_published`) into a `sources` entry,
dropping the rest (`source`, `filename`, `word_count`...). The review
queue is not touched.

## Agents

`.kb-meta/agent/search.md` tells an LLM agent (Codex, Claude Code, pi) how
to find notes: `kb-meta search` only, then report; `rg` over note bodies
only when the user asks for more. Attach it to the agent's instructions.
For pi with a local model, see
[docs/tools/set-pi.md](docs/tools/set-pi.md).

## Development

```
cargo test
cargo clippy --all-targets
```

The dated design notes and implementation plans in `docs/superpowers/` are
development history and may describe earlier or proposed behavior; the CLI
help and this README describe the current interface. The pi setup guide is at
[`docs/tools/set-pi.md`](docs/tools/set-pi.md).
