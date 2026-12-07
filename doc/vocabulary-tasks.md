# kbmeta: Vocabulary Normalisation and Retrieval Improvements

## 1. Project context

`kbmeta` is a Rust-based knowledge-base indexing and retrieval tool.

It uses SQLite for its metadata index. Markdown documents remain the source of truth.

Existing metadata fields:

- tags
- topics
- technologies
- languages
- document type
- title
- description

Current SQLite schema includes:

- `documents`
- `tags`
- `topics`
- `technologies`
- `languages`
- `document_tags`
- `document_topics`
- `document_technologies`
- `document_languages`

The existing CLI supports:

- `kbmeta query` — precise metadata filtering
- `kbmeta search` — broad text search across indexed metadata
- `kbmeta index` — rebuild the index
- `kbmeta scan` — check metadata
- `kbmeta cook` — document processing pipeline

The existing `search` command supports:
- Text search across title, description, tags, topics, technologies and languages.
- Explicit metadata filters using the existing expression syntax.
- JSON, files, table and Markdown output.
- Result limits and `--fail-empty`.

Do not redesign or break existing command behaviour without a clear reason.

## 2. Problem

The knowledge base is growing. Metadata values are not necessarily consistent.

Examples of potential variations:

- Git / git / Git SCM
- version-control / source-control
- different abbreviations and alternative spellings

This creates vocabulary fragmentation and reduces retrieval quality.

Small local LLMs also have limited context windows. Supplying the complete metadata vocabulary to the model for every request is undesirable.

The objective is to move vocabulary management and normalisation into Rust/SQLite, keeping LLM requests small.

## 3. Proposed architecture

Separate the system into three responsibilities:

1. Vocabulary management.
2. Query interpretation and alias resolution.
3. Document retrieval and answer generation.

The LLM should not need to know the complete metadata taxonomy.

### Vocabulary management

Periodically collect distinct metadata values from SQLite.

Generate a vocabulary export:

```bash
kbmeta vocabulary --format json
```

An LLM can process this export in batch mode and propose groups of related terms.

The grouping process must distinguish:

- Synonyms.
- Abbreviations.
- Alternative spellings.
- Related concepts.
- Parent/child concepts.

Only genuine synonyms, abbreviations and spelling variants should normally become aliases.

Related concepts must not automatically become aliases.

For example:

- Git and Git SCM may be aliases.
- Git and GitHub are related but distinct.
- GitHub and GitHub Actions are related but distinct.

LLM-generated groupings must be proposals requiring validation. Do not automatically merge metadata values.

## 4. Vocabulary and alias database

Investigate an implementation based on canonical concepts and aliases.

A possible schema:

```sql
CREATE TABLE concepts (
    id INTEGER PRIMARY KEY,
    namespace TEXT NOT NULL,
    canonical_name TEXT NOT NULL,
    UNIQUE(namespace, canonical_name)
);

CREATE TABLE concept_aliases (
    id INTEGER PRIMARY KEY,
    concept_id INTEGER NOT NULL,
    alias TEXT NOT NULL,
    UNIQUE(concept_id, alias),
    FOREIGN KEY(concept_id) REFERENCES concepts(id)
);
```

### Approved group format

Phase 2 groups are managed separately from `.kb/vocab/*.yaml`. Those YAML files
are currently used by document processing and interpret aliases as
case-insensitive canonicalization rules. Do not import them automatically.

The group interchange format is JSON. `values` are exact, case-sensitive
spellings already used in indexed metadata; `aliases` are additional terms
approved for future query matching and need not currently occur in metadata.
The canonical name is the concept's stable label. All four namespaces are
present, even when empty:

```json
{
  "tags": [],
  "topics": [],
  "technologies": [
    {
      "canonical": "Git",
      "values": ["Git", "git"],
      "aliases": ["Git SCM"]
    }
  ],
  "languages": []
}
```

`kbmeta vocabulary --format json` remains the Phase 1 export of observed
metadata values. `kbmeta vocabulary groups export` exports approved groups from
SQLite. `kbmeta vocabulary groups import <file>` validates a complete group
document and atomically replaces the approved groups in SQLite. Import never
changes indexed metadata or Markdown files.

Validation is exact and case-sensitive within a namespace. Canonical names,
values, and aliases must be non-empty and have no surrounding whitespace. A
term cannot resolve to concepts with different canonical names in the same
namespace. The same spelling remains allowed in different namespaces.

The existing `.kb/vocab` groups need manual review before anyone transfers
them. Examples that should not be accepted as synonym groups include `github`
under the `version-control` tag, `bash` under `shell`, and `tcp` under the
`networking` topic. These can be related concepts, implementations, or protocols
rather than equivalent terms. Existing technology entries such as `Git` with
alias `git` are a better example of spelling variants, though actual metadata
values should be confirmed in the Phase 1 export.

Namespaces:

- tag
- topic
- technology
- language

Important requirements:

- The same spelling may exist in different namespaces.
- Canonical concepts must remain namespace-specific.
- Aliases must not silently change original document metadata.
- Existing metadata and document relationships must remain intact.
- Do not lose distinctions between related technologies or topics.

Consider whether a separate mapping table is needed to associate existing metadata entries with canonical concepts.

Prefer a migration strategy that preserves the existing index and supports rebuilding it.

## 5. Alias resolution

Implement deterministic alias lookup in Rust/SQLite.

When searching, a term should resolve to its canonical concept and known aliases.

Example:

```text
Input: Git SCM

Resolved:
- git
- git scm
```

