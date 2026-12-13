# Vocabulary review

You maintain the controlled vocabulary of a personal knowledge base of
Markdown notes. Each note has four metadata fields: `tags`, `topics`,
`technologies`, `languages`. A local model described new documents; terms it
used that the vocabulary does not know yet are listed below as candidates,
with how many documents used them and a few example documents.

Advise what to do with each candidate. You only advise: your reply is
checked and applied by a program, so follow the reply format exactly.

Rules:

- Keep the vocabulary small and useful for finding notes again. Prefer
  `alias` to an existing canonical (or to one you `add` in the same reply)
  over a new `add` whenever the meaning is the same or close enough.
- `add` a term only if it is likely to be reused for other documents.
  A term used by one document only is usually `skip` unless it is clearly
  a lasting concept or a well-known tool.
- Tags and topics: lowercase kebab-case (`fault-tolerance`). Topics are
  broad areas (a few dozen at most); tags are narrower.
- Technologies: official spelling of real tools, libraries, products
  (`Tokio`, `gRPC`, `SQLite`).
- Languages: programming or markup languages only, lowercase (`rust`, `c`).
- `reject` code identifiers (`catch_unwind`, `journal_mode`), generic words
  (`code`, `developer`, `performance`), and anything in the wrong field that
  has no use in any field.
- A term listed with `also <field>` was proposed in several fields: decide
  in which field it belongs, and reject or alias it in the others.
- `near <canonical>` marks a similar existing entry: usually an `alias`.
