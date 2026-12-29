# Manifest Format

`enozunu.kdl` is the human-authored configuration file for a project.

It declares source definitions under `provider` and target materialization choices under `consumer`.

## Terminology

`provider` means the source definition side inside the Enozunu manifest. It does not mean Claude, Codex, or any other target AI.

`consumer` means the target materialization side inside the Enozunu manifest.

`target AI` means an AI agent tooling system that reads generated configuration. The supported target AIs are Claude and Codex.

`target AI-native` means the target AI's native format, path, or configuration layout.

## Root

The root node must be:

```kdl
enozunu config-version=1 {
  // ...
}
```

Under the root, a manifest declares `provider`, `consumer`, and at most one `extends` (see [Inheriting Manifests with `extends`](#inheriting-manifests-with-extends)).

## Provider Block

The `provider` block defines available sources.

```kdl
enozunu config-version=1 {
  provider {
    skills {
      skill "git-kura" {
        git {
          url "https://github.com/tooppoo/reportage"
          branch "main"
          path ".claude/skills/git-kura"
        }
      }
    }

    agents {
      agent "shell-script-reviewer" {
        git {
          url "https://github.com/tooppoo/installerer"
          branch "main"
          path ".claude/agents/shell-script-reviewer.md"
        }
      }
    }
  }
}
```

### Skill Source

A Skill source is declared under `provider.skills`.

```kdl
skill "git-kura" {
  git {
    url "https://github.com/tooppoo/reportage"
    branch "main"
    path ".claude/skills/git-kura"
  }
}
```

A Skill source must resolve to a directory containing `SKILL.md`.

### Agent Source

An agent source is declared under `provider.agents`.

```kdl
agent "shell-script-reviewer" {
  git {
    url "https://github.com/tooppoo/installerer"
    branch "main"
    path ".claude/agents/shell-script-reviewer.md"
  }
}
```

An agent source must resolve to a file. It is materialized into the native agent path of each target AI that selects it: `.claude/agents/<name>.md` for Claude and `.codex/agents/<name>.toml` for Codex.

Enozunu does not convert between agent formats. A Claude agent is a Markdown file and a Codex custom agent is a TOML file, so the provider declares a target-native source for each. See the [Consumer Block](#consumer-block) section for how each target selects its agent, and [the Claude and Codex materialization ADR](../design/adr/20260711T184657Z_materialize-claude-and-codex-without-semantic-conversion.md) for the responsibility boundary.

### Instruction Source

The base document sources for a generated root repository instruction file are declared under `provider.instructions`, keyed by target AI.

```kdl
instructions {
  claude {
    git {
      url "https://github.com/tooppoo/catalog-agent-tools"
      branch "main"
      path "instructions/CLAUDE.base.md"
    }
    local { path "instructions/project.md" }
  }

  codex {
    local { path "AGENTS.base.md" }
  }
}
```

- `provider.instructions` may appear at most once, and each target AI may be declared at most once inside it.
- A target declares one or more sources and may mix `git`, `local`, and `gist` blocks. Their documents are joined in declaration order. The order is output order; it does not say which instruction takes precedence.
- Unlike Skills and agents, an instruction source is bound to one target AI and has no user-defined name; diagnostics and provenance identify it by the target node name (`claude` / `codex`), plus its position when the target has several sources.
- Repeating the same source reference in one target is allowed, and the document is included each time. `validate` and `summon` print a `duplicate-instruction-source` warning for it; see [Repeated Instruction Sources](#repeated-instruction-sources).
- Each source must resolve to a regular UTF-8 text file.
- Declaring `provider.instructions.<target>` is an explicit opt-in that transfers ownership of the corresponding root file (`CLAUDE.md` / `AGENTS.md`) to Enozunu; see [the generated output guide](generated-output.md#root-instruction-files) for the operational consequences.
- A declared source without a corresponding `consumer` target is not resolved, locked, or materialized, like an unselected Skill.
- A target may reuse another target's instruction sources, alone or alongside its own blocks; see [`use-same-instruction`](#use-same-instruction).

See [Root Instructions](#root-instructions) for what is generated, and [the root repository instructions ADR](../design/adr/20260803T172859Z_generate-root-repository-instructions-from-manifest.md) for why instruction generation is an Enozunu responsibility and where its boundaries lie.

## Source Reference Blocks

Each `skill` or `agent` declaration must contain exactly one source reference block. A `provider.instructions` target contains one or more, as described in [Instruction Source](#instruction-source).

Supported source reference blocks:

```text
git
local
gist
```

The following are invalid:

- no source reference block
- more than one source reference block in one declaration, in any combination
- unsupported source reference blocks

The rationale for the block structure is recorded in [the source reference blocks ADR](../design/adr/20260709T070553Z_source-reference-blocks-and-local-sources.md). The rationale for `gist` as a distinct source kind is recorded in [the Gist source reference ADR](../design/adr/20260710T220338Z_gist-first-class-source-reference.md).

### Git Source Reference

A `git` block selects its commit with exactly one selector: a mutable `branch`, a mutable `tag`, or an exact `revision`.

Branch selector:

```kdl
git {
  url "https://github.com/example/repo"
  branch "main"
  path ".claude/skills/example"
}
```

Tag selector:

```kdl
git {
  url "https://github.com/example/repo"
  tag "v1.2.0"
  path ".claude/skills/example"
}
```

Exact revision selector:

```kdl
git {
  url "https://github.com/example/repo"
  revision "468aac8caed5f0c3b859b8286968e2c78e2b8760"
  path ".claude/skills/example"
}
```

Required fields:

```text
url + exactly one of (branch, tag, revision) + path
```

Semantics:

- `url` is the Git repository URL.
- `branch` names a mutable branch ref; the resolved commit is frozen in `enozunu.lock.json`.
- `tag` names a mutable tag ref; the resolved commit is frozen in `enozunu.lock.json`.
- `revision` pins one exact Git commit in the manifest itself.
- `path` is the artifact path inside the resolved Git checkout.
- `path` must be relative and must not contain empty or `..` segments.

Declaring more than one selector, or none, is rejected. Declaring any `git` field more than once is also rejected: repeated fields are a manifest error, not last-value-wins.

`tag` is a mutable selector, not a pinning one. A Git tag can be moved or deleted on the remote, so a tag name alone offers no more reproducibility than `branch`. What keeps a branch or tag source stable is the lock: the first `enozunu summon` records the resolved commit in `enozunu.lock.json`, later runs materialize that recorded commit, and `enozunu summon --update` is the explicit step that follows a moved ref. Use `revision` for a source that must materialize one commit independently of the lock. See [the generated output guide](generated-output.md#the-lock-file) for the lock behavior.

A tag resolves through the fully-qualified `refs/tags/` namespace, so a repository holding both a branch and a tag of one name resolves the tag for a `tag` selector and the branch for a `branch` selector. An annotated tag is peeled to its commit, so a recorded revision is always a commit id and never a tag object id.

`tag` must be a bare tag name such as `v1.2.0`. It must not be empty, must not begin with `-`, must not contain `:`, and must not carry a `refs/` prefix. The value reaches Git inside a `refs/tags/<tag>` refspec, where a leading `-` would be parsed as an option, `:` would separate source from destination, and an already-qualified name would resolve `refs/tags/refs/tags/<tag>`.

`revision` must be a canonical full SHA-1 commit id, exactly 40 lowercase ASCII hexadecimal characters:

```regex
^[0-9a-f]{40}$
```

`revision` identifies one exact commit; it is not an arbitrary Git revspec. Abbreviated, uppercase, and whitespace-padded object ids are rejected, as are tag names, `HEAD`, relative expressions such as `main~3`, and SHA-256 object ids. Select a tag with the `tag` field rather than by naming it in `revision`. After checkout, the resolver verifies that the resolved `HEAD` exactly equals the requested revision.

The SHA-1 restriction reflects the v0.0.x source-host scope: GitHub uses SHA-1 object ids for the supported workflow, and SHA-256 repositories are not supported. The object-id contract will be reconsidered when support expands to other Git hosting systems or repository formats, including GitLab. The selector and object-id decisions are recorded in [the Git exact revision selector ADR](../design/adr/20260712T155345Z_git-exact-revision-selector.md).

Each distinct `(url, selector kind, selector value)` combination is resolved once per run. The selector kind is part of that identity, so a branch whose name looks like a commit id never collides with an exact revision of the same text, and a branch never collides with a tag of the same name.

The tag selector contract is recorded in [the Git tag selector ADR](../design/adr/20260719T062207Z_git-tag-selector.md).

### Local Source Reference

```kdl
local {
  path "../some-repo/.claude/skills/example"
}
```

Required fields:

```text
path
```

Semantics:

- `path` is the local filesystem path to the artifact itself.
- Relative `path` values are resolved from the manifest file's containing directory, not from the process working directory.
- `path` may contain `..` so sibling repositories can be referenced.
- Absolute paths are rejected in v0.0.x.

Local sources use the same artifact-shape contract as Git sources: a Skill source is a directory containing `SKILL.md`, and an agent source is a file.

Local sources also keep the filesystem safety policy:

- a local source path that is a symlink is rejected
- symlinked Skill contents are rejected
- a local source path that equals, contains, or is contained by any target path materialized in the same run is rejected

Target paths are canonicalized through any existing symlinked ancestors before the overlap comparison, so a symlinked `.claude/skills` cannot hide an overlap.
A symlink at the final target path component is compared as its own path rather than as its destination, because materialization replaces that symlink itself; a local source that is merely the destination of a final target symlink does not overlap.
The full symlink replacement contract is described in [the generated output guide](generated-output.md#symlinked-target-paths).

### Gist Source Reference

A Gist source distributes a Skill or an agent as a GitHub Gist, without requiring a full repository.

The `gist` block contract differs by artifact kind.

A Skill Gist declares `id` and `revision`; the root of the pinned Gist revision is the Skill artifact:

```kdl
skill "semantic-line-breaks" {
  gist {
    id "2decf6c462d9b4418f2"
    revision "468aac8caed5f0c3b859b8286968e2c78e2b8760"
  }
}
```

An agent Gist additionally requires `file`, which selects a single agent file:

```kdl
agent "shell-script-reviewer" {
  gist {
    id "2decf6c462d9b4418f2"
    revision "468aac8caed5f0c3b859b8286968e2c78e2b8760"
    file "shell-script-reviewer.md"
  }
}
```

Required fields:

```text
skill:       id + revision
agent:       id + revision + file
instruction: id + revision + file
```

An instruction Gist uses the same file-shaped contract as an agent Gist: `file` selects the base document inside the pinned revision.

Semantics:

- `id` is the unique Gist identifier from the final path segment of a Gist URL, such as `2decf6c462d9b4418f2` in `https://gist.github.com/monalisa/2decf6c462d9b4418f2`.
- The manifest does not require the Gist owner: the resolver builds the Git remote `https://gist.github.com/<id>.git` from the id alone.
- `revision` pins the exact Gist commit to materialize.
- For a Skill, the root of the pinned Gist revision is the Skill artifact root. It must contain a regular-file `SKILL.md`, and the whole tree is materialized to the selecting target AI's native Skill path.
- For an agent, `file` is the agent artifact path relative to the root of the checked-out Gist revision.
- A `file` field inside a Skill Gist is rejected, and no `path` field exists to select a nested Skill root.

`id` must be a non-empty lowercase ASCII hexadecimal string:

```regex
^[0-9a-f]+$
```

No fixed length is imposed. Percent-encoded and otherwise non-canonical id representations are rejected, because a validated id is interpolated directly into the Gist Git remote URL.

`revision` must be exactly 40 lowercase ASCII hexadecimal characters:

```regex
^[0-9a-f]{40}$
```

A latest, branch, tag, abbreviated, uppercase, whitespace-padded, or SHA-256 revision is rejected. After checkout, the resolver verifies that the checked-out `HEAD` equals the requested revision.

`file` uses the same safe relative path policy as a Git source path:

- it must be relative
- it must not contain empty or `..` segments
- it must resolve to a regular file inside the resolved Gist content

An agent Gist source is materialized to the same target-native agent path as an agent Git source, determined by the selecting target AI.

Skill Gist trees follow the same validation policy as other Skill sources, including the symlink rejection policy.

Gist resolution uses Git transport internally, but a Gist remains a distinct source kind: it is never recorded or reported as an ordinary Git source. Skill and agent sources referencing the same `(id, revision)` in one run are resolved once and share the resolved content. The Skill artifact root decision is recorded in [the pinned Gist root ADR](../design/adr/20260711T144232Z_use-pinned-gist-root-as-skill-artifact-root.md).

## Consumer Block

The `consumer` block declares what to materialize for each target AI.

The supported target blocks are `consumer.claude` and `consumer.codex`. A manifest may declare either, both, or neither.

```kdl
consumer {
  claude {
    use-skills "git-kura"
    use-agents "shell-script-reviewer-claude"
  }

  codex {
    use-skills "git-kura"
    use-agents "shell-script-reviewer-codex"
  }
}
```

### Shared Provider Pool

Claude and Codex select from the same `provider.skills` and `provider.agents` declarations. A source declaration is not bound to a target AI.

The same Skill source can be selected from both targets. Enozunu resolves it once per run and materializes it into each selecting target's native path.

Agent sources are target-native. A Claude agent is a Markdown file and a Codex custom agent is a TOML file, so the provider declares a separate source for each and each target selects the one written for it. Enozunu materializes the file verbatim; it does not convert a Claude agent into a Codex agent or the reverse.

### Selection Node Aggregation

A target block may declare `use-skills` and `use-agents` nodes more than once.
Repeated nodes of the same kind concatenate in declaration order, so the grouped form and the split form select the same sources in the same order.
[`use-same-skills` and `use-same-agents`](#use-same-skills-and-use-same-agents) nodes join the same concatenation, expanding at their own position:

```kdl
use-skills "git-kura" "semantic-line-breaks"
```

```kdl
use-skills "git-kura"
use-skills "semantic-line-breaks"
```

Selecting the same name more than once within one target is a valid declaration, whether the repetition appears inside one node or across nodes.
Every selection stays in the effective declaration list — including each selection's own `when` rules, which all reach the generated root instructions — but the selected artifact materializes only once per target, because every selection of one source resolves to the identical artifact.
This normalization applies only to repeated selections of the same source; distinct sources materializing to the same target path remain rejected.

### Skills

`use-skills` selects Skill sources by name. Each referenced name must exist under `provider.skills`.

```kdl
consumer {
  claude {
    use-skills "git-kura" "semantic-line-breaks"
  }
  codex {
    use-skills "git-kura"
  }
}
```

Each selected Skill is materialized to the selecting target AI's native Skill path:

```text
claude -> .claude/skills/<name>/
codex  -> .agents/skills/<name>/
```

`use-skills` also has a block form, which names exactly one Skill and attaches usage rules for the generated root instruction file:

```kdl
use-skills "documentation-writing" {
  when "updating documentation"
  when "writing or modifying code comments"
}
```

Each `when` is free text describing a usage situation. Enozunu inserts the value verbatim into a fixed sentence in the generated instruction file (see [Root Instructions](#root-instructions)); it never evaluates, parses, or trims it. A `when` value must be a single-line non-empty string without leading or trailing whitespace, and carries no properties or children. Declaring `when` requires the target's `provider.instructions.<target>` source, because the rule exists only in the generated file.

The blockless and block forms mix freely and aggregate in declaration order, per [Selection Node Aggregation](#selection-node-aggregation). Grouping several Skills inside one block is not supported.

A target may reuse another target's Skill selections instead of repeating them, and likewise its agent selections; see [`use-same-skills` and `use-same-agents`](#use-same-skills-and-use-same-agents).

### Skill Frontmatter Overrides

`override-skill` declares a consumer-specific change to a selected Skill's root `SKILL.md`. For example, Claude can enable automatic invocation and customize its description while Codex reuses the same Skill selection with the provider's original frontmatter.

```kdl
consumer {
  claude {
    use-skills "tdd"
    override-skill "tdd" {
      frontmatter "SKILL.md" {
        set "disable-model-invocation" #false { expect #true; }
        set "description" "Test-driven development workflow."
        remove "model" { expect "opus"; }
        set "project-label" "example" { expect-absent; }
      }
    }
  }
  codex {
    use-same-skills "claude"
  }
}
```

- Declare `override-skill` directly inside `consumer.claude` or `consumer.codex`, with one Skill ID in that consumer's effective selection.
- The supported file is exactly `frontmatter "SKILL.md"` at the Skill root. Every block requires at least one operation.
- `set` adds or replaces a nonempty string key at the top level. Values are KDL strings or booleans (`#true`, `#false`). `remove` deletes an existing key, including a null-valued key.
- An operation may carry one condition. `expect <value>` checks the original value and its type, and `expect-absent` requires the key to be missing. An absent key differs from a null value. Failed conditions stop summon before targets are replaced.
- Each key may be changed once per consumer and Skill, even across repeated `override-skill` or `frontmatter` blocks. Repeated selections still produce one materialization, and `use-same-skills` only reuses selections and their `when` rules.
- The Skill must have UTF-8 YAML frontmatter delimited by lines consisting of `---`, starting on the first line of the file. The YAML root must be a mapping (including `{}`). Malformed YAML, duplicate keys and top-level merge keys are errors.

Enozunu preserves the YAML values of unspecified fields and the bytes of the Skill body and sibling files. The frontmatter is serialized deterministically with LF line endings, so formatting and comments may change. Git, Gist and local sources use the same rules. Skills without overrides are copied verbatim.

`validate` checks declaration syntax, conflicts and effective selections. `summon` checks the resolved source's frontmatter and conditions before writing targets. The target AI interprets the native settings, and `use-skills` and `when` have no implicit effect on those settings. See [the frontmatter overrides ADR](../design/adr/20261219T022000Z_consumer-skill-frontmatter-overrides.md).

### Agents

`use-agents` selects agent sources by name. Each referenced name must exist under `provider.agents`.

```kdl
consumer {
  claude {
    use-agents "shell-script-reviewer-claude"
  }
  codex {
    use-agents "shell-script-reviewer-codex"
  }
}
```

Each selected agent source is materialized to the selecting target AI's native agent path:

```text
claude -> .claude/agents/<name>.md
codex  -> .codex/agents/<name>.toml
```

The target filename suffix is fixed by the target AI. The source path itself is not required to carry a matching extension.

Enozunu does not guarantee that a source selected for a target AI is interpreted as intended by that target AI. It projects the source into the target's native path without validating the target-native format. The rationale is recorded in [the Claude and Codex materialization ADR](../design/adr/20260711T184657Z_materialize-claude-and-codex-without-semantic-conversion.md).

Codex `AGENTS.md` is repository instructions rather than a custom agent definition, so it is not part of agent materialization; it is generated through `provider.instructions.codex` instead (see [Root Instructions](#root-instructions)).

### Root Instructions

When a target declares both a `consumer` block and `provider.instructions.<target>`, summon generates that target's root instruction file:

```text
claude -> CLAUDE.md
codex  -> AGENTS.md
```

The output is composed deterministically from these sections, in this order, separated by exactly one blank line and ending with exactly one LF:

1. the fixed marker `<!-- Generated by enozunu. Do not edit directly. -->`
2. each non-empty base document, in source order, with line endings normalized to LF and trailing line terminators dropped
3. a `## Skill usage` section, present only when the target selects at least one Skill

Each Skill selection produces fixed sentence forms, in selection order, with each selection's `when` values in declaration order:

```markdown
- Always use the `<skill>` skill.
- When <when>, always use the `<skill>` skill.
```

A selection without `when` produces the first form; each `when` produces one independent rule of the second form, with the value inserted verbatim.

The rest of each document is kept verbatim. A document that starts with blank lines keeps them, and an unclosed code fence or a heading such as `## Skill usage` inside a document is not detected or adjusted.

#### Repeated Instruction Sources

When one generated file includes the same source reference more than once, `validate` and `summon` print one warning per repeated reference to stderr. The files are still generated and the exit status is still `0`:

```text
warning[duplicate-instruction-source]: instruction `claude`: sources #1 and #3 are the same reference (local `base.md`); the document is included more than once
```

References are the same when all their declared fields are equal: `url`, selector, and `path` for `git`; `id`, `revision`, and `file` for `gist`; `path` and the declaring manifest for `local`. Different references to identical content, such as `base.md` and `./base.md`, are not reported.

Enozunu provides no template syntax, no variable expansion, and no interpretation of instruction content; the composition rules and their boundaries are recorded in [the root repository instructions ADR](../design/adr/20260803T172859Z_generate-root-repository-instructions-from-manifest.md) and [the ordered instruction sources ADR](../design/adr/20261229T031947Z_ordered-instruction-sources.md). For ownership, Git management, and pruning behavior of the generated files, see [the generated output guide](generated-output.md#root-instruction-files).

## Reusing Values Across Targets with `use-same-*`

Three logical values may be reused from another target instead of being repeated, each through a dedicated node:

```text
use-same-skills "<target>"       (inside consumer.<target>)
use-same-agents "<target>"       (inside consumer.<target>)
use-same-instruction "<target>"  (inside provider.instructions.<target>)
```

`<target>` names the referenced target (`claude` or `codex`). Each node carries exactly one string argument and nothing else: no properties, no children. The node name fixes which logical value is reused, so no path expression is needed.

`use-same-*` reuses the referenced target's *effective* value — the value after the referenced target's own references are resolved — not its KDL syntax tree. References resolve after the whole manifest is parsed, so a target may reference a sibling declared later in the file.

Beyond the node shape rules above, the reference itself must resolve: referencing the declaring target itself, a reference cycle between targets, referencing a `consumer` target or instruction declaration that does not exist, and naming an unsupported target are all errors. The complete rejection set is listed under [Validation Rules](#validation-rules). For `use-same-skills` / `use-same-agents`, a referenced `consumer` target that exists but selects nothing is a valid no-op expansion, not an error; an instruction reference has no empty form, because every declared instruction target has at least one source.

### `use-same-skills` and `use-same-agents`

`use-same-skills` expands the referenced target's effective `use-skills` declaration list at the node's own position; `use-same-agents` does the same for `use-agents`. The expansion is additive: it joins the declaration-order concatenation described in [Selection Node Aggregation](#selection-node-aggregation), mixes freely with local selections, and may appear more than once.

```kdl
consumer {
  claude {
    use-skills "documentation-writing"
    use-skills "review" {
      when "reviewing code"
    }
    use-agents "reviewer"
  }

  codex {
    use-same-skills "claude"
    use-same-agents "claude"
    use-skills "codex-specific"
  }
}
```

Codex's effective `use-skills` is Claude's effective declarations followed by `codex-specific`, in that order. Duplicates introduced by the expansion are kept, per [Selection Node Aggregation](#selection-node-aggregation): each declaration retains its own `when` rules and reaches the generated root instructions, while the artifact still materializes once per target.

An expanded declaration receives the same validation as one written directly. In particular, an expanded `use-skills` selection that carries a `when` rule still requires the referencing target's own `provider.instructions.<target>` source, per the [Skills](#skills) `when` rule.

### `use-same-instruction`

`use-same-instruction` expands the referenced target's effective source list at the node's own position. It mixes freely with source reference blocks and may appear more than once:

```kdl
instructions {
  claude {
    local { path "CLAUDE.base.md" }
  }

  codex {
    use-same-instruction "claude"
    local { path "AGENTS.extra.md" }
  }
}
```

Codex's `AGENTS.md` contains `CLAUDE.base.md` followed by `AGENTS.extra.md`. It gets the documents, not Claude's generated file, so its `## Skill usage` section lists its own Skills.

The referencing target keeps its own identity. Its target AI, target path, and provenance stay its own, and only the source references are reused, so resolution deduplication, the lock file, `enozunu summon --update`, `--frozen`, provenance, and materialization all treat it exactly like a direct declaration. Reuse is not a semantic conversion between target AIs; it uses the same source artifacts as base documents for both.

## Inheriting Manifests with `extends`

A manifest may inherit one or more other Enozunu manifests and add project-specific declarations on top of them. This lets several projects share one set of Skills, agents, instruction sources, and consumer selections without copying them into every `enozunu.kdl`.

```kdl
enozunu config-version=1 {
  extends {
    git {
      url "https://github.com/example/enozunu-config"
      tag "v1.2.0"
      path "enozunu.kdl"
    }
  }

  consumer {
    claude {
      use-skills "project-specific"
    }
  }
}
```

`extends` takes no argument or property and contains one or more source reference blocks. Each accepts the same `git`, `local`, and `gist` contracts as file-shaped provider sources (agents and instructions), parsed and resolved by the same code; there is no manifest-specific field such as `integrity`.

```text
git   { url + exactly one of (branch, tag, revision) + path }
local { path }
gist  { id + revision + file }
```

`path` and `file` must name a regular UTF-8 file holding an Enozunu manifest; a directory, a symlink, or a non-UTF-8 file is rejected.

```kdl
extends {
  local { path "../shared-enozunu/enozunu.kdl" }
}
```

```kdl
extends {
  gist {
    id "2decf6c462d9b4418f2"
    revision "468aac8caed5f0c3b859b8286968e2c78e2b8760"
    file "enozunu.kdl"
  }
}
```

### Extending Several Manifests

List every manifest to inherit in one `extends`, mixing `git`, `local`, and `gist` as needed:

```kdl
extends {
  git { url "https://github.com/example/config"; tag "v1"; path "rust.kdl" }
  local { path "../shared/reportage.kdl" }
}
```

An inherited manifest may itself declare `extends`. This guide calls all manifests reached this way, with the root manifest, the chain. They compose in the order they are listed, each directly after the manifests it extends, and the root manifest last. If `rust.kdl` above extends `lang.kdl`, the order is `lang.kdl`, `rust.kdl`, `reportage.kdl`, then the root manifest. The order decides where output appears; it gives no manifest priority over another.

- A manifest reached more than once is composed once, at its first position. Two manifests can therefore share a base, and a base can be listed next to a manifest that extends it.
- The same file at two revisions is an error, unless one of the two manifests extends the other. The message shows both paths; make them use the same revision. For `git`, the same file means equal `url` and path; for `gist`, equal `id` and file.
- A cycle is an error, and so is listing the same reference twice in one `extends`.
- A run reads at most 33 manifests, including the root manifest.

Every manifest in the chain needs the root node and a supported `config-version`, and is validated on its own for shape and in-manifest duplicates. An inherited manifest may be a fragment: it can declare only `provider`, only `consumer`, or neither as long as it declares `extends`. The composed effective manifest must declare `consumer` somewhere in the chain.

`use-same-skills`, `use-same-agents`, and `use-same-instruction` resolve inside the manifest that declares them; they cannot reference a target declared only in another manifest of the chain.

### Additive Composition

Composition is additive:

- Skill and agent declarations from every manifest are combined. Declaring `provider.skills.<name>` or `provider.agents.<name>` twice in the chain is an error, even if both declarations are identical; the error names both declaring manifests. If two manifests that do not extend each other need the same Skill or agent, declare it in a base that both extend.
- `provider.instructions.<target>` source lists are concatenated in chain order, base first; see [Adding to Inherited Instructions](#adding-to-inherited-instructions).
- Each target's `use-skills` and `use-agents` declarations are concatenated in chain order, base first. Every `when` is kept in order and reaches the generated root instructions; nothing is merged or dropped.
- A manifest cannot select a Skill or agent that a manifest it extends already selects for the same target, whether or not either selection carries `when`. Manifests that do not extend each other may select the same one: every `when` is kept, and the artifact is placed once. Inside one manifest, a repeated selection stays valid, per [Selection Node Aggregation](#selection-node-aggregation).
- Skill frontmatter overrides combine per target and Skill; an override on a key that another manifest of the chain already overrides is an error.

Inherited declarations and selections cannot be removed, excluded, or replaced.

References point only toward the base. Each manifest's consumer may select only Skills and agents declared in the same manifest or in the manifests it extends. A manifest can therefore never depend on a Skill or agent added by a manifest that extends it, or by one merely listed beside it; this is checked per manifest, not only on the final composition.

A `when` rule names no source, so it is checked on the effective manifest instead: its target needs an instruction source declared anywhere in the chain. A shared manifest can thus declare `when` rules and leave the instructions to the project.

Root instruction generation follows [Root Instructions](#root-instructions) on the effective manifest: the effective `provider.instructions.<target>` plus the target's effective Skill usages in chain order. An inherited instruction source is materialized only when the effective manifest declares the matching consumer target, and is otherwise neither resolved nor locked.

### Adding to Inherited Instructions

Declaring an instruction target that a base already declares appends to the inherited list:

```kdl
// ../shared/enozunu.kdl declares: claude { local { path "team.md" } }
enozunu config-version=1 {
  extends { local { path "../shared/enozunu.kdl" } }
  provider {
    instructions {
      claude {
        local { path "project.md" }
      }
      codex {
        use-same-instruction "claude"
      }
    }
  }
  consumer {
    claude {}
    codex {}
  }
}
```

`CLAUDE.md` contains the shared `team.md` followed by the project's `project.md`. `AGENTS.md` contains only `project.md`: `use-same-instruction` reuses what `claude` declares in the same manifest, not what `claude` inherits. To give Codex the shared document too, declare it for `codex` in the shared manifest.

An inherited alias works the same way: it keeps the sources it resolved to in its own manifest, even when a later manifest extends the target it named.

#### Using Different Instructions

An inherited instruction source cannot be replaced or removed. To let projects choose their instructions, split the shared manifest in two: one with the Skills and their `when` rules but no instructions, and one that extends it and adds the shared instructions.

A project that wants the shared instructions extends the second. A project that writes its own extends the first and declares `provider.instructions.<target>` itself; the inherited `when` rules appear in its generated file. For a complete setup, see "a project uses its own instructions with inherited skills" in [the runnable examples](../../examples/README.md).

The `override` property of version 0.9.0, which replaced inherited instruction sources, is no longer supported and is rejected. See [the ADR](../design/adr/20261229T083439Z_split-manifests-instead-of-instruction-override.md).

### Paths in Inherited Manifests

A `local.path` always resolves from the directory of the manifest that declares it — whether in `extends` or in a provider source — not from the root manifest's directory.

- In a manifest read from the filesystem, the local source rules apply unchanged: absolute paths are rejected, `..` is allowed, and symlinked sources are rejected.
- In a manifest read from a `git` or `gist` source, a `local.path` names content of that same resolved source. It may use `..` only while the canonical result stays inside the source's content root; escaping it, directly or through a symlink, is rejected.

### Locking and Validation

The lock file next to the root manifest is the only lock for the whole chain; a lock file next to an inherited manifest is never read. A mutable `extends.git` selector (`branch` or `tag`) is locked exactly like a Skill source: a normal run uses or adds its entry, `enozunu summon --update` re-resolves it and prunes entries the chain no longer uses, and `enozunu summon --frozen` fails when it is not locked. A selector shared by a manifest source and an artifact source resolves once and records one entry. Exact revisions, Gists, and local manifests create no entry. See [the lock file guide](generated-output.md#the-lock-file).

`enozunu validate` resolves the chain too, reading — but never writing — the lock file. Manifest editing commands (`add-skill`, `use-skill`) resolve the chain the same way and edit only the root manifest; see [the manifest editing guide](manifest-editing.md#manifests-that-use-extends).

The inheritance boundaries are recorded in [the manifest inheritance ADR](../design/adr/20261219T060100Z_manifest-inheritance-with-extends.md) and [the ADR on extending several manifests](../design/adr/20261229T115216Z_extend-several-manifests.md).

## Unsupported

The following are not supported in v0.0.x:

```text
consumer targets other than claude and codex
GitHub tree/blob URL shorthand
Git latest selector
Git version range
Git symbolic or relative revspecs
SHA-256 repositories
absolute local paths
Gist branch, tag, or abbreviated revision selectors
nested Skill root selection inside a Gist
nested (sub-directory) instruction files
template syntax or variable expansion in instruction base documents
arbitrary manifest path references for cross-target reuse
reusing a whole consumer target as one unit
identity-based deduplication, override, or deep merge of reused declarations
overriding or removing inherited declarations or selections, or choosing a merge strategy
manifest-specific source fields such as integrity
manifest registries, discovery, version ranges, or latest selectors for extends
lock files of inherited manifests
```

Codex support is limited to Skill and custom agent materialization plus root `AGENTS.md` generation. `.codex/config.toml` and Codex rules, MCP, hooks, and plugins are out of scope.

For v0.0.x, Git source references must use the normalized form:

```text
git { url + exactly one of (branch, tag, revision) + path }
```

## Validation Rules

v0.0.x should reject:

- duplicate source names within the same kind
- distinct sources resolving to the same target path (repeated selections of the same source normalize to one write instead)
- `use-skills` references that do not exist under `provider.skills`
- `use-agents` references that do not exist under `provider.agents`
- Skill and agent declarations without exactly one source reference block
- unsupported source reference blocks
- `git` blocks without exactly one of `branch`, `tag`, and `revision`
- duplicate `git` fields
- unknown `git` fields
- `git` `revision` values that are not canonical full SHA-1 commit ids
- `git` `tag` values that are empty, begin with `-`, contain `:`, or carry a `refs/` prefix
- Skill sources that do not contain `SKILL.md`
- source paths that cannot be resolved
- GitHub tree/blob URL shorthand
- `consumer` targets other than `claude` and `codex`
- path traversal or symlink writes outside the target root
- absolute `local` paths
- symlinked `local` source paths
- `local` source paths overlapping their materialization target paths
- multiple sources materializing to the same target path
- missing, duplicate, or unknown `gist` fields
- `file` fields inside Skill `gist` blocks
- Skill Gist revisions whose root does not contain a regular-file `SKILL.md`
- non-canonical Gist ids
- revisions that are not exactly 40 lowercase hexadecimal characters
- unsafe `gist` `file` paths
- more than one `provider.instructions` block, more than one declaration per target, or a target without any source
- unknown target AIs under `provider.instructions`
- `use-skills` nodes declaring properties, and blockless `use-skills` without a Skill name
- `use-skills` blocks that do not name exactly one Skill or declare no `when`
- unknown nodes inside a `use-skills` block
- overrides for unselected Skills, unsupported override files or operations, repeated keys, and unsupported value or expectation types
- repeated consumer or target blocks containing Skill overrides
- missing, malformed, ambiguous, or non-mapping frontmatter on a Skill with an override, and failed source expectations
- `when` values that are empty, carry surrounding whitespace, span multiple lines, or declare properties or children
- `when` rules whose target has no instruction source in the effective manifest
- instruction base documents that are not valid UTF-8
- a directory occupying a root instruction target path
- `use-same-*` nodes that do not carry exactly one string target argument, or that declare properties or a child block
- `use-same-*` nodes naming an unsupported target
- self-referential `use-same-*`, and `use-same-*` reference cycles between targets
- `use-same-skills` / `use-same-agents` references to an undeclared `consumer` target
- `use-same-instruction` references to an undeclared instruction declaration
- more than one `extends`, an `extends` with an argument or property, an `extends` without any source reference block, and the same reference repeated inside one `extends`
- `extends` manifests that are missing, directories, symlinks, or not valid UTF-8
- `extends` cycles, and runs that read more than 33 manifests
- one `git` or `gist` manifest file at two revisions, when neither manifest extends the other
- a Skill or agent source declared in more than one manifest of a chain
- properties on instruction targets, and the removed `override` property on any node
- more than one `provider` block when any of them declares instructions
- a Skill or agent selected for a target for which a manifest it extends already selects it
- a manifest whose consumer selects a Skill or agent that neither it nor a manifest it extends declares
- a Skill override on a key another manifest of the chain already overrides
- an effective manifest without a `consumer` block
- `local` paths in a Git or Gist manifest that escape that source's content root
- materialization targets overlapping a manifest of the `extends` chain

v0.0.x should not reject a source merely because its URL or path is not under `.claude/`.

## Complete Example

```kdl
enozunu config-version=1 {
  provider {
    skills {
      skill "git-kura" {
        git {
          url "https://github.com/tooppoo/reportage"
          branch "main"
          path ".claude/skills/git-kura"
        }
      }

      skill "released-git-kura" {
        git {
          url "https://github.com/tooppoo/reportage"
          tag "v1.2.0"
          path ".claude/skills/git-kura"
        }
      }

      skill "pinned-git-kura" {
        git {
          url "https://github.com/tooppoo/reportage"
          revision "468aac8caed5f0c3b859b8286968e2c78e2b8760"
          path ".claude/skills/git-kura"
        }
      }

      skill "local-git-kura" {
        local {
          path "../reportage/.claude/skills/git-kura"
        }
      }

      skill "semantic-line-breaks" {
        gist {
          id "2decf6c462d9b4418f2"
          revision "468aac8caed5f0c3b859b8286968e2c78e2b8760"
        }
      }
    }

    agents {
      agent "shell-script-reviewer" {
        git {
          url "https://github.com/tooppoo/installerer"
          branch "main"
          path ".claude/agents/shell-script-reviewer.md"
        }
      }

      agent "shell-script-reviewer-codex" {
        git {
          url "https://github.com/tooppoo/installerer"
          branch "main"
          path ".codex/agents/shell-script-reviewer.toml"
        }
      }

      agent "gist-reviewer" {
        gist {
          id "2decf6c462d9b4418f2"
          revision "468aac8caed5f0c3b859b8286968e2c78e2b8760"
          file "shell-script-reviewer.md"
        }
      }
    }
  }

  consumer {
    claude {
      use-skills "git-kura" "released-git-kura" "pinned-git-kura" "local-git-kura" "semantic-line-breaks"
      use-agents "shell-script-reviewer" "gist-reviewer"
    }

    codex {
      use-skills "git-kura" "semantic-line-breaks"
      use-agents "shell-script-reviewer-codex"
    }
  }
}
```
