# Compose Root Instructions from an Ordered Source List

- Status: Accepted
- Created: 2026-12-29T03:19:47Z
- Amended by: [Split Manifests Instead of Overriding Inherited Instructions](20261229T083439Z_split-manifests-instead-of-instruction-override.md), which removes `override=#true` and `instruction_override_history`

## Context

[The root repository instructions ADR](20260803T172859Z_generate-root-repository-instructions-from-manifest.md) gives each target AI exactly one base document. Common principles, domain rules, tool rules, and project rules therefore have to be merged by hand into one file before Enozunu can use them, and that file cannot be reused in parts.

[Issue #100](https://github.com/tooppoo/enozunu/issues/100) asks for several sources per target. The decision changes the manifest contract, the provenance shape, and CLI output, and it amends two accepted decisions, so it is recorded here.

## Decision

### A target declares an ordered list

`provider.instructions.<target>` must contain one or more `git` / `local` / `gist` blocks or `use-same-instruction` nodes, freely mixed. Their documents are joined in declaration order. The order is output order only; it does not express which instruction takes precedence.

Each document is normalized separately with the existing rule: line endings become LF and trailing line terminators are dropped. Non-empty documents are separated by one blank line. Everything else, including leading blank lines, a byte order mark, an unclosed code fence, or a marker comment inside a source, must stay verbatim. A single-source target therefore produces the same bytes as before.

### `use-same-instruction` expands in place

The node expands the referenced target's effective list at its own position and may appear more than once, as `use-same-skills` does. It still resolves inside the declaring manifest only.

### Repeated references are allowed and reported

Enozunu must not deduplicate sources. When one generated file includes the same reference more than once, `validate` and `summon` print one `warning[duplicate-instruction-source]` per repeated reference to stderr. The exit status and the generated files are unaffected.

Two references are the same when every declared field is equal; a `local` path must also come from the same manifest, because equal relative paths in different manifests name different files. Documents are never compared by content, and different spellings of one location are different references.

This introduces warnings as an output category next to errors: `warning[<code>]: <message>`. There is no option to suppress warnings or turn them into failures.

### Provenance records the list

An instruction entry records `sources`, an ordered array of `source` objects with their `declared_in`, even when there is one source. Skill and agent entries keep `source`. `instruction_override_history` records `replaced` as an array, because one replacement can replace sources from several manifests.

The record version becomes `2`. [The Git exact revision selector ADR](20260712T155345Z_git-exact-revision-selector.md#compatibility) lets the shape change without a bump, but this change removes fields a reader may already use, so the version tells the two shapes apart. Enozunu never reads the record back; running `summon` once is the whole migration.

### `extends`

Redeclaring an inherited instruction target was an error unless it set `override=#true`. A plain redeclaration (`override` omitted or `#false`) now appends to the inherited list, base first, and `override=#true` replaces the whole list. Redeclaring a Skill or an agent stays an error, because its name identifies one source rather than a list.

An alias expands before the layers compose. In a derived manifest that appends `project.md` to `claude` and declares `codex { use-same-instruction "claude" }`, Codex gets `project.md` without the documents `claude` inherits. A later manifest that extends or replaces `claude` does not change an inherited alias either. This keeps the meaning of each manifest independent of its descendants, as [the `extends` ADR](20261219T060100Z_manifest-inheritance-with-extends.md) requires.

## Non-Goals

- removing or replacing one source of an inherited list
- resolving contradictions between documents, or merging them by Markdown structure
- naming instruction sources

## Alternatives Considered

### Keep `source` for one-source instructions

Rejected because readers would have to probe which field is present, and adding a second source would change the shape of an entry. The cost of the chosen shape is one diff in every committed provenance record.

### Reject repeated references

Rejected because an alias expansion can repeat a document without a mistake in either declaration. A silent repeat was also rejected, since it is usually unintended.

### Remove repeated documents

Rejected because the output would no longer follow from the declared order alone, and choosing which occurrence to keep is a decision about instruction meaning.

## Consequences

### Positive Consequences

- Shared and project-specific instructions can be maintained, locked, and reused as separate files.
- Instruction sources follow the same expansion rule as consumer selections, implemented by one resolver.

### Negative Consequences

- Every project gets a one-time provenance diff on the next `summon`.
- A derived manifest that redeclares an inherited instruction target by mistake is no longer rejected; it generates both documents.
- A strict CI cannot fail on warnings until an option for that exists.

### Neutral Consequences

- `config-version` and the lock version stay `1`. Older binaries reject a target with several sources instead of generating a partial file.
