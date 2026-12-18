# Define Skill Frontmatter Override Operations

- Status: Proposed
- Created: 2026-12-18T14:36:03Z

## Context

[Issue #84](https://github.com/tooppoo/enozunu/issues/84) proposes explicit consumer-scoped overrides of the YAML frontmatter in a Skill's root `SKILL.md`.
A consumer may need to introduce a setting absent from the upstream Skill, replace its value, or delete a setting supplied by the provider.
The operation contract determines how users notice changes to upstream content and which inputs can be transformed safely.

## Decision

An override requires an existing, explicitly delimited YAML frontmatter document whose root is a mapping.
A missing frontmatter block, an empty or null document, a non-mapping document, and malformed or ambiguous YAML are application errors.
An explicit empty mapping (`{}`) is valid.

`set` writes a top-level key with the declared value, adding the key if it is absent or replacing its entire value if present.
`remove` deletes an existing top-level key, including a key whose value is null, and fails if the key is absent.
Removing the last key leaves an empty mapping in the frontmatter.

An application error must leave the existing target artifact intact, as required by issue #84.
Each attempt applies the declarations to the resolved source content, so repeating a successful `remove` against the same source succeeds on subsequent materializations.

This decision concerns key presence and the required frontmatter shape.
Value types, YAML representation, composition across manifest layers, and optional checks of source values require their own decisions.

## Alternatives Considered

### Require an existing key for `set`

This would expose the disappearance of an upstream key, but consumers would need a further operation to introduce a setting absent from the source.
A single `set` operation covers both cases because its declared value determines the desired result.

### Treat an absent key as a successful `remove`

This would accommodate sources that independently delete the same field.
It would also silently accept a misspelled key or an upstream rename, concealing the fact that the declared deletion has no effect.

### Create frontmatter when it is absent

This would allow consumers to add configuration to a source with a body alone.
It would expand the operation to constructing a new document structure, and an accidental loss of source frontmatter could go unnoticed.

## Consequences

- Consumers can introduce a setting or replace its value using one operation.
- A missing deletion key or missing mapping requires an explicit manifest or source correction before materialization can succeed.
- A Skill selected without an override continues to follow the existing artifact shape contract in [the Claude and Codex materialization ADR](20260711T184657Z_materialize-claude-and-codex-without-semantic-conversion.md).