Search should consider both the original term and its resolved aliases.

Alias resolution must not require an LLM.

Do not automatically expand a term to all related concepts.

Keep namespace boundaries intact.

For example, a technology alias should not automatically become a topic alias.

## 6. Query interpretation

The intended retrieval workflow is:

```text
User question
      |
      v
LLM extracts search terms
      |
      v
Compact JSON request
      |
      v
kbmeta resolves aliases
      |
      v
SQLite search
      |
      v
Candidate documents
      |
      v
Read selected documents
      |
      v
LLM generates answer
```

The LLM should extract a small set of important search terms and concepts.

Example:

User question:

"How do I configure Git authentication using SSH?"

Possible output:

```json
{
  "terms": [
    "git",
    "authentication",
    "ssh"
  ]
}
```

The complete vocabulary must not be included in this request.

Alias resolution and retrieval happen inside `kbmeta`.

## 7. Batch vocabulary processing

Introduce a workflow for vocabulary maintenance.

Proposed stages:

1. Export distinct metadata values from SQLite.
2. Submit the vocabulary to an LLM in batch mode.
3. Receive proposed canonical groups and aliases.
4. Validate the proposals.
5. Import approved groups into SQLite.

The vocabulary export should be compact and deterministic.

The import process should validate:

- Namespace.
- Canonical name.
- Alias uniqueness within its namespace.
- Conflicting alias mappings.
- Invalid or empty values.

Do not let the LLM modify the SQLite database directly.

Keep vocabulary generation and approval separate from document indexing.

## 8. User-interest profile

A future extension may maintain a lightweight profile of frequently used concepts.

For example:

```json
{
  "technologies": [
    "rust",
    "embedded-linux",
    "mqtt"
  ],
  "topics": [
    "architecture",
    "performance",
    "verification"
  ]
}
```

This information may be used as a ranking boost.

It must not be a hard search filter.

A document about an unfamiliar subject must not be excluded merely because it is outside the user's usual interests.

Do not implement this feature in the initial phase unless the existing architecture makes it trivial.

## 9. Context-window constraints

The system is intended to work with small local LLMs.

Important constraints:

- Do not send the complete vocabulary with every request.
- Do not send all candidate documents to the model.
- Keep query extraction output compact.
- Resolve aliases outside the LLM.
- Retrieve only selected documents.
- Avoid unnecessary LLM calls.

The normal retrieval process should require two LLM requests:

**Request 1: Query understanding**

Extract important search terms and concepts.

**No LLM: Retrieval**

Resolve aliases, search SQLite, rank and select candidates.

**Request 2: Answer generation**

Read selected documents and generate the answer.

Document excerpt selection may be added later if document sizes become a context-window problem.

## 10. Implementation phases

### Phase 1 — Vocabulary export

Implement:

```bash
kbmeta vocabulary --format json
```

Requirements:

- Export distinct values from existing metadata tables.
- Preserve namespaces.
- Deterministic ordering.
- Avoid duplicate values within a namespace.
- No LLM dependency.

### Phase 2 — Canonical concepts and aliases

Design and implement the SQLite schema.

Add validated import/export support for vocabulary groups.

Preserve existing metadata.

The group document format and validation rules are defined above. Import
replaces the approved group set atomically and does not ingest `.kb/vocab`
automatically.

### Phase 3 — Alias-aware search

Extend the existing `kbmeta search` implementation.

Requirements:

- Resolve aliases before or during SQLite matching.
- Search original terms and approved aliases.
- Preserve existing metadata filter semantics.
- Do not change existing `query` behaviour.
- Keep ranking deterministic.
- Avoid unnecessary database queries.

### Phase 4 — Query extraction integration

Define a compact JSON contract for LLM-generated search terms.

Keep this independent of the database implementation.

Do not make `kbmeta` itself depend on an LLM.

### Phase 5 — Retrieval evaluation

Test against real knowledge-base questions.

Measure:

- Whether relevant documents are found.
- Whether alias resolution improves recall.
- Whether unrelated documents are introduced.
- Number of candidates returned.
- Search latency.
- Context consumed by the LLM.

## 11. Non-goals

Do not:

- Replace SQLite.
- Introduce an external search service.
- Require embeddings or vector databases.
- Make `kbmeta` invoke an LLM.
- Rewrite original Markdown metadata automatically.
- Merge related concepts as synonyms.
- Replace the existing `query` command.
- Make user interests a mandatory filter.

## 12. Instructions for implementation

Before modifying code:

1. Inspect the existing Rust project structure.
2. Locate the current CLI definitions and command handlers.
3. Locate the SQLite schema and migration/indexing code.
4. Understand the existing metadata expression parser.
5. Inspect how `search` currently matches and ranks results.
6. Identify the existing JSON serialization conventions.
7. Propose the smallest compatible implementation.

Do not assume the example schema above is the final design.

Reuse existing abstractions wherever possible.

Prefer small, independently testable changes.

Provide:
- Proposed design.
- SQLite migration strategy.
- Rust module changes.
- CLI changes.
- Tests.
- Backward-compatibility considerations.

Implement incrementally. Do not rewrite unrelated functionality.

## 13. Expected result

The final architecture should have a clear division of responsibility:

- LLM: understand the user's question and generate search terms.
- Rust: resolve vocabulary and aliases.
- SQLite: retrieve and rank documents.
- LLM: read selected content and generate the answer.

The objective is reliable retrieval with small models and limited context windows, without making the knowledge-base processor dependent on a particular LLM.
