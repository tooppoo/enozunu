use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Parser, Subcommand};

use enozunu::MANIFEST_FILE_NAME;
use enozunu::diagnostics::Diagnostic;
use enozunu::git::CommandGitResolver;

#[derive(Parser)]
#[command(
    name = "enozunu",
    version,
    about = "Cross-provider configuration materializer for AI agent tooling"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Write a starter manifest with placeholder values, without overwriting an existing one.
    Init {
        /// Path of the manifest to create. Defaults to enozunu.kdl in the project root.
        #[arg(long)]
        manifest: Option<PathBuf>,
        /// Project root directory. Defaults to the current directory.
        #[arg(long, default_value = ".")]
        project_root: PathBuf,
    },
    /// Add a Skill source declaration to the manifest.
    AddSkill {
        /// Name to declare the Skill source under.
        skill_id: String,
        /// Skill source: a path to a local Skill directory containing SKILL.md, or a GitHub
        /// tree/blob URL pointing at a Skill directory (…/tree/<ref>/<path> or …/blob/<ref>/<path>/SKILL.md).
        source: String,
        /// Path to the manifest. Defaults to enozunu.kdl in the project root.
        #[arg(long)]
        manifest: Option<PathBuf>,
        /// Project root directory. Defaults to the current directory.
        #[arg(long, default_value = ".")]
        project_root: PathBuf,
    },
    /// Select a provider Skill for a consumer target in the manifest.
    UseSkill {
        /// Consumer target AI to select the Skill for (claude or codex).
        consumer: String,
        /// Name of the Skill source to select, as declared under provider.skills.
        skill_id: String,
        /// Usage rule recorded on the selection and inserted into the generated instruction
        /// file; repeatable. Requires an instruction source for the consumer.
        #[arg(long = "when", value_name = "CONDITION")]
        whens: Vec<String>,
        /// Path to the manifest. Defaults to enozunu.kdl in the project root.
        #[arg(long)]
        manifest: Option<PathBuf>,
        /// Project root directory. Defaults to the current directory.
        #[arg(long, default_value = ".")]
        project_root: PathBuf,
    },
    /// Parse and validate the manifest, and the manifests it extends, without materializing anything.
    Validate {
        /// Path to the manifest. Defaults to enozunu.kdl in the project root.
        #[arg(long)]
        manifest: Option<PathBuf>,
        /// Project root directory. Defaults to the current directory.
        #[arg(long, default_value = ".")]
        project_root: PathBuf,
    },
    /// Resolve sources and materialize them into target AI-native paths.
    // `summon` is the user-facing name for the internal materialization pipeline (`run_materialize`).
    // The CLI verb and the `materialize` module deliberately differ; keep both in mind when renaming either side.
    Summon {
        /// Path to the manifest. Defaults to enozunu.kdl in the project root.
        #[arg(long)]
        manifest: Option<PathBuf>,
        /// Project root directory. Defaults to the current directory.
        #[arg(long, default_value = ".")]
        project_root: PathBuf,
        /// Re-resolve branch and tag selectors and refresh enozunu.lock.json.
        #[arg(long, conflicts_with = "frozen")]
        update: bool,
        /// Fail unless every branch and tag selector is recorded in enozunu.lock.json; never write the lock file. Intended for CI.
        #[arg(long)]
        frozen: bool,
    },
}

