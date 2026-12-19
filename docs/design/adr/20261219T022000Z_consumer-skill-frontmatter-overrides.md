# Consumer-scoped Skill frontmatter overrides

- Status: Accepted
- Created: 2026-12-19T02:20:00Z

## Context

[Issue #84](https://github.com/tooppoo/enozunu/issues/84) describes consumers reusing upstream Skills whose native settings need project-specific changes. Maintaining a fork or another source for small configuration changes creates unnecessary maintenance. Editing generated files loses those changes at the next summon.

The materializer already resolves sources through the lock and replaces generated artifacts. Consumer selections may be reused across targets with `use-same-skills`.

## Decision

A consumer may declare independent `override-skill` nodes naming Skills in its effective selection. Each declaration contains one or more `frontmatter "SKILL.md"` blocks. Each block declares top-level `set` and `remove` operations. The conflict identity is (consumer, Skill ID, file, key). Repeating a key is an error even when the operations are identical. Disjoint operations compose in declaration order. In a future implementation of [manifest inheritance (#41)](https://github.com/tooppoo/enozunu/issues/41), aggregate overrides additively across layers using this same conflict identity and validate selections at each composition prefix, following #41. Overrides can refer to selections declared in the current or inherited layers. `use-same-skills` continues to reuse selections and usage rules. Overrides belong to the declaring consumer.

`set` adds a missing key or replaces its complete value. `remove` requires an existing key, including one whose value is null. A Skill with an override requires an existing, explicitly delimited YAML mapping. An explicit empty mapping is valid. A missing, empty-document, malformed, ambiguous, or non-mapping frontmatter is an error. Removing the last key yields an empty mapping.

Values declared in the manifest are KDL strings and booleans (`#true` and `#false`). An operation can carry one optional condition, `expect <value>` or `expect-absent`, checked against the original source key before the operation. Equality includes the value type. A missing key differs from a key with a null value. A failed condition is an application error. The conditions are recorded in provenance with the successful operations.

YAML frontmatter is parsed and deterministically serialized using a YAML mapping. Unspecified values are retained, including nested values, while representation details such as comments, quotes and whitespace may change. The body after the closing delimiter and sibling files are preserved byte for byte. Top-level merge keys are rejected because implicit fields make key presence and removal ambiguous. Skill files without overrides continue to follow the existing verbatim policy.

All override rendering and source checks complete before target writes. The materializer prepares the overridden Skill directory independently before replacing its target. Git, Gist and local sources share the same application rules. The resolved source and cache are read-only for this transformation. Only successful materializations record overrides. The lock remains the source-resolution input and records no override data.

The consumer specifies the target-native changes. Enozunu applies them mechanically, and the target AI owns their meaning. `when` and `use-skills` do not automatically change native settings. See [the existing materialization ADR](20260711T184657Z_materialize-claude-and-codex-without-semantic-conversion.md).

## Alternatives considered

- Requiring an existing key for `set` would force a second operation to introduce a new setting. Optional expectations allow consumers to require presence or absence where upstream drift matters.
- Treating an absent `remove` as a no-op could hide an upstream rename or a misspelled field.
- Creating missing frontmatter could conceal upstream loss of configuration.
- General deep merge or last-value-wins across declarations would make conflicts implicit and depart from the additive model of #41.
- Patching YAML text would complicate unambiguous key identification and typing. Parsing and serialization allow explicit structural validation at the cost of presentation changes.

## Consequences

- Each target can adapt the same source independently with traceable, deterministic operations.
- Expectations allow consumers to fail on upstream value changes, including type changes, and require manifest or source correction before replacing generated output.
- Consumers who depend on original YAML comments or formatting must manage those details at the source.
- Runtime behavior is governed by the target AI and its permissions. Testing the target runtime remains a separate verification activity.
