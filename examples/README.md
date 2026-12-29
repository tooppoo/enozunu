# Enozunu Examples

## Contents

- [Getting started](#group-1-getting-started)
  - [Initialize a project](#section-1-1-initialize-a-project)
    - [init scaffolds a starter manifest](#example-1-1-1-init-scaffolds-a-starter-manifest)
    - [Re-running init is safe](#example-1-1-2-re-running-init-is-safe)
  - [Validate the manifest](#section-1-2-validate-the-manifest)
    - [validate accepts a freshly initialized manifest](#example-1-2-1-validate-accepts-a-freshly-initialized-manifest)
    - [Validation failures exit non-zero](#example-1-2-2-validation-failures-exit-non-zero)
- [Instructions](#group-2-instructions)
  - [Generate root instruction files](#section-2-1-generate-root-instruction-files)
    - [summon generates CLAUDE.md from a base document and the skill selections](#example-2-1-1-summon-generates-claude-md-from-a-base-document-and-the-skill-selections)
    - [Compose several base documents](#example-2-1-2-compose-several-base-documents)
  - [Reuse one target's selections with use-same-*](#section-2-2-reuse-one-target-s-selections-with-use-same)
    - [codex follows claude's selections and instruction source](#example-2-2-1-codex-follows-claude-s-selections-and-instruction-source)
  - [Share configuration across projects with extends](#section-2-3-share-configuration-across-projects-with-extends)
    - [a project inherits shared skills and an instruction source](#example-2-3-1-a-project-inherits-shared-skills-and-an-instruction-source)
    - [a project adds its own document after the inherited ones](#example-2-3-2-a-project-adds-its-own-document-after-the-inherited-ones)
    - [a project uses its own instructions with inherited skills](#example-2-3-3-a-project-uses-its-own-instructions-with-inherited-skills)
    - [a project combines manifests prepared per purpose](#example-2-3-4-a-project-combines-manifests-prepared-per-purpose)
- [Materialize](#group-3-materialize)
  - [Materialize a local skill](#section-3-1-materialize-a-local-skill)
    - [summon materializes a local skill into the Claude-native path](#example-3-1-1-summon-materializes-a-local-skill-into-the-claude-native-path)
  - [Share one source pool across targets](#section-3-2-share-one-source-pool-across-targets)
    - [summon materializes one skill pool into both target-native paths](#example-3-2-1-summon-materializes-one-skill-pool-into-both-target-native-paths)
- [Reproducibility](#group-4-reproducibility)
  - [Resolve a git source and lock it](#section-4-1-resolve-a-git-source-and-lock-it)
    - [the first summon resolves the branch and creates the lock file](#example-4-1-1-the-first-summon-resolves-the-branch-and-creates-the-lock-file)
    - [The lock pins the commit until --update](#example-4-1-2-the-lock-pins-the-commit-until-update)
  - [Verify reproducibility in CI with --frozen](#section-4-2-verify-reproducibility-in-ci-with-frozen)
    - [summon --frozen fails when the lock file is missing](#example-4-2-1-summon-frozen-fails-when-the-lock-file-is-missing)
    - [The CI workflow](#example-4-2-2-the-ci-workflow)

<a id="group-1-getting-started"></a>
## Getting started

<a id="section-1-1-initialize-a-project"></a>
### Initialize a project

`enozunu init` scaffolds a starter `enozunu.kdl` filled with placeholder values, plus `.enozunu/.gitignore` so the resolver cache under `.enozunu/cache/` stays out of version control.
Run it once per project and then edit the manifest to declare your real sources.

<a id="example-1-1-1-init-scaffolds-a-starter-manifest"></a>
#### init scaffolds a starter manifest

```sh
enozunu init
```

**Verified outcome**

- the exit code is 0
- standard output contains `created`
- `enozunu.kdl` exists
- `.enozunu/.gitignore` exists

<a id="example-1-1-2-re-running-init-is-safe"></a>
#### Re-running init is safe

A second `init` fails instead of clobbering the manifest you may have already edited.

```sh
enozunu init
```

```sh
enozunu init
```

**Verified outcome**

- the exit code is 1
- standard error contains `refusing to overwrite`

<a id="section-1-2-validate-the-manifest"></a>
### Validate the manifest

`enozunu validate` checks that `enozunu.kdl` is a well-formed manifest without resolving sources or writing anything.
Use it as a fast pre-flight check before `enozunu summon`, for example in a pre-commit hook or a CI lint step.

<a id="example-1-2-1-validate-accepts-a-freshly-initialized-manifest"></a>
#### validate accepts a freshly initialized manifest

```sh
enozunu init
```

```sh
enozunu validate
```

**Verified outcome**

- the exit code is 0
- standard output contains `is valid`

<a id="example-1-2-2-validation-failures-exit-non-zero"></a>
#### Validation failures exit non-zero

A missing manifest is reported on stderr with exit status 1, so a scripted check fails loudly instead of passing vacuously.

```sh
enozunu validate
```

**Verified outcome**

- the exit code is 1
- standard error contains `failed to read ./enozunu.kdl`

<a id="group-2-instructions"></a>
## Instructions

<a id="section-2-1-generate-root-instruction-files"></a>
### Generate root instruction files

`provider.instructions.<target>` declares a base document, and `enozunu summon` composes it with the target's `use-skills` selections into that target's root instruction file — `CLAUDE.md` for Claude, `AGENTS.md` for Codex.
Each selection becomes one fixed Skill usage rule, and an optional `when` annotation scopes the rule to a situation.
The generated file is owned by enozunu: it starts with a marker comment telling readers not to edit it directly.

<a id="example-2-1-1-summon-generates-claude-md-from-a-base-document-and-the-skill-selections"></a>
#### summon generates CLAUDE.md from a base document and the skill selections

`skills/review/SKILL.md`

```
# review
```

`skills/deploy/SKILL.md`

```
# deploy
```

`base.md`

```
# Project instructions

Follow the coding standards in this repository.
```

`enozunu.kdl`

```
enozunu config-version=1 {
  provider {
    skills {
      skill "review" { local { path "skills/review" } }
      skill "deploy" { local { path "skills/deploy" } }
    }
    instructions {
      claude { local { path "base.md" } }
    }
  }
  consumer {
    claude {
      use-skills "review" {
        when "before completing a task"
      }
      use-skills "deploy"
    }
  }
}
```

```sh
enozunu summon
```

**Verified outcome**

- the exit code is 0
- standard output contains ``materialized instruction `claude` for claude -> CLAUDE.md``
- `CLAUDE.md` is ``<!-- Generated by enozunu. Do not edit directly. -->\n\n# Project instructions\n\nFollow the coding standards in this repository.\n\n## Skill usage\n\n- When before completing a task, always use the `review` skill.\n- Always use the `deploy` skill.\n``

<a id="example-2-1-2-compose-several-base-documents"></a>
#### Compose several base documents

A target may list several sources, and mix `git`, `local`, and `gist` blocks.
Their documents are joined in declaration order, so shared rules and project rules can live in separate files.
`use-same-instruction` expands another target's sources at its own position.

`shared.md`

```
# Shared conventions
```

`project.md`

```
# This project
```

`codex.md`

```
# Codex notes
```

`enozunu.kdl`

```
enozunu config-version=1 {
  provider {
    instructions {
      claude {
        local { path "shared.md" }
        local { path "project.md" }
      }
      codex {
        use-same-instruction "claude"
        local { path "codex.md" }
      }
    }
  }
  consumer {
    claude {}
    codex {}
  }
}
```

```sh
enozunu summon
```

**Verified outcome**

- the exit code is 0
- `CLAUDE.md` is `<!-- Generated by enozunu. Do not edit directly. -->\n\n# Shared conventions\n\n# This project\n`
- `AGENTS.md` is `<!-- Generated by enozunu. Do not edit directly. -->\n\n# Shared conventions\n\n# This project\n\n# Codex notes\n`

<a id="section-2-2-reuse-one-target-s-selections-with-use-same"></a>
### Reuse one target's selections with use-same-*

`use-same-skills "claude"` expands Claude's effective `use-skills` selections at the declaration position, and `use-same-instruction "claude"` reuses Claude's instruction source.
Declare the shared selections once and let the second target follow them, adding its own selections before or after the expansion.
The reused values behave exactly like direct declarations, so both generated instruction files list the shared rules in the same order.

<a id="example-2-2-1-codex-follows-claude-s-selections-and-instruction-source"></a>
#### codex follows claude's selections and instruction source

`skills/review/SKILL.md`

```
# review
```

`skills/codex-only/SKILL.md`

```
# codex-only
```

`base.md`

```
# Shared base document
```

`enozunu.kdl`

```
enozunu config-version=1 {
  provider {
    skills {
      skill "review" { local { path "skills/review" } }
      skill "codex-only" { local { path "skills/codex-only" } }
    }
    instructions {
      claude { local { path "base.md" } }
      codex { use-same-instruction "claude" }
    }
  }
  consumer {
    claude {
      use-skills "review" {
        when "before completing a task"
      }
    }
    codex {
      use-same-skills "claude"
      use-skills "codex-only"
    }
  }
}
```

```sh
enozunu summon
```

**Verified outcome**

- the exit code is 0
- `AGENTS.md` is ``<!-- Generated by enozunu. Do not edit directly. -->\n\n# Shared base document\n\n## Skill usage\n\n- When before completing a task, always use the `review` skill.\n- Always use the `codex-only` skill.\n``
- `.agents/skills/review/SKILL.md` exists
- `.agents/skills/codex-only/SKILL.md` exists

<a id="section-2-3-share-configuration-across-projects-with-extends"></a>
### Share configuration across projects with extends

`extends` inherits one or more Enozunu manifests — here from a local `shared/` directory; `git` and `gist` blocks work the same way — and the project adds its own declarations on top.
Composition is additive: inherited Skill selections come first, the project's follow, and every `when` reaches the generated CLAUDE.md in that order.
Each `local.path` resolves from the manifest that declares it, so the shared manifest's paths stay relative to `shared/`.

<a id="example-2-3-1-a-project-inherits-shared-skills-and-an-instruction-source"></a>
#### a project inherits shared skills and an instruction source

`shared/skills/review/SKILL.md`

```
# review
```

`shared/CLAUDE.base.md`

```
# Team conventions
```

`shared/enozunu.kdl`

```
enozunu config-version=1 {
  provider {
    skills {
      skill "review" { local { path "skills/review" } }
    }
    instructions {
      claude { local { path "CLAUDE.base.md" } }
    }
  }
  consumer {
    claude {
      use-skills "review" {
        when "reviewing a change"
      }
    }
  }
}
```

`project/skills/release/SKILL.md`

```
# release
```

`project/enozunu.kdl`

```
enozunu config-version=1 {
  extends {
    local { path "../shared/enozunu.kdl" }
  }
  provider {
    skills {
      skill "release" { local { path "skills/release" } }
    }
  }
  consumer {
    claude {
      use-skills "release" {
        when "preparing a release"
      }
    }
  }
}
```

```sh
enozunu summon --project-root project
```

**Verified outcome**

- the exit code is 0
- `project/.claude/skills/review/SKILL.md` exists
- `project/.claude/skills/release/SKILL.md` exists
- `project/CLAUDE.md` is ``<!-- Generated by enozunu. Do not edit directly. -->\n\n# Team conventions\n\n## Skill usage\n\n- When reviewing a change, always use the `review` skill.\n- When preparing a release, always use the `release` skill.\n``

<a id="example-2-3-2-a-project-adds-its-own-document-after-the-inherited-ones"></a>
#### a project adds its own document after the inherited ones

`shared/enozunu.kdl`

```
enozunu config-version=1 {
  provider {
    instructions { claude { local { path "team.md" } } }
  }
  consumer { claude {} }
}
```

`shared/team.md`

```
# Team conventions
```

`project/project.md`

```
# Project conventions
```

`project/enozunu.kdl`

```
enozunu config-version=1 {
  extends { local { path "../shared/enozunu.kdl" } }
  provider {
    instructions {
      claude { local { path "project.md" } }
    }
  }
}
```

```sh
enozunu summon --project-root project
```

**Verified outcome**

- the exit code is 0
- `project/CLAUDE.md` is `<!-- Generated by enozunu. Do not edit directly. -->\n\n# Team conventions\n\n# Project conventions\n`

<a id="example-2-3-3-a-project-uses-its-own-instructions-with-inherited-skills"></a>
#### a project uses its own instructions with inherited skills

`shared/skills.kdl`

```
enozunu config-version=1 {
  provider {
    skills { skill "review" { local { path "skills/review" } } }
  }
  consumer { claude { use-skills "review" { when "reviewing" } } }
}
```

`shared/skills/review/SKILL.md`

```
# Review
```

`project/project.md`

```
# Project conventions
```

`project/enozunu.kdl`

```
enozunu config-version=1 {
  extends { local { path "../shared/skills.kdl" } }
  provider {
    instructions {
      claude { local { path "project.md" } }
    }
  }
}
```

```sh
enozunu summon --project-root project
```

**Verified outcome**

- the exit code is 0
- `project/CLAUDE.md` is ``<!-- Generated by enozunu. Do not edit directly. -->\n\n# Project conventions\n\n## Skill usage\n\n- When reviewing, always use the `review` skill.\n``

<a id="example-2-3-4-a-project-combines-manifests-prepared-per-purpose"></a>
#### a project combines manifests prepared per purpose

`shared/base.kdl`

```
enozunu config-version=1 {
  provider {
    skills { skill "review" { local { path "skills/review" } } }
    instructions { claude { local { path "team.md" } } }
  }
}
```

`shared/team.md`

```
# Team conventions
```

`shared/skills/review/SKILL.md`

```
# Review
```

`shared/rust.kdl`

```
enozunu config-version=1 {
  extends { local { path "base.kdl" } }
  provider {
    instructions { claude { local { path "rust.md" } } }
  }
  consumer { claude { use-skills "review" { when "changing Rust code" } } }
}
```

`shared/rust.md`

```
# Rust conventions
```

`shared/cli.kdl`

```
enozunu config-version=1 {
  extends { local { path "base.kdl" } }
  consumer { claude { use-skills "review" { when "changing a CLI" } } }
}
```

`project/enozunu.kdl`

```
enozunu config-version=1 {
  extends {
    local { path "../shared/rust.kdl" }
    local { path "../shared/cli.kdl" }
  }
}
```

```sh
enozunu summon --project-root project
```

**Verified outcome**

- the exit code is 0
- `project/CLAUDE.md` is ``<!-- Generated by enozunu. Do not edit directly. -->\n\n# Team conventions\n\n# Rust conventions\n\n## Skill usage\n\n- When changing Rust code, always use the `review` skill.\n- When changing a CLI, always use the `review` skill.\n``

<a id="group-3-materialize"></a>
## Materialize

<a id="section-3-1-materialize-a-local-skill"></a>
### Materialize a local skill

The smallest useful manifest: one `local` skill source under `provider` and one `use-skills` selection under `consumer.claude`.
`enozunu summon` copies the source into the Claude-native path `.claude/skills/<name>/` and records what it wrote in `.enozunu/provenance.json`.
A `local` source lives inside the project, so nothing is fetched over the network.

<a id="example-3-1-1-summon-materializes-a-local-skill-into-the-claude-native-path"></a>
#### summon materializes a local skill into the Claude-native path

`sources/demo-skill/SKILL.md`

```
---
name: demo-skill
description: demo skill materialized from a local source
---

# Demo Skill
```

`enozunu.kdl`

```
enozunu config-version=1 {
  provider {
    skills {
      skill "demo-skill" {
        local {
          path "sources/demo-skill"
        }
      }
    }
  }
  consumer {
    claude {
      use-skills "demo-skill"
    }
  }
}
```

```sh
enozunu summon
```

**Verified outcome**

- the exit code is 0
- standard output contains `materialized`
- `.claude/skills/demo-skill/SKILL.md` contains `demo skill materialized from a local source`
- `.enozunu/provenance.json` contains `demo-skill`

<a id="section-3-2-share-one-source-pool-across-targets"></a>
### Share one source pool across targets

Claude and Codex select from the same `provider.skills` and `provider.agents` pool, and each selection lands in that target's native path.
Skills are target-neutral, so both targets may select the same skill.
Agent sources are target-native — a Claude agent is a Markdown file and a Codex custom agent is a TOML file — and enozunu never converts between the two.

<a id="example-3-2-1-summon-materializes-one-skill-pool-into-both-target-native-paths"></a>
#### summon materializes one skill pool into both target-native paths

`sources/demo-skill/SKILL.md`

```
---
name: demo-skill
description: demo skill shared by both targets
---

# Demo Skill
```

`sources/claude-agent.md`

```
# Demo agent for Claude
```

`sources/codex-agent.toml`

```
name = "demo agent for Codex"
```

`enozunu.kdl`

```
enozunu config-version=1 {
  provider {
    skills {
      skill "demo-skill" {
        local {
          path "sources/demo-skill"
        }
      }
    }
    agents {
      agent "claude-agent" {
        local {
          path "sources/claude-agent.md"
        }
      }
      agent "codex-agent" {
        local {
          path "sources/codex-agent.toml"
        }
      }
    }
  }
  consumer {
    claude {
      use-skills "demo-skill"
      use-agents "claude-agent"
    }
    codex {
      use-skills "demo-skill"
      use-agents "codex-agent"
    }
  }
}
```

```sh
enozunu summon
```

**Verified outcome**

- the exit code is 0
- `.claude/skills/demo-skill/SKILL.md` exists
- `.agents/skills/demo-skill/SKILL.md` exists
- `.claude/agents/claude-agent.md` contains `Demo agent for Claude`
- `.codex/agents/codex-agent.toml` contains `demo agent for Codex`

<a id="group-4-reproducibility"></a>
## Reproducibility

<a id="section-4-1-resolve-a-git-source-and-lock-it"></a>
### Resolve a git source and lock it

A `git` source with a `branch` selector is mutable: the branch may move between runs.
The first `enozunu summon` records the resolved commit in `enozunu.lock.json`, and later runs materialize that recorded commit even after the branch advances.
Commit the lock file to make every machine materialize the same content; run `enozunu summon --update` when you want to follow the moved branch and refresh the lock.
Each case builds a git repository inside its own workspace and points the manifest at it with a `file://` URL, so the real resolver runs while the example stays offline.
The `SOURCE_URL` placeholder is substituted by a shell step because the workspace path is only known at run time, and the git steps run with `GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_NOSYSTEM=1` so ambient developer configuration cannot break the fixture.

<a id="example-4-1-1-the-first-summon-resolves-the-branch-and-creates-the-lock-file"></a>
#### the first summon resolves the branch and creates the lock file

**Preparation**

`source-repo/skills/demo-skill/SKILL.md`

```
---
name: demo-skill
description: demo skill resolved over git transport
---

# Demo Skill OLD
```

`enozunu.kdl`

```
enozunu config-version=1 {
  provider {
    skills {
      skill "demo-skill" {
        git {
          url "SOURCE_URL"
          branch "main"
          path "skills/demo-skill"
        }
      }
    }
  }
  consumer {
    claude {
      use-skills "demo-skill"
    }
  }
}
```

**Steps**

```sh
GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_NOSYSTEM=1 git init --quiet --initial-branch main source-repo
```

```sh
git -C source-repo config user.email "examples@example.com"
```

```sh
git -C source-repo config user.name "examples"
```

```sh
GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_NOSYSTEM=1 git -C source-repo add --all
```

```sh
GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_NOSYSTEM=1 git -C source-repo commit --quiet -m initial
```

```sh
sed -i "s|SOURCE_URL|file://$PWD/source-repo|" enozunu.kdl
```

```sh
enozunu summon
```

**Verified outcome**

- the exit code is 0
- standard output contains `created enozunu.lock.json`
- `.claude/skills/demo-skill/SKILL.md` contains `Demo Skill OLD`
- `enozunu.lock.json` contains `"type": "branch"`
- `enozunu.lock.json` contains `"value": "main"`

<a id="example-4-1-2-the-lock-pins-the-commit-until-update"></a>
#### The lock pins the commit until --update

After the branch advances, a plain `summon` still materializes the locked commit, while `summon --update` follows the branch head and rewrites the lock.

**Preparation**

`source-repo/skills/demo-skill/SKILL.md`

```
---
name: demo-skill
description: demo skill resolved over git transport
---

# Demo Skill OLD
```

`enozunu.kdl`

```
enozunu config-version=1 {
  provider {
    skills {
      skill "demo-skill" {
        git {
          url "SOURCE_URL"
          branch "main"
          path "skills/demo-skill"
        }
      }
    }
  }
  consumer {
    claude {
      use-skills "demo-skill"
    }
  }
}
```

**Steps**

```sh
GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_NOSYSTEM=1 git init --quiet --initial-branch main source-repo
```

```sh
git -C source-repo config user.email "examples@example.com"
```

```sh
git -C source-repo config user.name "examples"
```

```sh
GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_NOSYSTEM=1 git -C source-repo add --all
```

```sh
GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_NOSYSTEM=1 git -C source-repo commit --quiet -m old
```

```sh
sed -i "s|SOURCE_URL|file://$PWD/source-repo|" enozunu.kdl
```

```sh
enozunu summon
```

**Verified outcome**

- the exit code is 0
- `.claude/skills/demo-skill/SKILL.md` contains `Demo Skill OLD`

```sh
sed -i 's/Demo Skill OLD/Demo Skill NEW/' source-repo/skills/demo-skill/SKILL.md
```

```sh
GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_NOSYSTEM=1 git -C source-repo commit --quiet -am new
```

```sh
enozunu summon
```

**Verified outcome**

- the exit code is 0
- `.claude/skills/demo-skill/SKILL.md` contains `Demo Skill OLD`
- not:
  - `.claude/skills/demo-skill/SKILL.md` contains `Demo Skill NEW`

```sh
enozunu summon --update
```

**Verified outcome**

- the exit code is 0
- standard output contains `updated enozunu.lock.json`
- `.claude/skills/demo-skill/SKILL.md` contains `Demo Skill NEW`

<a id="section-4-2-verify-reproducibility-in-ci-with-frozen"></a>
### Verify reproducibility in CI with --frozen

`enozunu summon --frozen` materializes strictly from `enozunu.lock.json` and fails when the lock file is missing or lacks an entry for a mutable source.
Run it in CI so a manifest change that was committed without its refreshed lock fails the build instead of silently resolving something new.
A missing lock always means it was never created or committed, so frozen mode fails even for a manifest with no mutable sources.

<a id="example-4-2-1-summon-frozen-fails-when-the-lock-file-is-missing"></a>
#### summon --frozen fails when the lock file is missing

**Preparation**

`sources/demo-skill/SKILL.md`

```
---
name: demo-skill
description: demo skill for the frozen workflow
---

# Demo Skill
```

`enozunu.kdl`

```
enozunu config-version=1 {
  provider {
    skills {
      skill "demo-skill" {
        local {
          path "sources/demo-skill"
        }
      }
    }
  }
  consumer {
    claude {
      use-skills "demo-skill"
    }
  }
}
```

**Steps**

```sh
enozunu summon --frozen
```

**Verified outcome**

- the exit code is 1
- standard error contains `lock-out-of-date`
- not:
  - the directory `.claude` exists
- not:
  - `enozunu.lock.json` exists

<a id="example-4-2-2-the-ci-workflow"></a>
#### The CI workflow

A normal `summon` writes the lock once; committing it makes the later frozen run pass.

**Preparation**

`sources/demo-skill/SKILL.md`

```
---
name: demo-skill
description: demo skill for the frozen workflow
---

# Demo Skill
```

`enozunu.kdl`

```
enozunu config-version=1 {
  provider {
    skills {
      skill "demo-skill" {
        local {
          path "sources/demo-skill"
        }
      }
    }
  }
  consumer {
    claude {
      use-skills "demo-skill"
    }
  }
}
```

**Steps**

```sh
enozunu summon
```

**Verified outcome**

- the exit code is 0
- `enozunu.lock.json` exists

```sh
enozunu summon --frozen
```

**Verified outcome**

- the exit code is 0
- `.claude/skills/demo-skill/SKILL.md` exists
