# Vocabulary search aliases — design

Date: 2026-12-07
Branch: `feat/vocabulary-export`
Sources: `doc/vocabulary-tasks.md`, `doc/voc-bwtter.md`. Where they disagree,
this document wins.

## 1. Intent

Metadata values in the knowledge base fragment (`Git` / `git` / `Git SCM`,
`auth` / `authentication`). `kbmeta search` should find documents regardless
of which equivalent spelling the user or the small local LLM picked, without:

- sending the vocabulary to the LLM,
- rewriting stored metadata or Markdown,
- merging related-but-distinct concepts (Git vs GitHub, shell vs bash).

Alias resolution is deterministic Rust/SQLite. No LLM in `kbmeta`.

## 2. Goals

1. SQLite holds the approved synonym groups (source of truth). YAML is a
   temporary working file used only while tuning search (user decision).
2. Tuning loop: `vocabulary dump` → edit YAML (LLM and human) →
   `vocabulary diff` → `vocabulary import`. The YAML file need not exist
   between tuning sessions.
3. `import` validates the YAML and replaces the groups in SQLite atomically.
4. `kbmeta search` expands terms through approved aliases, namespace-scoped.
5. `kbmeta search` text gains `+term` (required) and `-term` (excluded),
   using the same comma-separated syntax and parser as `query` filters.

## 3. Non-goals

- Fuzzy matching (`word~`). Postponed; `~` gets no special meaning now.
- Any change to `cook`, `.kb/vocab/{tags,topics,technologies,doc-types}.yaml`,
  `src/vocabulary.rs`, or the cook prompt. `cook` stays exactly as is.
- Any change to `kbmeta query`.
- User-interest profile, LLM query-extraction contract (later phases).
- Embeddings, external search services.

## 4. Anti-goals (failure even if it "works")

- A search for `git` returns documents only because they are tagged `github`
  through an alias. (The pre-existing prefix match `git` → `GitHub Actions`
  at factor 0.7 is existing behaviour and stays.)
- An alias defined under `technologies` affects topic/tag/language/title/
  description matching.
- Import leaves partial state after a validation or SQL error.
- Searches without signs or aliases rank or return differently than today.

## 5. Approaches considered

- **A. Groups in SQLite, YAML via dump/import (chosen).** Search reads
  tables. YAML exists only during tuning: `dump` writes it, `diff` compares
  it with SQLite, `import` replaces SQLite groups. Initially designed with
  YAML as permanent source of truth plus a stale-import hash warning; user
  changed this to SQLite-as-source, which removes the hash and the warning.
  Risk of losing groups with the DB file or by a partial import is covered
  by the automatic snapshot + `.prev` written on every import (section 7).
- **Separate `merge` command** (add YAML groups to SQLite without removing).
  Dropped by user: groups would exist in no file and next import would
  silently remove them.
- **B. Search reads YAML directly.** No tables, never stale, but parses the
  file on every search, has nothing to diff against, discards the Phase 2
  tables. Rejected by user.
- **JSON group format** (current uncommitted Phase 2 code). Replaced by YAML
  per user decision.

## 6. YAML format

`dump`, `diff` and `import` take any path. `import` always writes its
snapshot to `.kb/vocab/search-aliases.yaml` (+ `.prev`), which is also the
conventional path to edit. Search never reads YAML.

```yaml
version: 1

technologies:
  groups:
    Git:
      aliases:
        - git scm
    GitHub:
      aliases:
        - github.com
  no_aliases:
    - Rust
    - Python

topics:
  groups:
    version-control:
      aliases:
        - source control
        - source-control
        - scm
  no_aliases:
    - concurrency

tags:
  groups: {}
  no_aliases: []

languages:
  groups: {}
  no_aliases: []
```

- Top-level keys: `version` (required, must be `1`), and `tags`, `topics`,
  `technologies`, `languages`. Each namespace key is optional on input
  (missing = empty); unknown top-level keys are an error.
- Per namespace: `groups` (mapping canonical → `{aliases: [..]}`) and
  `no_aliases` (sequence). Unknown keys are an error. `aliases` may be empty
  or omitted.
- `no_aliases` lists indexed values not covered by any group, so the editor
  (LLM or human) sees the full vocabulary. Filled by `dump`; validated by
  `import`/`diff`; not stored in SQLite; does not affect search.
- Parse with `okf::yaml::Value` (already a dependency, used by
  `src/vocabulary.rs`); emit with `okf::yaml` emitter. No new crate.

### Validation (import, all before any DB write)

