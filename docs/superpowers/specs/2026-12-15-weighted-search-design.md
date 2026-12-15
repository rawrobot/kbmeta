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
- Each bare term scores its best field, plus 1 if it matches any other
  field too (so covering more terms beats one term in many fields):

  | match | exact | close (`x~`) |
  |---|---|---|
  | tag (after synonyms) | 4 | 2 |
  | word in title | 2 | 1 |
  | candidate | 2 | 1 |
  | word in description | 1 | 1 |

- `x~` (bare terms only; dropped on `+x~` / `-x~`) also accepts close
  matches, prefix at least 3 chars: the term starts a tag/candidate or one
  of its `-` parts (`kube~` ~ `kubernetes`, `compose~` ~ `docker-compose`),
  a tag is a whole `-` part of the term (`docker-compose~` ~ `docker`), or
  the term starts a title/description word (`boot~` ~ `booting`). Label
  shows the matched value: `tag~kubernetes`.

- Title/description: case-insensitive whole-word match, words split on
  non-alphanumerics; simple plurals match both ways (`service` /
  `services`, `box` / `boxes`). The raw query word is used (not its
  canonical tag), so `C++` or `user-service` only match through tags.
- With no `+` term and at least one bare term, a note must match one.
- Sort: bare terms matched desc, then score desc, then path (a note
  matching more terms beats one matching fewer terms in more fields).
- Output line: `<matched>/<terms>  <score>  <path> — <title>  [<matches>]`, matches like
  `tag:systemd title:service desc:logout cand:lingering`; then
  `N of M notes matched`.

## Left to the builder
Field names in code, helper layout.
