# Implementation Instructions: kbmeta Vocabulary and Search Improvements

## 1. General requirements

You are working on `kbmeta`, a Rust application using SQLite to index and search Markdown documents.

Before making changes:

1. Inspect the existing source code, database schema, CLI commands, and tests.
2. Identify the current implementations of metadata filtering and text search.
3. Reuse existing code where practical.
4. Do not redesign working functionality without a clear reason.
5. Do not assume that proposed commands, tables, or features already exist.

Keep the implementation deterministic. Do not introduce an LLM dependency into normal search operations.

## 2. Existing search functionality

The existing command is:

```bash
kbmeta search <TEXT> [OPTIONS]
```

Current options include:

- `--tag`
- `--topic`
- `--tech`
- `--lang`
- `--doc-type`
- `--title`
- `--format`
- `--limit`

Text search covers:

- title
- description
- tags
- topics
- technologies
- languages

Preserve the existing CLI interface and output formats.

The existing metadata expression syntax uses:

- `word1,word2` — OR
- `+word1,+word2` — all required
- `+word1,-word2` — required and excluded

Inspect the actual parser before modifying it. Reuse it where possible rather than introducing a second, inconsistent expression grammar.

## 3. Vocabulary management

Implement vocabulary management as an offline operation.

The purpose is to group equivalent metadata values under canonical names and define aliases.

The workflow is:

1. Export existing vocabulary from SQLite.
2. Edit the exported YAML manually or with an LLM.
3. Import and validate the YAML.
4. Use the approved aliases during search.
5. Repeat as the knowledge base grows.

### 3.1 YAML format

Use YAML as the editable vocabulary format.

Initial proposed structure:

```yaml
version: 1

technologies:
  groups:
    git:
      aliases:
        - git scm
        - git version control
    github:
      aliases:
        - github.com
  no_aliases:
    - rust
    - python

topics:
  groups:
    version-control:
      aliases:
        - source control
        - source-code-management
        - scm
  no_aliases:
    - concurrency

tags:
  groups:
    performance:
      aliases:
        - optimization
        - optimisation
  no_aliases:
    - debugging

languages:
  groups:
    english:
      aliases:
        - en
  no_aliases:
    - rust
    - python
```

`groups` defines canonical names and their aliases.

`no_aliases` lists known vocabulary values that do not currently need aliases.

Keep namespaces separate. An alias in `technologies` must not automatically apply to `topics`, `tags`, or `languages`.

### 3.2 Export

Provide a command equivalent to:

```bash
kbmeta vocabulary export --output vocabulary.yaml
```

Requirements:

- Read distinct values from the existing metadata tables.
- Preserve previously approved groups and aliases.
- Add newly discovered values to `no_aliases`.
- Do not silently remove existing groups or aliases.
- Produce valid, deterministic YAML.

### 3.3 Import

Provide a command equivalent to:

```bash
kbmeta vocabulary import vocabulary.yaml
```

Support:

```bash
kbmeta vocabulary import vocabulary.yaml --dry-run
```

Validate before modifying the database.

Reject:

- Invalid YAML.
- Unsupported schema versions.
- Empty names.
- Duplicate canonical names within a namespace.
- An alias assigned to multiple canonical groups in the same namespace.
- A value appearing in both `groups` and `no_aliases`.
- Invalid namespace names.

Use a database transaction. An invalid import must not leave partial changes.

Report additions, changes, and removals. Do not silently overwrite conflicting data.

### 3.4 Database design

Inspect the existing schema before choosing the implementation.

Requirements:

- Keep original document metadata unchanged.
- Store canonical vocabulary and aliases separately from source metadata.
- Preserve namespace boundaries.
- Add appropriate indexes and uniqueness constraints.
- Provide a safe schema migration.
- Keep the YAML file as the editable source of truth.

Do not rewrite existing document tags or technologies merely because an alias is defined.

## 4. Alias-aware search

Aliases should improve retrieval without changing stored metadata.

For example:

- A search for `source control` should find documents indexed with `version-control`.
- A search for `github.com` should find documents indexed with `github`.
- A search for `git` must not automatically expand to `github`.

Rules:

