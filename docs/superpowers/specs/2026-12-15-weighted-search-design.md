# Weighted metadata search (round 1)

## Why
`search` should find notes by what they are about, not only by exact tags.
The KB is ~600 notes (2 years), so scanning frontmatter on every query is
fast enough: no database, no `index` command, nothing to go stale.
Round 2 (later, separate): regex / `rg` over note bodies.

## Approaches
- **Scan frontmatter, score in Rust (chosen).** No dependency, never stale.
- In-memory SQLite FTS5. Ranking engine for long text; overkill for short
  metadata fields. Dropped.
- Stored index (`index` command + `.kb-meta/index.db`). Worth it only for
  embeddings (search by meaning). Dropped for now.

## Behaviour
Query syntax unchanged: `+x` required, `-x` excluded, bare terms rank.

- `+x` / `-x` check **tags and candidates only** (after vocabulary
  synonyms), a precise filter. Old fields `topics`, `technologies`,
  `languages` count as tags.
- Each bare term scores points for every field it matches:

  | match | points |
  |---|---|
  | tag (after synonyms) | 3 |
  | word in title | 2 |
  | candidate | 1 |
  | word in description | 1 |

- Title/description: case-insensitive whole-word match, words split on
  non-alphanumerics; simple plurals match both ways (`service` /
  `services`, `box` / `boxes`). The raw query word is used (not its
  canonical tag), so `C++` or `user-service` only match through tags.
- With no `+` term and at least one bare term, a note needs score > 0.
- Sort: score desc, then path.
- Output line: `<score>  <path> — <title>  [<matches>]`, matches like
  `tag:systemd title:service desc:logout cand:lingering`; then
  `N of M notes matched`.

## Left to the builder
Field names in code, helper layout.