Comparison key for every check below is the lowercased term (`str::to_lowercase`,
same folding as `search::tokenize` / `kb_lower`). Checks are per namespace;
the same spelling in different namespaces is allowed.

Reject:

1. Invalid YAML, non-mapping root, wrong value types.
2. Missing or unsupported `version`.
3. Unknown namespace or unknown keys.
4. Empty term, or term with leading/trailing whitespace (canonical, alias,
   `no_aliases` entry).
5. Two canonicals with the same key (`Git` and `git` as separate groups).
6. An alias whose key equals another group's canonical or alias.
7. An alias whose key equals its own canonical (redundant; matching is
   already case-insensitive). Error message says to delete it.
8. Duplicate alias within one group, duplicate `no_aliases` entry.
9. A `no_aliases` entry whose key equals any canonical or alias.

Report all errors found (namespace, term, rule), not just the first.

## 7. CLI

Existing, unchanged: `kbmeta vocabulary --format json` (Phase 1 flat export of
indexed values).

Replaced (unreleased): `kbmeta vocabulary groups export|import` → removed.

New:

```bash
kbmeta vocabulary dump [--output <yaml>]
kbmeta vocabulary diff <yaml>
kbmeta vocabulary import <yaml>
```

### dump

- Reads groups from SQLite (`concepts`, `concept_aliases`).
- Reads distinct indexed values from `tags`, `topics`, `technologies`,
  `languages` (reuse `read_values`). Every value whose key is not a canonical
  or alias in its namespace goes to `no_aliases`. If several indexed values
  share a key (`Git`, `git`), keep the first in binary order only.
- Indexed values covered by a group are not listed (they are implied).
  Groups whose terms are no longer indexed are still dumped (never dropped).
- Deterministic: groups sorted by canonical (binary), aliases sorted,
  `no_aliases` sorted, all four namespaces always present, `version: 1`.
- Writes to `--output` if given, else stdout.
- Empty DB groups + empty index = valid document with empty namespaces.

### diff

- Validate (section 6). On error: print errors, exit non-zero.
- Compare file groups with SQLite groups, per namespace: added groups,
  removed groups, per-group added/removed aliases, display-only changes
  (`Git` → `GIT`) as `changed`. Canonical rename = removed + added.
- Human-readable, stable order. Empty diff prints `no changes`.
- `no_aliases` is not part of the diff. Read-only, never writes.

### import

- Validate (section 6). On error: print errors, exit non-zero, DB untouched.
- Print the same diff as `diff`.
- In one transaction: delete all concept rows, insert file's groups. Commit.
  Any error rolls back.
- Import replaces; there is no merge. A group missing from the file is
  removed from SQLite (that is why `dump` first is the workflow).
- Comments in the YAML do not survive dump → import → dump (not stored).

### Snapshot after import (user decision)

After the DB commit succeeds:

1. Read input file fully before anything else (already done for validation),
   so importing from the snapshot path itself is safe.
2. If `.kb/vocab/search-aliases.yaml` exists, rename it to
   `.kb/vocab/search-aliases.prev.yaml` (overwriting any old `.prev`).
3. Write `.kb/vocab/search-aliases.yaml` with exactly what `dump` would
   output now (groups + current `no_aliases`). Create `.kb/vocab/` if needed.
4. Print both paths to stderr.

- Snapshot write failure: warning on stderr, exit 0 (DB already updated).
- No flag to disable.
- Restore after DB loss: `import .kb/vocab/search-aliases.yaml`.
  Undo last import: `import .kb/vocab/search-aliases.prev.yaml`.
- Recommendation (docs/help): keep `.kb/vocab/search-aliases.yaml` under git
  in the knowledge-base repository. (`.kb/` is gitignored in the kbmeta repo
  itself.)
- The snapshot's `no_aliases` is current as of the import; run `dump` before
  editing to pick up values indexed since then.

Typical tuning session:

```bash
kbmeta vocabulary dump --output .kb/vocab/search-aliases.yaml
# edit: move values from no_aliases into groups (LLM and/or human)
kbmeta vocabulary diff .kb/vocab/search-aliases.yaml
kbmeta vocabulary import .kb/vocab/search-aliases.yaml
```

## 8. SQLite schema

The concept tables in the working tree are unreleased; change them in place.

