# CHANGELOG

## 0.10.0

<!-- rellog:body:start -->
### changed

#### cli

**Breaking: `override` on `provider.instructions.<target>` is removed.** Version 0.9.0 accepted `override=#true` to replace an inherited instruction source. The property is now rejected, whatever its value. To write your own instructions and still inherit Skills, extend a manifest that declares no instructions. If the shared manifest declares both, split it:

```kdl
// skills.kdl: Skills and their `when` rules
enozunu config-version=1 {
  provider { skills { skill "review" { local { path "skills/review" } } } }
  consumer { claude { use-skills "review" { when "reviewing" } } }
}
```

```kdl
// team.kdl: the same Skills plus the shared instructions
enozunu config-version=1 {
  extends { local { path "skills.kdl" } }
  provider { instructions { claude { local { path "team.md" } } } }
}
```

A project with its own instructions extends `skills.kdl` and declares `provider.instructions.claude` itself. A project that also wants the shared instructions extends `team.kdl`.

**Declaring an inherited instruction target adds to it.** Declaring `provider.instructions.<target>` when an inherited manifest already declares it was an error. The new sources now follow the inherited ones.

**A `when` rule can use an instruction source from any manifest in the `extends` chain**, including a manifest that extends the one with the rule. It is still an error if no manifest declares one.

**Provenance is now version 2.** Instruction entries record a `sources` array instead of `source` and `declared_in`, and `instruction_override_history` is gone. If you commit `.enozunu/provenance.json`, run `enozunu summon` once to rewrite it.

### added

#### cli

**Several sources for one instruction file.** `provider.instructions.<target>` accepts several `git`, `local`, and `gist` sources and joins them in the order you list them into `CLAUDE.md` or `AGENTS.md`. `use-same-instruction` can be mixed with them and adds the other target's sources at its position. `validate` and `summon` warn when one file includes the same source more than once.

**Several manifests in one `extends`.** List manifests prepared for different purposes and combine them in a project:

```kdl
extends {
  git { url "https://github.com/example/config"; tag "v1"; path "rust.kdl" }
  local { path "../shared/reportage.kdl" }
}
```

Manifests compose in the listed order, each after the manifests it extends, and a shared base is included once. Manifests listed together cannot use each other's Skills or agents, but they can select the same ones from a shared base. Declaring the same name, overriding the same Skill key, or reaching one `git` or `gist` manifest at two revisions is an error. A run reads at most 33 manifests, including the root.
<!-- rellog:body:end -->

## 0.9.0

<!-- rellog:body:start -->
### added

#### cli

Manifests using `extends` can explicitly replace an inherited Claude or Codex instruction source with `override=#true` on `provider.instructions.<target>`. The replacement supports `git`, `local`, `gist`, and `use-same-instruction`, preserves inherited Skill and agent usages including every `when` rule, and leaves previously resolved inherited aliases intact. Provenance records the instruction replacement history, and replaced sources are resolved and locked only if still used by an effective declaration. An override requires an inherited instruction for the same target; duplicate declarations without an explicit override remain errors.
<!-- rellog:body:end -->

## 0.8.0

### added

#### cli

<!-- rellog:entry:start -->
<!-- rellog:body:start -->
Add manifest inheritance: a manifest may declare one `extends` block with a `git`, `local`, or `gist` source reference to inherit another Enozunu manifest, transitively up to 32 edges. Providers and consumer selections compose additively from the deepest base to the root, keeping every `when`; redeclaring an inherited declaration or reselecting an inherited Skill or agent is an error, and nothing can be overridden or removed. `local` paths resolve from the declaring manifest and stay inside the content of a remote manifest. Mutable `extends.git` selectors are pinned in the root lock file, provenance records the manifest chain and each declaration origin for runs that use `extends`, and `add-skill` / `use-skill` decide against the whole chain while editing only the root manifest.
<!-- rellog:body:end -->

Refs:
- https://github.com/tooppoo/enozunu/issues/41
<!-- rellog:entry:end -->

## 0.7.0

### added

#### cli

<!-- rellog:entry:start -->
<!-- rellog:body:start -->
Add `enozunu add-skill <skill-id> <source>` to declare a Skill from a local directory or GitHub repository, tree, or blob URL, with source validation and confirmation for resolved GitHub references.
<!-- rellog:body:end -->

Refs:
- https://github.com/tooppoo/enozunu/issues/71
<!-- rellog:entry:end -->

<!-- rellog:entry:start -->
<!-- rellog:body:start -->
Add `enozunu use-skill <consumer> <skill-id> [--when <condition>]...` for selecting a declared Skill and appending missing usage rules while preserving existing manifest declarations.
<!-- rellog:body:end -->

Refs:
- https://github.com/tooppoo/enozunu/issues/71
<!-- rellog:entry:end -->