fn main() -> ExitCode {
    let cli = Cli::parse();

    let result = match cli.command {
        Command::Init {
            manifest,
            project_root,
        } => {
            let manifest_path = manifest.unwrap_or_else(|| project_root.join(MANIFEST_FILE_NAME));
            enozunu::init::run_init(&manifest_path, &project_root)
                .map(|()| {
                    println!("created {}", manifest_path.display());
                })
                .map_err(|d| vec![d])
        }
        Command::AddSkill {
            skill_id,
            source,
            manifest,
            project_root,
        } => {
            let manifest_path = manifest.unwrap_or_else(|| project_root.join(MANIFEST_FILE_NAME));
            // Resolves a URL source, and the Git sources of the manifest's `extends` chain.
            let resolver = CommandGitResolver::new(project_root.join(".enozunu/cache"));
            let result = if source.starts_with("http://") || source.starts_with("https://") {
                let mut confirm = |spec: &enozunu::github_url::GitSourceSpec| {
                    enozunu::add_skill::prompt_git_source_confirmation(
                        &mut std::io::stdin().lock(),
                        &mut std::io::stdout(),
                        &skill_id,
                        &manifest_path,
                        spec,
                    )
                };
                enozunu::add_skill::run_add_skill_from_url(
                    &manifest_path,
                    &skill_id,
                    &source,
                    &enozunu::git::CommandGitRefLister,
                    &resolver,
                    &mut confirm,
                )
            } else {
                std::env::current_dir()
                    .map_err(|e| {
                        vec![Diagnostic::new(
                            enozunu::diagnostics::DiagnosticCode::Io,
                            format!("failed to resolve the current directory: {e}"),
                        )]
                    })
                    .and_then(|cwd| {
                        enozunu::add_skill::run_add_skill(
                            &manifest_path,
                            &skill_id,
                            &source,
                            &cwd,
                            &resolver,
                        )
                    })
            };
            result.map(|outcome| match outcome {
                enozunu::add_skill::AddSkillOutcome::Added(added) => {
                    println!(
                        "added skill `{skill_id}` ({}) to {}",
                        added.describe(),
                        manifest_path.display()
                    );
                }
                enozunu::add_skill::AddSkillOutcome::AlreadyDeclared => {
                    println!(
                        "skill `{skill_id}` is already declared with the same source; {} is unchanged",
                        manifest_path.display()
                    );
                }
                enozunu::add_skill::AddSkillOutcome::Aborted => {
                    println!("aborted; {} is unchanged", manifest_path.display());
                }
            })
        }
        Command::UseSkill {
            consumer,
            skill_id,
            whens,
            manifest,
            project_root,
        } => {
            let manifest_path = manifest.unwrap_or_else(|| project_root.join(MANIFEST_FILE_NAME));
            // Only an `extends` chain with a Git source ever reaches the resolver.
            let resolver = CommandGitResolver::new(project_root.join(".enozunu/cache"));
            enozunu::use_skill::run_use_skill(
                &manifest_path,
                &consumer,
                &skill_id,
                &whens,
                &resolver,
            )
            .map(
                |outcome| match outcome {
                    enozunu::use_skill::UseSkillOutcome::Selected { appended_whens } => {
                        if appended_whens.is_empty() {
                            println!(
                                "selected skill `{skill_id}` for {consumer} in {}",
                                manifest_path.display()
                            );
                        } else {
                            // Only the rules actually recorded are listed, so a partially
                            // satisfied request reports exactly what changed.
                            let listed = appended_whens
                                .iter()
                                .map(|when| format!("\"{when}\""))
                                .collect::<Vec<_>>()
                                .join(", ");
                            println!(
                                "selected skill `{skill_id}` for {consumer} (when: {listed}) in {}",
                                manifest_path.display()
                            );
                        }
                    }
                    enozunu::use_skill::UseSkillOutcome::AlreadySelected => {
                        if whens.is_empty() {
                            println!(
                                "skill `{skill_id}` is already selected for {consumer}; {} is unchanged",
                                manifest_path.display()
                            );
                        } else {
                            println!(
                                "skill `{skill_id}` already has the requested `when` rules for {consumer}; {} is unchanged",
                                manifest_path.display()
                            );
                        }
                    }
                },
            )
        }
        Command::Validate {
            manifest,
            project_root,
        } => {
            let manifest_path = manifest.unwrap_or_else(|| project_root.join(MANIFEST_FILE_NAME));
            // Only an `extends` chain with a Git or Gist source ever reaches the resolver.
            let resolver = CommandGitResolver::new(project_root.join(".enozunu/cache"));
            enozunu::load_manifest(&manifest_path, &resolver).map(|manifest| {
                print_warnings(&manifest.warnings());
                println!("{} is valid", manifest_path.display());
            })
        }
        Command::Summon {
            manifest,
            project_root,
            update,
            frozen,
        } => {
            let manifest_path = manifest.unwrap_or_else(|| project_root.join(MANIFEST_FILE_NAME));
            let resolver = CommandGitResolver::new(project_root.join(".enozunu/cache"));
            // `conflicts_with` already rejects `--update --frozen`, so the two flags collapse to one mode here.
            let lock_mode = if update {
                enozunu::LockMode::Update
            } else if frozen {
                enozunu::LockMode::Frozen
            } else {
                enozunu::LockMode::Locked
            };
            enozunu::run_materialize(&manifest_path, &project_root, &resolver, lock_mode).map(
                |outcome| {
                    print_warnings(&outcome.warnings);
                    for entry in &outcome.entries {
                        // The target AI is named explicitly: a Codex Skill materializes to `.agents/skills/`, whose prefix does not itself read as "codex".
                        println!(
                            "materialized {} `{}` for {} -> {} ({})",
                            entry.kind.as_str(),
                            entry.source_name,
                            entry.target_ai.as_str(),
                            entry.target_rel_path,
                            entry
                                .origins
                                .iter()
                                .map(|origin| origin.describe())
                                .collect::<Vec<_>>()
                                .join(", ")
                        );
                    }
                    println!(
                        "recorded provenance in {}",
                        enozunu::provenance::PROVENANCE_REL_PATH
                    );
                    // Only a real file change is announced: an unchanged lock and frozen mode
                    // print nothing, so every lock line in the output means the file on disk moved.
                    // The default project root `.` would render as `./enozunu.lock.json`; stripping
                    // it matches how the provenance line prints a bare relative path.
                    let lock_path = outcome
                        .lock_path
                        .strip_prefix(".")
                        .unwrap_or(&outcome.lock_path);
                    match outcome.lock {
                        enozunu::LockOutcome::Created => {
                            println!("created {}", lock_path.display());
                        }
                        enozunu::LockOutcome::Updated => {
                            println!("updated {}", lock_path.display());
                        }
                        enozunu::LockOutcome::Unchanged | enozunu::LockOutcome::NotWritten => {}
                    }
                },
            )
        }
    };

    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(diags) => {
            report(&diags);
            ExitCode::FAILURE
        }
    }
}

fn report(diags: &[Diagnostic]) {
    for diag in diags {
        eprintln!("{diag}");
    }
}

/// Warnings go to stderr, like errors, so stdout stays the command's result.
fn print_warnings(warnings: &[enozunu::diagnostics::Warning]) {
    for warning in warnings {
        eprintln!("{warning}");
    }
}
