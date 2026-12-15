# kbmeta-light (`okf-meta`)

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
cp target/release/kbmeta-light ~/.local/bin/okf-meta
```

The examples call it `okf-meta`.

## Knowledge-base layout

Run commands from the knowledge-base root (the folder that holds
`.kb-meta/`), or pass `--root <dir>` / set `KB_META_ROOT`.

```
.kb-meta/
  config.toml              settings (see `okf-meta config`)
  pipeline/prompt.md       prompt sent with each note
  pipeline/schema.yaml     JSON schema of the LLM answer
  vocab/vocab.yaml         controlled tags and their aliases
  vocab/new_terms.jsonl    review queue: candidates per note
  vocab/tag_audit_prompt.md rules for the vocabulary review
  agent/search.md          instructions for an LLM agent that finds notes
inbox/                     raw notes to process
stage/                     processed notes with frontmatter
```

`okf-meta init` creates `.kb-meta/config.toml` and `inbox/`. Prompts,
schema and vocabulary are not created: copy them from this repository's
`.kb-meta/`, which is a working example.

## Notes and tags

A processed note looks like this:

```yaml
---
type: Note
title: 10 Modern CLI Tools Worth Adding to Your Workflow
description: A guide to 10 modern CLI tools that enhance workflow efficiency.
timestamp: 2026-12-13T12:47:43Z
generated: agent
source_hash: fnv1a64:333b8b25de7bc496
tags:
- command-line
candidates:
- workflow-optimization
---
```

The model proposes tags; the code classifies them. A tag found in
`vocab.yaml` (as `canonical` or one of its `aliases`) goes to `tags` in its
canonical spelling. Anything else goes to `candidates` and to the review
queue. Known `tool` and `language` tags are kept only if the document
mentions them.

```yaml
tags:
  - canonical: bash
    kind: language        # tool | language | topic | concept
    aliases: [sh, shell, zsh]
```

## Commands

| command | does |
|---|---|
| `init` | create `.kb-meta/config.toml` and `inbox/` |
| `config` | print effective settings (config file, env vars, defaults) |
| `run` | process one `.md` file or a folder through the LLM into `stage/` |
| `prepare` | print the JSON schema sent to the LLM |
| `ingest` | turn an LLM JSON answer you already have into a staged note |
| `search` | find notes by metadata |
| `tag-audit` | build a request asking a strong LLM to review the candidates |
| `vocab-apply` | apply that LLM's reply to `vocab.yaml` |

`okf-meta <command> --help` lists every flag. Most flags have a
`config.toml` key and a default, shown in the help.

### run

```
okf-meta run                         # all of inbox/
okf-meta run -i inbox/note.md --force
okf-meta run --engine codex          # `codex exec` instead of llama-server
```

The default engine is `llama`: an OpenAI-compatible server
(`llm.endpoint`, default `http://127.0.0.1:8080`). Notes whose exact
content is already staged are skipped unless you pass `--force`. Long
documents go to the model as a digest (`--max-chars`, default 8000); the
staged note always keeps the full text. `--no-think` turns off thinking on
hybrid models like Qwen3. `--archive-dir` moves processed sources out of
the inbox.

### search

```
okf-meta search "<query>" [folders...]    # default folder: .
```

The whole query is one quoted argument; anything after it is a folder.
Every `*.md` file with frontmatter is searched (hidden folders skipped).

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
$ okf-meta search "systemd service boot~" stage
3/3  7  stage/user-services.md — Running user services  [tag:systemd title:service desc~booting]
1 of 33 notes matched
```

`3/3` is how many words matched, `7` the score; the brackets show where each term matched
(`:` exact, `~` close).

### Vocabulary review

Candidates pile up in `vocab/new_terms.jsonl`. To turn them into tags:

```
okf-meta tag-audit                 # writes .kb-meta/vocab/tag_audit_request.md
# paste the request into a strong LLM, save its reply as reply.yaml
okf-meta vocab-apply reply.yaml --dry-run
okf-meta vocab-apply reply.yaml
```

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

## Agents

`.kb-meta/agent/search.md` tells an LLM agent (Codex, Claude Code, pi) how
to find notes: `okf-meta search` only, then report; `rg` over note bodies
only when the user asks for more. Attach it to the agent's instructions.
For pi with a local model, see
[docs/tools/set-pi.md](docs/tools/set-pi.md).

## Development

```
cargo test
cargo clippy --all-targets
```

Design notes and plans are in `docs/superpowers/`.
