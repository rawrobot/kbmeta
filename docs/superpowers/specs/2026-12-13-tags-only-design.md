# Tags only — design

## Why

Four overlapping fields (`tags`, `topics`, `technologies`, `languages`)
confused both the small local model and the reviewing LLM: `systemd` landed
in three fields, `C++` was language or technology by chance. The user finds
notes by tag search (`+shell linux -windows`), which needs consistent
synonyms, not fields. Flat tags plus a vocabulary of synonyms serve that
better and make the whole system smaller.

Branch `tags-only`; `master` keeps the four-field version.

## Decisions

- **Model output:** `type`, `title`, `description`, `tags` (≤ 10), `filename`.
- **Tag spelling (code, not model):** lowercase slug — `c++` → `cpp`,
  `c#` → `csharp`, `.net` → `dotnet`, `gRPC` → `grpc`, `node.js` → `node-js`,
  whitespace/`_`/`.`/`::` → `-`, a trailing ` (…)` dropped, other
  punctuation dropped, all-digit tags dropped (Obsidian-compatible).
- **vocab.yaml:** only `tags:`; entries `canonical` (slug), `aliases` (any
  spelling), optional `kind: tool | language | topic | concept`. Old
  sections (`topics:` …) are an error telling the user to merge them.
- **Kind is internal:** never written to notes. Known `tool` must be
  mentioned in the document (any spelling); known `language` must be
  mentioned or have a code block. Other kinds and unknown terms: no check
  (unknown terms only become candidates, never note tags).
- **Note frontmatter:** `type, title, description, timestamp, generated,
  source_hash, tags, candidates` (flat list, omitted when empty).
- **Queue line:** `candidates` is a flat list. Old lines (per-field object
  or `new_terms`) are read and flattened.
- **tag-audit:** one candidate list, no `+field`; vocab line shows kind;
  reply commands have no `field`; `add` takes optional `kind`.
- **search:** `okf-meta search "<query>" [DIR]...` (default `.`): walks
  folders, reads note tags (old notes: `topics`/`technologies`/`languages`
  merged in), resolves query terms through the vocab. `+x` required, `-x`
  excluded, bare terms optional and rank results; with no `+` term, at
  least one bare term must match. Output: path, title, tags; most bare
  matches first, then path.
- **Removed (simplify):** `audit` command (superseded by `tag-audit` +
  `search`), `--vocab-hint` and the vocab prompt block, schema enum
  filling, `prepare --doc` (prepare only prints the JSON schema),
  technology spelling from the document.
- Old saved LLM replies with the four fields still `ingest`: all values
  are merged into tags.

## Not now

Re-writing existing notes to tags only (search already reads them),
fence-language auto-tags, display labels (`C++`) in the vocab.