```sql
CREATE TABLE IF NOT EXISTS concepts (
  id INTEGER PRIMARY KEY,
  namespace TEXT NOT NULL CHECK(namespace IN ('tag','topic','technology','language')),
  canonical_name TEXT NOT NULL,
  canonical_key TEXT NOT NULL,            -- lowercased
  UNIQUE(namespace, canonical_key)
);

CREATE TABLE IF NOT EXISTS concept_aliases (
  namespace TEXT NOT NULL CHECK(namespace IN ('tag','topic','technology','language')),
  alias TEXT NOT NULL,
  alias_key TEXT NOT NULL,                -- lowercased
  concept_id INTEGER NOT NULL REFERENCES concepts(id) ON DELETE CASCADE,
  PRIMARY KEY(namespace, alias_key)
);
```

- `concept_values` is dropped from the design.
- Migration in `ensure_schema`: `DROP TABLE IF EXISTS concept_values;` and,
  if `concepts` exists without a `canonical_key` column (dev DBs created from
  the uncommitted Phase 2 code), drop `concept_aliases` and `concepts` before
  the `CREATE`s. Groups are re-created by running import.
- `index` must not touch these tables (already true: `rebuild.rs` deletes
  only document/metadata tables). Add a test pinning this.
- Uniqueness of a term against another group's canonical (rule 6) is enforced
  by validation, not by SQL.

## 9. Search changes (`src/query/search.rs`, `src/command/search.rs`)

### 9.1 Parsing text

- Parse `text` with `SignedFilterParser` (same `+a,-b,c` grammar as `query`),
  using a permissive validator (any non-empty text). Same-term `+x,-x` is the
  existing `ConflictingPrefix` error.
- Each parsed term is a phrase. Its words = `tokenize(phrase)`.
- Bare phrases: their words go into the OR term list, exactly as today. A text
  without commas or leading signs is one bare phrase, so existing searches
  produce identical terms, results and scores (unless aliases apply, 9.2).
- A phrase whose words are all stop words / empty is dropped silently (as
  today for bare text). If that leaves a signed term empty (`+the`), error.
- If no positive term remains (only `-` terms, or nothing): an only-excluded
  query is an error (`search needs at least one positive term`); empty text
  keeps today's empty-result behaviour.
- clap: text arg gets `allow_hyphen_values = true` so `kbmeta search "-x,git"`
  works. Document `--` as the general escape.

### 9.2 Alias expansion

- Load once per search: one prepared query reading all `concept_aliases` +
  `concepts` into an in-memory map
  `key -> Vec<(namespace, concept_id)>` and `concept_id -> Vec<key>`
  (canonical key + alias keys). Skipped entirely when tables are empty.
- Lookup keys per phrase: the whole phrase lowercased with inner whitespace
  collapsed, and the `tokenize` words joined with `' '` and with `'-'`
  (so `source control`, `source-control` and `Source Control` all hit), plus
  each single word.
- A hit in namespace N yields expansion keys (canonical + all aliases of that
  concept, minus the looked-up key itself). Direct mapping only; no recursion,
  no related concepts.
- Expansion keys match **only** field values of namespace N
  (`Field::Tag/Topic/Technology/Language`), and only when the whole
  lowercased field value equals the key. No word/prefix/substring matching
  for expansions. Never title/description.
- New factor `ALIAS = 0.9` (exact 1.0 > alias 0.9 > prefix 0.7 >
  substring 0.4). Per `(term, field)` the best factor still wins, so a
  document matching both directly and via alias scores as exact.
- The candidate SQL gets extra OR-ed predicates for expansion keys:
  `(f.kind = ? AND kb_lower(f.value) = ?)`. Still one statement.

### 9.3 Required / excluded semantics

A phrase *matches* a document when it contributes score > 0 to it, through
any field, any factor (exact, alias, prefix, substring) — the same rule that
decides relevance today.

- Multiword phrase that hits an alias key as a whole: matches if the whole
  phrase or any of its expansions matches.
- Multiword phrase with no whole-phrase alias hit: matches if **every** word
  matches (each word may itself be alias-expanded).
- Single word: matches if the word or any of its expansions matches.
- `+phrase`: document must match. `-phrase`: document must not match.
- Bare phrases (user decision, same as `query`): when any bare phrase is
  present, the document must match at least one bare phrase, in addition to
  all `+` phrases. `+a,c` = a AND c; `+a,c,d` = a AND (c OR d); `+a` alone =
  a. Bare-only text keeps today's behaviour (at least one term matches).
  Note: a bare phrase "matches" via any of its words (OR, as today), unlike a
  `+` phrase, which needs all words unless it is an alias hit.
- Required phrases contribute to score like bare terms. Excluded phrases
  never contribute.
