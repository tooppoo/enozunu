# Inherit Manifests with Additive `extends` Composition

- Status: Accepted
- Created: 2026-12-19T06:01:00Z
- Amended by: [Compose Root Instructions from an Ordered Source List](20261229T031947Z_ordered-instruction-sources.md), which turns an instruction source into an ordered list, makes a plain redeclaration append to it, and changes its provenance shape
- Amended by: [Split Manifests Instead of Overriding Inherited Instructions](20261229T083439Z_split-manifests-instead-of-instruction-override.md), which removes the instruction override and checks `when` on the effective manifest
- Amended by: [Extend Several Manifests](20261229T115216Z_extend-several-manifests.md), which replaces single inheritance, its 32-edge limit, and the rule for selections repeated by unrelated manifests

## Context

Projects that share Skills, agents, instruction sources, and consumer selections must copy the same declarations into every `enozunu.kdl`, and the copies drift.

[Issue #41](https://github.com/tooppoo/enozunu/issues/41) asks for manifest inheritance from Git, local, and Gist sources with additive composition, on top of the instruction generation contract of [issue #38](https://github.com/tooppoo/enozunu/issues/38) recorded in [the root repository instructions ADR](20260803T172859Z_generate-root-repository-instructions-from-manifest.md).

This changes the manifest contract, lock and provenance contents, and the safety model for `local` paths, so it is recorded as an ADR. Several features landed after the issue was written — cross-target `use-same-*` reuse and duplicate-selection normalization (issue #60), Skill frontmatter overrides (issue #84), and the `add-skill` / `use-skill` editing commands (issue #71) — and the issue does not say how they interact with inheritance; those decisions are recorded here too.

## Decision

### `extends` reuses source references

A manifest declares at most one root-level `extends` holding exactly one `git`, `local`, or `gist` block. It is parsed by the shared source reference parser as a file-shaped reference, so it accepts exactly the provider contracts (`url` + one selector + `path`, `path`, `id` + `revision` + `file`) and no manifest-specific field.

`ManifestReference` is a newtype over `SourceReference` built only by the parser, which refuses a Gist root selector. Resolution, deduplication, and lock handling go through the same per-run session as artifact sources, so one Git `(url, selector)` used by a manifest and a Skill resolves once and records one lock entry.

### Layers compose additively, base first

Each manifest is parsed as a layer with layer-local validation; a layer may be a fragment. Layers compose from the deepest base to the root manifest:

- provider merge keys (`skill <name>`, `agent <name>`, `instruction claude|codex`) may be declared once per chain; a redeclaration is an error even when identical, naming both manifests, except for explicit instruction source replacement (instruction targets now append: [ordered source list ADR](20261229T031947Z_ordered-instruction-sources.md#extends))
- consumer `use-skills` / `use-agents` concatenate in chain order, keeping every `when`
- instruction sources alone can be replaced explicitly, per issue #96; removal, generic merge strategies, and implicit last-wins are unsupported

References are validated per layer against the providers declared in that layer and its bases, never only on the final composition, so a base cannot depend on a descendant. The effective manifest must declare `consumer`.

Single inheritance only; transitive chains are allowed up to 32 edges; cycles are rejected by identity (`url` + resolved revision + `path` for Git, canonical path for local, `id` + `revision` + `file` for Gist).

### Explicit instruction source replacement (#96)

Removed by [Split Manifests Instead of Overriding Inherited Instructions](20261229T083439Z_split-manifests-instead-of-instruction-override.md).

A derived layer can declare `override=#true` (KDL v2 boolean syntax) on an instruction target only when its ancestors already declare that target. Omission or `#false` keeps additive composition. Same-layer duplicates, missing inherited targets, misplaced properties, and non-boolean values are errors. The new source is resolved by the existing source parser, including layer-local `use-same-instruction`. An inherited alias remains bound to its original source even when the referenced target is replaced later.

Composition keeps the replacing source and its declaring layer, with a base-first history of replaced and replacing layers. Provenance emits this as `instruction_override_history` on affected entries only. The resolver plans only effective sources, so unused replaced sources need no resolution or new lock entries. The existing lock cleanup policy continues to apply. Consumer usage, including `when` and order, is inherited as before. The same composition validates edits and summon and preserves layer-local validation boundaries.

### Instruction generation is unchanged

Inheritance only decides the effective manifest. Instruction rendering, ownership, target safety, provenance entry identity (`kind: instruction`, `source_name: claude|codex`), and atomicity remain the responsibility of the root repository instructions ADR and are applied to the effective manifest as they are to a standalone one.

### `local` paths resolve from the declaring manifest

Every provider declaration keeps the layer that introduced it. A `local.path` resolves from the directory of that manifest. In a manifest read from a Git or Gist source, a `local` reference is content of that source: the canonical result must stay inside the source's content root. This is a resolution context for `SourceReference::Local`, not a new source kind.

### One lock for the chain

Only the lock file next to the root manifest is read and written. Mutable `extends.git` selectors follow the existing lock semantics; `--frozen` fails at the first unlocked selector it discovers — nested manifests cannot be enumerated before their parents are read — and always before any write.

### Decisions for features newer than the issue

1. **Duplicate selections.** Inside one manifest a repeated selection stays valid and normalizes to one write (issue #60). Across manifests of a chain, selecting the same Skill or agent for the same target is an error, with or without `when`, because it is a second claim from a different manifest on the same target path.
2. **`use-same-*` is layer-local.** `use-same-skills`, `use-same-agents`, and `use-same-instruction` resolve inside the declaring manifest, as part of layer parsing. Resolving them against the composed chain would make a base manifest's meaning depend on what its descendants declare.
3. **Skill overrides compose additively.** Overrides for one target and Skill combine across layers; an override on a key an inherited manifest already overrides is an error, and an override must target a Skill selected in the same manifest or a base.
4. **`validate` resolves the chain.** It reads but never writes the lock, so validation of an inheriting manifest checks the same effective manifest `summon` would use. A manifest without `extends` never reaches the resolver.
5. **Editing commands resolve the chain and edit only the root.** `add-skill` and `use-skill` decide no-ops and conflicts from the effective manifest, so they resolve the chain as `validate` does (reading the lock, never writing it) and re-validate the edited root in its place in the chain. Something already inherited is a no-op; a different source for an inherited Skill name, or a `--when` on a selection a base owns, fails and names that manifest, since either would override or repeat an inherited declaration. Refusing inheriting manifests was rejected in review: commands must be able to add to a manifest that uses `extends`.
6. **Provenance gains the chain only when used.** `manifest_chain` (deepest base to root) and per-entry `declared_in` are written only for runs that use `extends`, in the same typed shapes as `source` objects, so a standalone manifest's record is unchanged.

### Safety and compatibility

Inherited manifests must be regular, non-symlinked UTF-8 files; remote ones must stay inside their content root. Runs that use `extends` additionally reject targets overlapping any filesystem manifest of the chain; standalone manifests keep their existing checks. All manifests, sources, and instruction renders are checked before the first target write.

`config-version` and the lock version stay `1`. A manifest without `extends` parses, validates, plans, locks, and records provenance exactly as before; older binaries reject manifests that use `extends`.

## Alternatives Considered

### Last-wins override of inherited declarations

Rejected because a derived manifest could silently change what a shared base means, and a reviewer of the derived manifest could not tell which declarations are effective. Additive composition keeps every effective declaration attributable to exactly one manifest.

### A manifest-specific reference type

Rejected because it would duplicate Git, Gist, and local parsing, resolution, and lock semantics, and drift from them. A newtype over `SourceReference` keeps one implementation.

### Resolving `use-same-*` against the composed chain

Rejected because the same base manifest would expand differently under different descendants, and its references could no longer be checked when the base itself is validated.

### Reading lock files of inherited manifests

Rejected because two lock files could disagree about one selector; the root lock is the single resolution input, matching [the lockfile ADR](20260724T021001Z_lockfile-based-reproducibility.md).

## Consequences

### Positive Consequences

- Shared configuration lives in one manifest and is reused with the same reproducibility guarantees as any source.
- Every effective declaration and selection is attributable to one manifest, in diagnostics and in provenance.

### Negative Consequences

- A derived manifest cannot adjust an inherited declaration; it must ask the base to change, or stop inheriting.
- Editing commands cannot change anything an inherited manifest declares or selects; those changes belong in that manifest.
- `--frozen` reports one missing nested `extends.git` entry per run, because later manifests are unknown until earlier ones are read.

### Neutral Consequences

- Provenance shape grows only for runs that use `extends`; the record remains inspection-only output.
