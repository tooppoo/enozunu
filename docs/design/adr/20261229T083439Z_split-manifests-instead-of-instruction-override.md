# Split Manifests Instead of Overriding Inherited Instructions

- Status: Accepted
- Created: 2026-12-29T08:34:39Z

## Context

[The `extends` ADR](20261219T060100Z_manifest-inheritance-with-extends.md) lets a derived manifest replace inherited instruction sources with `override=#true`, so a project can keep the shared Skills and `when` rules but write its own instructions. [The ordered source list ADR](20261229T031947Z_ordered-instruction-sources.md) then made a plain redeclaration append.

With appending in place, splitting a shared manifest gives the same choice: the project extends the part it wants. Keeping `override` as well means every composition rule has to say what a replacement removes, and that has no good answer once several inherited manifests share a base ([issue #106](https://github.com/tooppoo/enozunu/issues/106)).

Splitting did not cover the original use, though. A `when` rule had to find an instruction source in its own manifest or a base, so a manifest with Skills and `when` rules but no instructions was rejected. [Issue #105](https://github.com/tooppoo/enozunu/issues/105) changes both.

## Decision

### `override` is removed

The `override` property must be rejected on every node, whatever its value, with a diagnostic that names the replacement: extend a manifest that does not declare the instructions. Declaring an instruction target always appends to the inherited list. Provenance no longer records `instruction_override_history`; the record stays at version `2`, which has not been released with that field.

### `when` is checked on the effective manifest

A target with `when` rules must have an instruction source once all manifests are composed. Any manifest of the chain may declare it, including one that extends the manifest with the rule. If none does, the diagnostic names each manifest that declares `when` rules for the target.

Skill and agent references are still checked per manifest, against that manifest and its bases. They name a specific provider, so a base that relied on a descendant would mean something different under each one. A `when` rule names no provider; it only needs a generated file to appear in.

## Alternatives Considered

### Keep `override` next to appending

Rejected because it duplicates what splitting offers and complicates every later composition rule.

### Remove `override` and keep the per-manifest `when` check

Rejected because a shared manifest could then offer `when` rules only together with instructions, which is the case `override` was added for.

## Consequences

### Positive Consequences

- Instruction composition has one rule: join the lists in chain order.
- A manifest can bundle a Skill with its `when` rules and leave the instructions to whoever extends it.

### Negative Consequences

- A project cannot drop the instructions of a shared manifest it cannot split; it has to stop extending that manifest and declare what it needs.
- Manifests that use `override`, which 0.9.0 accepted, fail until they are migrated.
- `enozunu validate` rejects a manifest with `when` rules and no instructions when run on that manifest alone, as it already does for a manifest without `consumer`.

### Neutral Consequences

- `config-version` stays `1`, following the earlier removal of `same-as`.