<!-- rellog:entry:start -->
<!-- rellog:body:start -->
Add consumer-scoped `override-skill` declarations for setting and removing top-level Skill frontmatter keys with optional `expect` / `expect-absent` source checks. Apply overrides independently per target before replacement and record successful operations in provenance.
<!-- rellog:body:end -->

Refs:
- https://github.com/tooppoo/enozunu/issues/84
<!-- rellog:entry:end -->

## 0.6.0

### changed

#### cli

<!-- rellog:entry:start -->
<!-- rellog:body:start -->
BREAKING: the use-skills same-as alias is no longer accepted; declare use-same-skills "<target>" instead (use-skills same-as="consumer.<t>.use-skills" becomes use-same-skills "<t>")
<!-- rellog:body:end -->

Refs:
- https://github.com/tooppoo/enozunu/issues/68
<!-- rellog:entry:end -->

<!-- rellog:entry:start -->
<!-- rellog:body:start -->
BREAKING: the instruction same-as alias is no longer accepted; declare use-same-instruction "<target>" inside the target block instead (codex same-as="provider.instructions.claude" becomes codex { use-same-instruction "claude" })
<!-- rellog:body:end -->

Refs:
- https://github.com/tooppoo/enozunu/issues/68
<!-- rellog:entry:end -->

## 0.5.0

### changed

#### cli

<!-- rellog:entry:start -->
<!-- rellog:body:start -->
selecting the same skill or agent more than once in one target is now valid: every declaration and its when rules are kept for instruction generation, while the artifact materializes once per target
<!-- rellog:body:end -->

Refs:
- https://github.com/tooppoo/enozunu/issues/60
<!-- rellog:entry:end -->

### added

#### cli

<!-- rellog:entry:start -->
<!-- rellog:body:start -->
use-same-skills / use-same-agents nodes additively reuse another target's effective use-skills / use-agents sequence at the declaration position, with cycle and absent-target validation
<!-- rellog:body:end -->

Refs:
- https://github.com/tooppoo/enozunu/issues/60
<!-- rellog:entry:end -->

<!-- rellog:entry:start -->
<!-- rellog:body:start -->
use-same-instruction reuses another target's effective instruction source; an instruction source is exactly one of a direct source block, use-same-instruction, or legacy same-as
<!-- rellog:body:end -->

Refs:
- https://github.com/tooppoo/enozunu/issues/60
<!-- rellog:entry:end -->

## 0.4.0

### added

#### cli

<!-- rellog:entry:start -->
<!-- rellog:body:start -->
release archives include a Windows x86_64 binary (enozunu.exe), enabling distribution via Scoop
<!-- rellog:body:end -->
<!-- rellog:entry:end -->

## 0.3.0

### added

#### cli

<!-- rellog:entry:start -->
<!-- rellog:body:start -->
a manifest target can reuse another target's instruction source and use-skills selection with same-as instead of repeating them
<!-- rellog:body:end -->

Refs:
- https://github.com/tooppoo/enozunu/issues/53
<!-- rellog:entry:end -->

## 0.2.1

### changed

#### cli

<!-- rellog:entry:start -->
<!-- rellog:body:start -->
summon replaces a symlink at the final target path component itself for skill and agent targets instead of writing through it; workflows that relied on a local summon updating the symlink's destination should symlink an ancestor directory instead
<!-- rellog:body:end -->

Refs:
- https://github.com/tooppoo/enozunu/issues/49
<!-- rellog:entry:end -->

## 0.2.0

### added

#### cli

<!-- rellog:entry:start -->
<!-- rellog:body:start -->
support root instructions management.
enozunu build AGENTS.md and CLAUDE.md following to enozunu.kdl
<!-- rellog:body:end -->
<!-- rellog:entry:end -->

## 0.1.1

### added

#### cli

<!-- rellog:entry:start -->
<!-- rellog:body:start -->
add enozunu.lock.json: summon records resolved branch and tag commits and supports --update and --frozen
<!-- rellog:body:end -->
<!-- rellog:entry:end -->

### changed

#### cli

<!-- rellog:entry:start -->
<!-- rellog:body:start -->
summon resolves locked branch and tag sources from enozunu.lock.json by default instead of following the ref
<!-- rellog:body:end -->
<!-- rellog:entry:end -->

## 0.1.0

### added

#### cli

<!-- rellog:entry:start -->
<!-- rellog:body:start -->
support git tag
<!-- rellog:body:end -->
<!-- rellog:entry:end -->

## 0.0.1

### added

#### cli

<!-- rellog:entry:start -->
<!-- rellog:body:start -->
- support Gist URL as provider
- support codex as consumer
<!-- rellog:body:end -->
<!-- rellog:entry:end -->

## 0.0.0

### added

#### cli

<!-- rellog:entry:start -->
<!-- rellog:body:start -->
first release
<!-- rellog:body:end -->
<!-- rellog:entry:end -->
