# Generated Output

Enozunu-managed target AI-native directories are generated output. For which target AIs are supported and exactly where each artifact is written, see [the supported targets page](support.md).

This guide is operational: what to commit, what regeneration does to your files, and how to inspect what was materialized. For why generated output is not treated as source of truth, see [the philosophy](../design/philosophy.md#generated-output-is-not-a-collaboration-surface). For the scope and policy behind it, see [the v0.0.x goal](../design/v0.0.x-goal.md) and [the v0.1.x goal](../design/v0.1.x-goal.md).

## Git Management

Recommended Git-managed files:

```text
enozunu.kdl
enozunu.lock.json
.enozunu/provenance.json
```

Committing `enozunu.lock.json` is what delivers the reproducibility guarantee: another machine materializes the same commits only if it sees the same lock.

Recommended Git-ignored files:

```text
.claude/
.agents/
.codex/
.enozunu/cache/
```

`enozunu init` generates `.enozunu/.gitignore` containing `cache/`, so the resolver cache under `.enozunu/cache/` is ignored without manual setup.
An existing `.enozunu/.gitignore` is left untouched, so a hand-edited file survives re-running `init`.

The target AI-native output lives at the repository root, outside `.enozunu`, so ignoring it remains a manual choice. Only ignore the directories for the targets your manifest materializes.

Example repository-root `.gitignore`:

```gitignore
# Generated target AI-native configuration
.claude/
.agents/
.codex/
```

If a project chooses to manually maintain a target AI-native directory,
that directory should be treated as ordinary project configuration,
not as Enozunu-generated output.

## Root Instruction Files

When the manifest declares `provider.instructions.<target>` and the target's `consumer` block, summon generates the corresponding root instruction file — `CLAUDE.md` for Claude, `AGENTS.md` for Codex — as described in [the manifest format guide](manifest.md#root-instructions).

These files follow the opposite Git convention from the generated directories: commit them.
Target AIs — including remote agents — read the root instruction files before `enozunu summon` can run, so the committed file is the one that matters at agent startup.

CI can verify that the committed files, the manifest, the lock, and the base documents agree:

```sh
enozunu summon --frozen
test -z "$(git status --porcelain)"
```

A clean status after a frozen summon means the committed instruction files have not drifted from what the declared sources generate, and no generated file is left uncommitted.
A plain `git diff --exit-code` is not enough for the adoption case, because it ignores a generated file that was never committed.

Ownership and safety rules:

- Declaring `provider.instructions.<target>` transfers ownership of that root file to Enozunu: an existing regular file or symlink is replaced whole on summon, and manual edits are not preserved, detected, or merged.
- When adopting the feature on an existing repository, move the hand-written content into a base document first, then declare the source.
- If a directory occupies the target path, summon fails instead of deleting the directory tree.
- Removing `provider.instructions.<target>` from the manifest stops Enozunu writing that path, but does not delete the previously generated file; remove stale files explicitly. This matches how deselected Skill and agent targets are not pruned.

The rationale for this ownership and Git-management model is recorded in [the root repository instructions ADR](../design/adr/20260803T172859Z_generate-root-repository-instructions-from-manifest.md).

## What Regeneration Does to Your Files

Skill directory materialization uses replace semantics, not merge semantics.

When a Skill source is materialized to a target's native Skill path, such as:

```text
.claude/skills/<name>/
.agents/skills/<name>/
```

that target directory reflects the source directory after regeneration.

If a supporting file is removed from the source, it is also removed from the target on the next regeneration. This avoids stale files remaining in generated output. The reasoning is recorded in [the replace-semantics ADR](../design/adr/20260708T104205Z_generated-output-replace-semantics.md).

## Symlinked Target Paths

Replace semantics applies to the declared target path itself, and a symlink at that path is no exception:

- A symlink at the final target path component — the `.claude/skills/<name>` directory or `.claude/agents/<name>.md` file itself — is replaced by the generated output, whether or not the symlink's destination exists. The destination is never followed, deleted, or overwritten.
- A symlinked ancestor directory — a `.claude/` or `.claude/skills/` that points elsewhere — is traversed like any directory, so the generated output is written at the location the ancestor resolves to.
- Because ancestor symlinks are followed, the physical write location can lie outside the project root. To make generated output land in a shared location, symlink an ancestor directory; a symlink at the final component is always replaced instead of followed.

This contract is the same for every source kind (`git`, `local`, `gist`) and every artifact kind, including root instruction files.

## Editing Generated Output by Hand

Enozunu does not preserve, detect, merge, or reconcile manual edits inside generated output. A hand edit inside a generated directory such as `.claude/`, `.agents/`, or `.codex/` is not source of truth, and it is lost on the next regeneration.

If an edit should be durable, use one of these approaches:

1. change the provider-side source that Enozunu materializes
2. stop treating the target directory as generated output, and Git-manage it as ordinary project configuration

## The Lock File

`enozunu.lock.json` records the resolved commit for every mutable Git selector — `branch` and `tag` — and is the resolution input for later runs:

```json
{
  "version": 1,
  "entries": [
    {
      "url": "https://github.com/example/repo",
      "selector": { "type": "branch", "value": "main" },
      "resolved_revision": "468aac8caed5f0c3b859b8286968e2c78e2b8760"
    }
  ]
}
```

Revision-pinned Git sources, Gist sources, and local sources have no lock entries: the manifest already pins the first two exactly, and a local source has no revision to freeze.

`enozunu summon` is lock-first by default:

- A source with a lock entry materializes the recorded commit, even if the branch or tag has moved upstream.
- A source without a lock entry resolves fresh and is added to the lock.
- A source removed from the manifest is pruned from the lock on the next run.

`enozunu summon --update` re-resolves every mutable selector and rewrites the lock; this is how a locked ref moves. `enozunu summon --frozen` resolves strictly from the lock, never writes it, and fails with `lock-out-of-date` when the lock is missing or lacks an entry for a mutable source; use it in CI. The lock file is rewritten only when its content changes, and the CLI prints a `created` or `updated` line only for a real file change.

With [`extends`](manifest.md#inheriting-manifests-with-extends), the lock next to the root manifest covers the whole chain: a mutable `extends.git` selector gets an entry exactly like a Skill source, a selector shared by a manifest and an artifact source records one entry, and a lock file next to an inherited manifest is never read. Because a nested manifest is only discovered by reading its parent, `--frozen` stops at the first unlocked `extends.git` selector it finds and names the chain that reached it, always before any target, provenance, or lock write.

A lock guarantees that the same commit is requested, not that the remote still serves it: a commit removed upstream fails resolution with a hint to run `enozunu summon --update`. The design is recorded in [the lockfile ADR](../design/adr/20260724T021001Z_lockfile-based-reproducibility.md).

## Consumer Skill overrides

For a Skill selected with `override-skill`, summon resolves the original source through the usual lock-first pipeline, checks and renders its frontmatter, and prepares a separate target directory before replacing the existing Skill. This leaves the source, resolver cache, and generated Skill for any other consumer intact. A failed override or source expectation preserves existing generated targets and the previous provenance record. Skills without overrides continue to be copied verbatim.

The manifest holds override intent, and `enozunu.lock.json` continues to record only source revisions. `summon --frozen` uses the recorded revisions and repeats the declared operations against that source. Local source content may change independently of the lock. See [Skill Frontmatter Overrides](manifest.md#skill-frontmatter-overrides).

## Inspecting Provenance

`.enozunu/provenance.json` records the previous materialization result.

Each entry includes information such as:

- source name
- artifact kind
- a typed `source` object, or an ordered `sources` array for an instruction
- target AI
- target path

Source-specific fields live under the typed `source` object rather than as top-level fields, so entries stay structurally consistent across source kinds.

An instruction entry has no top-level `source`. It records a `sources` array, one element per base document in output order and an array even for a single document, whose elements hold the same typed `source` object:

```json
{
  "source_name": "claude",
  "kind": "instruction",
  "sources": [
    { "source": { "type": "local", "path": "base.md", "resolved_path": "/work/project/base.md" } },
    { "source": { "type": "local", "path": "project.md", "resolved_path": "/work/project/project.md" } }
  ],
  "target_ai": "claude",
  "target_path": "CLAUDE.md"
}
```

The artifact kind is `skill`, `agent`, or `instruction`; an instruction entry's source name is the `provider.instructions` target node name (`claude` / `codex`). The `target AI` is `claude` or `codex`. When one source is materialized to both targets in a run, provenance records one entry per target: the `source` object is identical, and the `target AI` and `target path` differ. The `source` object shape does not depend on the target AI.

For a Git source, the `source` object records:

- `type` (`"git"`)
- `url`
- `selector` (the declared selector: `{"type": "branch" | "tag" | "revision", "value": ...}`)
- `path`
- `resolved_revision`

The `selector` object records what the manifest declared, and `resolved_revision` records the commit that was materialized. For a branch or tag selector the two differ in kind, and `resolved_revision` is the only record of where the mutable ref pointed during that run. For a revision selector, `selector.value` equals `resolved_revision`, which records that the pin was honored.

For a local source, the `source` object records:

- `type` (`"local"`)
- `path` (as written in the manifest)
- `resolved_path` (the canonical filesystem path)

For a Gist source, the `source` object records:

- `type` (`"gist"`)
- `id`
- `revision`
- `file` (file-shaped Gists: agent and instruction sources)

A Skill Gist materializes the root of the pinned revision, so its `source` object records no `file` key.

A Gist source is recorded as `type: "gist"`, never as `type: "git"`, even though Git transport materializes it. The recorded `revision` equals the pinned Gist revision.

For a materialized Skill with overrides, the entry also records an `overrides` object describing the applied operations and any checked expectations. The same source selected by another consumer can have a different object or omit it entirely. Entries without overrides omit this field.

```json
{
  "file": "SKILL.md",
  "format": "frontmatter",
  "operations": [
    {
      "key": "disable-model-invocation",
      "operation": "set",
      "value": false,
      "expect": { "type": "value", "value": true }
    },
    { "key": "model", "operation": "remove" }
  ]
}
```

An `expect-absent` condition is recorded as `{"type": "absent"}`. Operation values and expected values are recorded with their declared types. These settings are intended for non-secret configuration.

When the root manifest uses [`extends`](manifest.md#inheriting-manifests-with-extends), the record also carries the manifest chain:

- a top-level `manifest_chain` array listing every manifest of the chain, from the deepest base to the root manifest
- a `declared_in` object next to every `source` object, naming the manifest whose provider declaration introduced the source

Each manifest is recorded in the same typed shape as a `source` object: `local` with `path` (as given) and `resolved_path`, `git` with `url`, `selector`, `path`, and `resolved_revision`, or `gist` with `id`, `revision`, and `file`. `declared_in` records where a declaration came from and never replaces `source`; a local source declared inside a Git or Gist manifest is traceable through both its `declared_in` remote manifest and its `source.resolved_path`. Instruction entries keep `kind: "instruction"` and the target node name as `source_name`. A run without `extends` records neither field.

For instruction sources explicitly replaced by `override=#true`, the entry's `sources` identify the effective sources and their manifests. The additional `instruction_override_history` array lists each replacement in base-first order: `replaced` is an array of the manifests whose sources were replaced, and `replacement` is the manifest that replaced them, all in the same typed shape as `manifest_chain`. Entries without replacements omit this array. Replaced sources do not need to be fetched to record the history, and only effective selected sources contribute new lock entries.

```json
{
  "version": 2,
  "manifest_chain": [
    {
      "type": "git",
      "url": "https://github.com/example/enozunu-config",
      "selector": { "type": "tag", "value": "v1.2.0" },
      "path": "enozunu.kdl",
      "resolved_revision": "468aac8caed5f0c3b859b8286968e2c78e2b8760"
    },
    { "type": "local", "path": "enozunu.kdl", "resolved_path": "/work/project/enozunu.kdl" }
  ],
  "entries": ["..."]
}
```

`provenance.json` is not a lockfile, and it is never used as a resolution input. The resolution input is `enozunu.lock.json`; provenance stays the write-only record of what the last run materialized. Because the record is inspection-only output rather than a read-back contract, its shape may change without a version bump. Version `2` moved the source of an instruction entry from `source` to `sources` and made `replaced` an array; run `enozunu summon` to rewrite an older record. The rationale for this policy is recorded in [the Git exact revision selector ADR](../design/adr/20260712T155345Z_git-exact-revision-selector.md#compatibility).

Branch and tag selectors are mutable refs, but a locked source materializes its recorded commit until `summon --update`; a moved ref becomes visible as a lock diff rather than a silent output change. Revision-selected Git sources and pinned Gist sources materialize the same commit on every run without a lock entry. The provenance record exists to make the previous result inspectable.
