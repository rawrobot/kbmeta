# Vocabulary candidates: the model describes, the code classifies

Date: 2026-12-12. Status: approved in conversation.

## Intent

The tool's job is to classify documents with a controlled vocabulary **and to
discover** what the vocabulary is missing. Everything that cannot be classified
yet is collected in a separate queue. From time to time, an LLM and a human
review that queue against `vocab.yaml` and improve the vocabulary (new canonical
names, new aliases, or ignore).

In a real run, the current setup worked against that. On a 53k-character article
about the actor model, Erlang and Tokio, the model returned `languages: [rust, sql, bash]`,
`topics: [embedded-databases, systems-programming]`, `technologies: []` and proposed
no new terms. Three things caused this:

- `prompt.md` says "use ONLY … controlled vocabulary" and "prefer canonical".
- The schema forces topics and languages into an enum of the known values.
- The model must fill `new_terms` itself, which requires knowing the
  vocabulary. A 4B model can't do that.

Substring matching added false hits: alias `git` matched `github.com` in a URL,
and `sh` matches "shared".

## Goals

- The model says freely what the document is about.
- The code decides what is known and what is a candidate.
- Unknown terms stay in the note, in a separate `candidates:` field, and also go into the queue.
- Matching and dedupe are case-insensitive.
- Invented languages and technologies are rejected.

## Non-goals

- The `review` command (group the queue, suggest aliases with `strsim`) is a
  separate step, after we see what the queue really collects.
- Backfilling notes after a vocab change is also separate.

## Constraints

- **Paths are not stable.** With `--archive-dir`, archived originals get deleted.
  Staged notes are moved by a human into various folders, possibly many times.
  The queue must not depend on any path. The stable key is `source_hash`: it is
  already in every note's frontmatter and travels with the note.
- Old queue lines (`source_doc`, `new_terms`) must stay readable. The queue is append-only JSONL.
- Old LLM replies that still contain `new_terms` must still parse. Its terms are
  treated like any other unknown value.

## Approaches considered

1. **Keep the enum and improve the prompt** so the model fills `new_terms`.
   Cheap, but it depends on a 4B model following an instruction it already ignores.
2. **Filter after the answer, keep the enum.** This fixes the false positives,
   but nothing is ever discovered.
3. **Chosen: free answer, code classifies.** No enum, no `new_terms` in the
   schema. Every value is resolved against the vocabulary. Known values become
   canonical names; unknown values become candidates. Discovery then no longer
   depends on the model's discipline, and the model has less to do.

## Design

1. **Schema (`schema.yaml`):**
   - Remove `items.enum` from topics and languages.
   - Remove the `new_terms` property from `properties` and `required`.
   - `fill_enum` becomes a no-op for fields without an enum. It already is, so
     an old schema with an enum keeps working.
2. **Prompt (`prompt.md`):**
   - Describe what the document is about.
   - If a term matches the vocabulary shown, use that spelling. Otherwise write
     the natural term.
   - Remove "ONLY vocabulary" and "from the allowed list".
   - The vocab block in the prompt stays as a spelling hint.
3. **Classification (in `stage::ingest` / `VocabIndex`):** for each of tags, topics, technologies and languages:
   - Resolve every value case-insensitively against canonical names and aliases.
     The existing `resolve` already does this, and it also strips a "(…)" suffix.
   - **Known:** goes into the main field under its canonical name. Main-field caps stay (5/3/6/3).
   - **Unknown:** goes into `candidates.<field>`, capped at 8 per field.
   - Spelling of candidates:
     - tags and topics: lowercase-kebab (`Actor Model` → `actor-model`).
     - languages: lowercase.
     - technologies: the first spelling seen (`Tokio`).
   - Dedupe is case-insensitive within the field, and against that field's known values.
   - A `new_terms` object in an old reply is merged into the input before classification.
4. **Guard:** a language or technology, known or unknown, is kept only if the
   document mentions it.
   - "Mentions" means the canonical name or an alias (for an unknown value, the
     value itself) appears as a whole word, case-insensitively.
   - URLs (`http(s)://…` up to whitespace or `)`) are removed before matching.
   - Tags and topics are not guarded, because they are abstract.
   - The same word-boundary matcher replaces the substring check in
     `VocabEntry::mentioned_in`, which fixes `git` matching inside `github`.
   - Word characters are alphanumerics plus `+` and `#`, so `C++` and `C#` work.
     `-`, `.` and `/` count as boundaries.
5. **Note frontmatter:** a new `candidates:` mapping holds only the non-empty
   fields, and is left out completely when there are none.
   ```yaml
   candidates:
     topics: [actor-model, fault-tolerance]
     technologies: [Tokio]
     languages: [erlang]
   ```
6. **Queue line (`new_terms.jsonl`):** written only when there are candidates.
   ```json
   {"timestamp":"…","source_hash":"fnv1a64:…","note":"the_actor_model.md",
    "candidates":{"tags":[],"topics":[…],"technologies":[…],"languages":[…]}}
   ```
   - `source_hash` is the key for finding the note wherever it was moved.
   - `note` is the file name at staging time, as a hint for people.

## Left to the builder

- Exact names of the new types and methods. Follow the existing OOP style:
  methods on `VocabIndex`, `VocabEntry`, and a `Candidates` type next to `NewTerms`.
- Whether `NewTerms` is renamed or kept as the parse type for old replies.
- Tests: one or more per numbered design point, plus a real run on the actor
  article and on `raw/sqlite_wal_test.md`.
