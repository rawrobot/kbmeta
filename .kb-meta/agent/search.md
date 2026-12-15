# Finding notes in this knowledge base

Instructions for an LLM agent (Codex, Claude Code, ...) asked to **find**
notes. Your job is to return the notes that match the request, not to
answer the question from them, and never to change any file.

## Layout

- Run every command from the knowledge-base root: the folder that holds
  `.kb-meta/`. Elsewhere, add `--root <kb-root>` to `okf-meta`.
- Notes are Markdown files with YAML frontmatter: `type`, `title`,
  `description`, `tags` (controlled vocabulary), `candidates` (terms not
  in the vocabulary yet). The body follows.
- `.kb-meta/vocab/vocab.yaml` lists every tag (`canonical`) and its
  synonyms (`aliases`). Read it to pick exact tags.
- Files without frontmatter (e.g. raw notes in `inbox/`) are not indexed
  by `okf-meta search`; only `rg` (step 3) sees them.

## Step 1: metadata search

```
okf-meta search "<query>" [folders...]     # default folder: .
```

Query terms, separated by spaces:

- `word`: ranks results. A word scores its best field: tag 4, title word
  2, candidate 2, description word 1; plus 1 if it matches another field
  too. With no `+` term, at least one word must match.
- `word~`: close match, also accepts prefixes of at least 3 letters:
  `kube~` finds the tag `kubernetes`, `compose~` finds `docker-compose`,
  `boot~` finds "booting" in titles. Close hits score less (tag 2, others
  1) and show as `tag~kubernetes`. Bare words only; `+x~` is just `+x`.
- `+tag`: the note must have this tag or candidate (title and description
  do not count).
- `-tag`: the note must not have this tag or candidate.

Synonyms are resolved through the vocabulary (`sh` finds `bash`). Title
and description words match whole words, ignoring case and simple plurals
(`service` = `services`), but not other forms (`boot` does not match
`booting`; `boot~` does).

Output, best first:

```
3/3  7  stage/note.md — Note title  [tag:systemd title:service desc:boot]
7 of 33 notes matched
```

`3/3`: bare words matched of all; `7`: score; the brackets say where each
term matched. Notes matching more words come first, whatever their score.

Rules:

- The whole query is ONE quoted argument, `+` and `-` terms included.
  Anything after it is a folder.
- Write tags bare: `+systemd`, never `+tag:systemd` or `tag:systemd`.

```
okf-meta search "systemd service logout"          # right
okf-meta search "+systemd service -windows"       # right
okf-meta search "systemd" +systemd                # wrong: +systemd is a folder
okf-meta search "service +tag:systemd"            # wrong: no tag: prefix
```

How to query:

1. Start with 2-4 bare words from the request, as nouns and tool names.
2. Look up the request's topics in `vocab.yaml`; use the `canonical`
   spelling. Use `+tag` only when the request clearly demands that topic.
3. Too many hits: add a `+tag` or `-tag`. No hits: drop words, try
   synonyms, singular forms, or close matches on stems (`config~`).
4. Score 1-2 with only `desc:`, `cand:` or close (`~`) matches is weak;
   check those by reading the note's frontmatter before reporting them.

Stop here: do not search note bodies on your own, even if the results look
thin. Report what `okf-meta search` found.

## Step 2: report

List at most 10 notes, best first, one line each:

```
<path> — <title>: <why it matches, in a few words>
```

Say which queries you ran. If nothing fits, say so and list the closest
notes; do not invent paths. End with one line offering a full-text search
of the note bodies. Do not edit, move or create files.

## Step 3: body search with rg (only when the user asks)

Only when the user is not happy with the report and asks for more (e.g.
"search the text", "not these", "look deeper"), search the note bodies:

```
rg -i -l "<regex>" --glob '*.md' --glob '!.kb-meta/**' .
rg -i -n -C2 "<regex>" <file>        # show where it matched
```

Rules:

- Search the note folders (`.` or e.g. `stage`), never `.kb-meta/`: it
  holds tool files, not notes.
- Never pass `-r` to `rg`: it means "replace", not "recursive". `rg`
  already searches folders recursively.
- Prefer `-w` for short words.

Report the new hits the same way as in step 2.