1. Resolve aliases within their own namespace.
2. Match aliases case-insensitively.
3. Support multiword aliases.
4. Use direct alias mappings only.
5. Do not recursively expand aliases.
6. Do not expand related concepts.
7. Preserve existing search behaviour when no alias is involved.

Aliases represent equivalent terminology, not related concepts.

For example, Git and GitHub are related but are not synonyms.

## 5. Fuzzy matching

Fuzzy matching is optional and explicitly requested by the query syntax.

Use `~` as a suffix on an individual search term:

```text
git~
+gti~
```

Examples:

```bash
kbmeta search "git ssh"
kbmeta search "+git,+ssh"
kbmeta search "+gti~,+ssh"
```

Expected behaviour:

- `word` — normal matching.
- `+word` — term must match.
- `-word` — term must not match.
- `word~` — fuzzy matching is enabled for this term.
- `+word~` — fuzzy matching is enabled and the term is required.

Fuzzy matching should initially apply only to positive search terms. Reject fuzzy exclusions unless there is a clear, tested implementation.

### 5.1 Matching rules

- Exact matches take priority.
- Exact alias matches take priority over fuzzy matches.
- Fuzzy matching must not be enabled by default.
- Do not fuzzy-match very short terms. Use a minimum length of four characters initially.
- Use a bounded edit distance.
- Avoid unrestricted scans of every document for every fuzzy query.
- Keep matching deterministic.

Inspect the existing search implementation before choosing the fuzzy matching algorithm.

If fuzzy matching requires a vocabulary or token cache, build and reuse it efficiently.

Do not introduce a heavyweight search dependency without demonstrating a practical benefit.

## 6. Search expression semantics

Preserve the current expression semantics.

For free-text search, establish whether the existing parser already supports the same syntax. If it does not, extend or reuse the parser rather than silently assuming it works.

The intended semantics are:

- Bare terms: OR.
- Required terms (`+`): AND.
- Excluded terms (`-`): AND NOT.
- Fuzzy marker (`~`): optional typo matching for that term.

Do not confuse metadata filters with free-text expressions. Keep their behaviour consistent and document any differences.

Add tests for combinations of ordinary, required, excluded, and fuzzy terms.

## 7. Ranking

Keep ranking deterministic.

Use the existing scoring implementation if one exists. Otherwise, start with these relative field weights:

| Field | Weight |
|---|---:|
| Title | 10 |
| Description | 5 |
| Technology | 5 |
| Topic | 4 |
| Tag | 3 |
| Language | 2 |

Exact canonical matches should rank above alias matches. Fuzzy matches should rank below exact and alias matches.

Avoid adding complex ranking logic until there is test data demonstrating that it improves results.

## 8. Performance and dependencies

The application must remain suitable for local use and small knowledge bases.

- SQLite remains the primary search database.
- No LLM calls during search.
- No network access.
- No unnecessary background services.
- Avoid repeated vocabulary loading and normalization.
- Use prepared SQL statements.
- Keep database migrations explicit and safe.

Do not optimize prematurely. Measure any claimed performance improvement.

## 9. Testing

Add unit and integration tests covering:

### Vocabulary

- Export existing vocabulary.
- Export with previously approved aliases.
- Import valid YAML.
- Import with new vocabulary values.
- Invalid YAML.
- Duplicate aliases.
- Conflicting canonical names.
- Transaction rollback on failure.
- Dry-run without database changes.

### Search

- Existing searches still work.
- Exact canonical matches.
- Exact alias matches.
- Multiword aliases.
- Namespace separation.
- No expansion of related concepts.
- Required and excluded terms.
- Fuzzy matching enabled and disabled.
- Short terms do not trigger fuzzy matching.
- Exact matches rank above alias and fuzzy matches.

## 10. Delivery

Implement in small, reviewable steps.

After implementation, provide:

1. Summary of changes.
2. Database migration details.
3. New CLI usage examples.
4. Test results.
5. Any compatibility issues.
6. Any decisions that required assumptions.

Do not silently change existing CLI behaviour or metadata.

If the current architecture makes a requirement impractical, explain the limitation before introducing a substantially different design.