- Implementation: excluded phrases' words/expansions must be in the candidate
  SQL so their matches are visible; filter in Rust after scoring. A document
  matching only excluded phrases is dropped.

### 9.4 Output

`SearchResult` shape and all output formats unchanged.

## 10. Seed data (one-off, no code)

After the code lands: run `vocabulary dump` (all values in `no_aliases`),
then Claude moves true synonyms, abbreviations and spelling variants from
`.kb/vocab/{tags,topics,technologies}.yaml` into `groups`, leaving everything
else out. A list of rejected groupings (e.g. `github`/`gitlab` under
`version-control`, `bash`/`zsh` under `shell`, `json`/`yaml` under
`configuration-formats`, `verification` under `testing`) goes to the user
for review, then `diff` and `import`.

## 11. Code layout

- `src/command/vocabulary.rs`: keep Phase 1 `run`/`read_values`; replace JSON
  group code with YAML load/validate/emit, dump, diff, import.
  If it grows past ~500 lines, move YAML model + validation to
  `src/vocabulary_groups.rs` (do not touch `src/vocabulary.rs`, which is
  cook's).
- `src/query/search.rs`: text parsing (9.1), alias map + expansion (9.2),
  signed semantics (9.3). Update the module docs (pipeline, match table).
- `src/cli.rs`, `src/command/mod.rs`: new subcommands, `allow_hyphen_values`.
- `src/database/schema.rs`: section 8.

## 12. Tests

Vocabulary (unit + `tests/integration_cli.rs`):
- dump with no groups → all indexed values in `no_aliases`, deterministic,
  case-folded dedupe (`Git`+`git` indexed → one entry).
- dump with groups → grouped values not repeated in `no_aliases`; groups
  with unindexed terms still dumped.
- import valid YAML → groups in DB; dump → import → dump round-trip stable.
- import replaces: group missing from file is removed.
- import writes snapshot equal to `dump` output; existing snapshot moved to
  `.prev`; importing the snapshot path itself works; failed validation
  writes no snapshot; snapshot write failure warns but exits 0.
- each validation rule in section 6 rejects (diff and import), all errors
  reported.
- invalid import leaves DB unchanged (rollback).
- diff never writes; output for add/remove/changed group and alias; `no changes`.
- `index` after import keeps concept tables.
- schema migration from old Phase 2 tables.

Search:
- all existing search tests pass unchanged.
- bare text without signs/aliases: identical results and scores as before.
- alias hit: `source control` finds doc with topic `version-control`.
- multiword alias with space / hyphen / mixed case.
- namespace separation: technology alias does not match topic/tag/title.
- no related expansion: `git` with group `Git: [git scm]` does not match a
  doc tagged only `github` via alias (prefix match may still apply; assert on
  factor/score, not presence, where needed).
- ranking: exact > alias > prefix.
- `+a,c` requires a and c; `+a,c,d` requires a and (c or d);
- `+a,+b` requires both; `+a,-b` excludes; `-b` alone errors; `+x,-x` errors.
- `+source control` (alias phrase) and `+ssh keys` (non-alias: all words).
- leading-hyphen text accepted by CLI.
- empty concept tables: no extra query cost path (alias map not built).

## 13. Backward compatibility

- `query`, `index`, `scan`, `cook`: unchanged.
- `vocabulary --format json`: unchanged.
- `search`: identical for text without leading `+`/`-` in a comma-separated
  term and with no approved aliases. Behaviour change only when the user
  writes signs or imports groups.
- `vocabulary groups ...` (JSON) removed; it was never committed.

## 14. Builder's calls (decided here, revisit if wrong)

- Scoring slots: key is `(word, field)` as today. A single-word expansion
  shares its word's slot (best factor wins). A whole-phrase alias hit gets its
  own slot `(phrase, field)`; the phrase's individual words keep their slots.
  The same word appearing bare and with `+` shares one slot.
- Sign-only terms (`"-"`, `"foo,+"`): wrap `SignedFilterParser` so a lone
  `+`/`-` term is ignored, not `MalformedTerm`. Keeps section 13's promise.
- `--tag/--topic/--tech/--lang` filters on `search` do **not** use aliases;
  they keep the exact `query` filter semantics. Say so in `--help` and docs.
- Diff reports display-only changes (`Git` → `GIT`, alias case changes) as
  `changed`.
- Canonical names are free text; they need not equal an indexed value.
- Comments in YAML are not preserved (not stored in SQLite).
- Excluded-only query is an error rather than an empty list.
- "Matches" for `+`/`-` includes prefix/substring hits, consistent with
  relevance scoring.
