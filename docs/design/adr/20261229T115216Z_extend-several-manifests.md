# Extend Several Manifests

- Status: Accepted
- Created: 2026-12-29T11:52:16Z

## Context

[The `extends` ADR](20261219T060100Z_manifest-inheritance-with-extends.md) allows one manifest per `extends`. Configuration prepared per purpose, such as one manifest for a language and one for a tool, therefore cannot be combined: a project copies declarations, or someone maintains a manifest for every combination.

[Issue #106](https://github.com/tooppoo/enozunu/issues/106) asks for several manifests in one `extends`. [Removing the instruction override](20261229T083439Z_split-manifests-instead-of-instruction-override.md) made this possible without deciding what a replacement means when several manifests share a base.

## Decision

### One `extends` lists the manifests

`extends` holds one or more `git`, `local`, or `gist` blocks. Repeating the same reference is an error, as is a second `extends`.

### Declaration order, bases first, each manifest once

Manifests compose in declaration order, each directly after the manifests it extends, and the root manifest last. A manifest reached again keeps its first position. The order decides where output appears and never which declaration wins.

A manifest is identified by its content source, resolved revision, and path. A manifest that a Git or Gist manifest extends through `local` is content of that source, so it has the same identity as one extended there directly. Otherwise, listing a repository's `base.kdl` next to a manifest that extends `base.kdl` locally would compose it twice.

### Manifests listed together stay independent

A manifest may refer only to Skills and agents that it or its bases declare. What a manifest means therefore does not depend on what a project lists beside it.

| Repeated across manifests | One extends the other | Neither extends the other |
| --- | --- | --- |
| Skill or agent declaration | Error | Error that suggests a common base |
| Skill or agent selection | Error | Allowed; every `when` is kept and the artifact is placed once |
| Override of the same Skill key | Error | Error |

The selection rule differs because a derived manifest can see the inherited selection, while two independent manifests cannot see each other's.

### One file at two revisions is an error

If neither manifest extends the other, the same file at two revisions is rejected, and both paths are shown. Instruction sources append, so the two versions of a document would otherwise both be generated without any error.

### Limits and records

A run reads at most 33 manifests including the root, which for a single chain equals the earlier limit of 32 edges. The root lock file still covers every manifest. `manifest_chain` lists each manifest once in composition order and keeps its shape.

## Alternatives Considered

### Last-listed manifest wins

Rejected for the reason the `extends` ADR rejects last-wins overrides: a reader could not tell which declarations are effective.

### Compose the whole list before checking references

Rejected because a manifest would be valid or invalid depending on what is listed beside it, and could not be checked by itself.

### Let the newest of two revisions win

Rejected because branches, tags, and commits have no order that Enozunu could use.

## Consequences

### Positive Consequences

- Manifests prepared per purpose can be combined without copying or a manifest per combination.
- A shared base needs no coordination between the manifests that extend it.

### Negative Consequences

- Manifests that declare the same Skill name cannot be combined until the declaration moves to a common base.
- Manifests that pin different revisions of one base cannot be combined until they agree.

### Neutral Consequences

- `config-version` and the provenance version are unchanged, and a single `extends` keeps its output.
