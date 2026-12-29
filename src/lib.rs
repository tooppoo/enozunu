//! Enozunu materializes declared AI-agent configuration sources into target AI-native paths.
//!
//! The pipeline is: parse and validate the manifest, plan target paths, resolve Git and local sources, check every artifact, then write outputs, the provenance record, and the lock file.

pub mod add_skill;
pub mod diagnostics;
pub mod extends;
pub mod gist;
pub mod git;
pub mod github_url;
pub mod init;
pub mod instruction;
pub mod lock;
pub mod manifest;
pub(crate) mod manifest_edit;
pub mod materialize;
pub mod plan;
pub mod provenance;
pub mod skill_override;
pub mod use_skill;

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use diagnostics::{Diagnostic, DiagnosticCode, Warning};
use extends::ManifestChain;
use gist::{GistRequest, GistResolver, GitTransportGistResolver};
use git::{CommitSha, GitError, GitResolutionRequest, GitResolver, GitSelector, ResolvedSource};
use manifest::{GistArtifactSelector, SourceReference, TargetAi};
use materialize::SourceBase;
use plan::{ArtifactKind, PlannedMaterialization, PlannedSource};
use provenance::{
    DeclaredSource, EntryOrigin, ProvenanceEntry, ProvenanceGitSelector, ProvenanceRecord,
    ProvenanceSource,
};

pub const MANIFEST_FILE_NAME: &str = "enozunu.kdl";
pub const PROVENANCE_VERSION: u32 = 2;

/// What a source reference resolved to in this run.
///
/// Each variant preserves the identity of its source kind: a Git source reports its resolved revision, a local source its canonical path, and a Gist source its id and pinned revision. A Gist is kept distinct from a Git origin even though Git transport materialized it.
#[derive(Debug)]
pub enum ResolvedOrigin {
    Git { revision: String },
    Local { resolved_path: String },
    Gist { id: String, revision: String },
}

impl ResolvedOrigin {
    /// Renders the origin for CLI output, keeping each source kind identifiable.
    ///
    /// A Gist is rendered as `gist: <id>@<revision>` so materialized Gist sources are never mistaken for ordinary Git sources.
    pub fn describe(&self) -> String {
        match self {
            ResolvedOrigin::Git { revision } => revision.clone(),
            ResolvedOrigin::Local { resolved_path } => format!("local: {resolved_path}"),
            ResolvedOrigin::Gist { id, revision } => format!("gist: {id}@{revision}"),
        }
    }
}

/// The outcome of one materialized entry, reported back to the CLI.
#[derive(Debug)]
pub struct MaterializedEntry {
    pub source_name: String,
    pub kind: plan::ArtifactKind,
    pub target_ai: TargetAi,
    /// Where each source came from, in the order the artifact was composed.
    pub origins: Vec<ResolvedOrigin>,
    pub target_rel_path: String,
}

/// How one run treats the lock file.
///
/// `Locked` is the default: reproducibility is opt-out, not opt-in, so a plain `summon` never
/// silently follows a moved branch or tag once a revision is recorded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LockMode {
    /// Resolve mutable selectors from recorded revisions when present; resolve and record anything missing.
    Locked,
    /// Ignore recorded revisions, re-resolve every mutable selector, and rewrite the lock file.
    Update,
    /// Resolve strictly from the lock file and never write it; fail when any mutable source is unlocked.
    Frozen,
}

/// What this run did to the lock file, reported so the CLI announces only real file changes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LockOutcome {
    Created,
    Updated,
    Unchanged,
    /// Frozen mode reads the lock as an input and must leave it untouched.
    NotWritten,
}

/// The full result of one materialization run.
#[derive(Debug)]
pub struct MaterializeOutcome {
    pub entries: Vec<MaterializedEntry>,
    pub lock: LockOutcome,
    /// Where the lock file lives for this run, so the CLI reports the same path the pipeline used.
    pub lock_path: PathBuf,
    pub warnings: Vec<Warning>,
}

/// Loads and validates the manifest at `manifest_path`, resolving its `extends` chain if it declares one.
///
/// A manifest without `extends` is only parsed. A chain is resolved like a `summon` run would resolve it — from the lock file when one records a mutable selector — but the lock file is never written.
pub fn load_manifest(
    manifest_path: &Path,
    resolver: &dyn GitResolver,
) -> Result<manifest::Manifest, Vec<Diagnostic>> {
    let mut session = Session::new(resolver, LockMode::Locked, lock_path_for(manifest_path));
    extends::load(manifest_path, &mut session).map(|(manifest, _)| manifest)
}

/// The lock file lives next to the root manifest: one lock covers the whole `extends` chain, and a lock beside an inherited manifest is never read.
pub(crate) fn lock_path_for(manifest_path: &Path) -> PathBuf {
    let manifest_dir = match manifest_path.parent() {
        Some(dir) if !dir.as_os_str().is_empty() => dir,
        _ => Path::new("."),
    };
    manifest_dir.join(lock::LOCK_FILE_NAME)
}

/// The lock file as this run's resolution input.
pub(crate) struct LockInput {
    pub(crate) exists: bool,
    /// Recorded revisions to resolve from; empty in `Update` mode, which re-resolves everything.
    pub(crate) locked: HashMap<(String, GitSelector), CommitSha>,
}

/// Resolves every remote source of one run — manifest sources and artifact sources alike — at most once per identity, under the run's lock mode.
///
/// Sharing one session is what makes a Git `(url, selector)` used by both an `extends` and a Skill resolve once and lock as one entry.
/// The lock file is read on first need: a standalone manifest reads it after planning, exactly as before inheritance existed, while a chain reads it before fetching its first remote manifest.
pub(crate) struct Session<'a> {
    git: &'a dyn GitResolver,
    pub(crate) lock_mode: LockMode,
    pub(crate) lock_path: PathBuf,
    lock: Option<LockInput>,
    git_sources: HashMap<(String, GitSelector), ResolvedSource>,
    gist_sources: HashMap<(String, String), ResolvedSource>,
}

impl<'a> Session<'a> {
    pub(crate) fn new(git: &'a dyn GitResolver, lock_mode: LockMode, lock_path: PathBuf) -> Self {
        Self {
            git,
            lock_mode,
            lock_path,
            lock: None,
            git_sources: HashMap::new(),
            gist_sources: HashMap::new(),
        }
    }

    /// Reads the lock file once.
    ///
    /// A corrupt or unsupported lock file fails every mode, including `Update`: silently rebuilding over a record the user may have meant to keep would destroy the pinned revisions it held.
    pub(crate) fn lock(&mut self) -> Result<&LockInput, Diagnostic> {
        if self.lock.is_none() {
            let record = lock::read(&self.lock_path)?;
            let locked = match self.lock_mode {
                LockMode::Update => HashMap::new(),
                LockMode::Locked | LockMode::Frozen => record
                    .as_ref()
                    .map(lock::locked_revisions)
                    .unwrap_or_default(),
            };
            self.lock = Some(LockInput {
                exists: record.is_some(),
                locked,
            });
        }
        Ok(self.lock.as_ref().expect("the lock input was just read"))
    }

    /// Resolves one Git `(url, selector)` once per run.
    ///
    /// The selector — kind and value — is part of the key, so a branch whose name looks like a commit id never shares a resolution with a revision of the same text, and a branch never shares one with a tag of the same name.
    ///
    /// A locked hit swaps the request selector for the recorded revision while the result stays keyed by the declared selector, so callers and provenance keep addressing sources by what the manifest says. Resolving through the revision path also re-verifies that the materialized commit equals the recorded one, so a locked revision is checked, not trusted.
    pub(crate) fn resolve_git(
        &mut self,
        url: &str,
        selector: &GitSelector,
    ) -> Result<ResolvedSource, Diagnostic> {
        let key = (url.to_owned(), selector.clone());
        if let Some(source) = self.git_sources.get(&key) {
            return Ok(source.clone());
        }
        let locked_revision = self.lock()?.locked.get(&key).cloned();
        let request = GitResolutionRequest {
            url: url.to_owned(),
            selector: match &locked_revision {
                Some(revision) => GitSelector::Revision(revision.clone()),
                None => selector.clone(),
            },
        };
        match self.git.resolve(&request) {
            Ok(source) => {
                self.git_sources.insert(key, source.clone());
                Ok(source)
            }
            Err(e) => Err(match (locked_revision, e) {
                // A recorded revision can vanish upstream (force-push plus pruning); the declared
                // selector alone cannot say so, so the report points at the lock as the cause and
                // names the way out.
                (Some(_), GitError::RevisionNotFound(message)) => Diagnostic::new(
                    DiagnosticCode::GitResolution,
                    format!(
                        "{message}; the locked revision may no longer exist upstream; run `enozunu summon --update` to re-resolve it"
                    ),
                ),
                (_, e) => git_error_diagnostic(e),
            }),
        }
    }

    /// Resolves one Gist `(id, revision)` once per run, so every source referencing that revision shares one exported content tree.
    pub(crate) fn resolve_gist(
        &mut self,
        id: &manifest::GistId,
        revision: &CommitSha,
    ) -> Result<ResolvedSource, Diagnostic> {
        let key = gist_key(id, revision);
        if let Some(source) = self.gist_sources.get(&key) {
            return Ok(source.clone());
        }
        // Gist sources resolve over the same Git transport, but through the Gist boundary so failures carry Gist-specific diagnostic codes.
        let source = GitTransportGistResolver::new(self.git).resolve(&GistRequest {
            id: id.clone(),
            revision: revision.clone(),
        })?;
        self.gist_sources.insert(key, source.clone());
        Ok(source)
    }
}

/// Runs the full materialization pipeline and writes the provenance record and the lock file.
///
/// All sources are resolved and all artifacts are checked before the first target write, so a failing entry does not leave the project half-updated.
pub fn run_materialize(
    manifest_path: &Path,
    project_root: &Path,
    resolver: &dyn GitResolver,
    lock_mode: LockMode,
) -> Result<MaterializeOutcome, Vec<Diagnostic>> {
    let lock_path = lock_path_for(manifest_path);
    let mut session = Session::new(resolver, lock_mode, lock_path.clone());
    let (manifest, chain) = extends::load(manifest_path, &mut session)?;
    let planned = plan::plan(&manifest)?;

    let lock_input = session.lock().map_err(|d| vec![d])?;
    if lock_mode == LockMode::Frozen {
        let diags =
            frozen_lock_diagnostics(&planned, lock_input.exists, &lock_path, &lock_input.locked);
        if !diags.is_empty() {
            return Err(diags);
        }
    }

    resolve_git_sources(&planned, &mut session)?;
    resolve_gist_sources(&planned, &mut session)?;

    // Local sources are checked against every target this run writes, not only their own.
    let target_rel_paths: Vec<String> = planned
        .iter()
        .map(|entry| entry.target_rel_path.clone())
        .collect();

    let mut diags = Vec::new();
    if chain.uses_extends() {
        diags.extend(manifest_overlap_diagnostics(
            &chain,
            project_root,
            &target_rel_paths,
        ));
    }

    let mut checked = Vec::new();
    for entry in &planned {
        let bases: Vec<SourceBase> = entry
            .sources
            .iter()
            .map(|source| source_base(source, &session, &chain))
            .collect();
        // Instructions are rendered here, inside the check phase: every source read, UTF-8 decode, and the composition complete before the first target write, so a failing instruction leaves Skills, agents, and other targets untouched.
        let result =
            materialize::check(entry, &bases, project_root, &target_rel_paths).and_then(|mut c| {
                if entry.kind == ArtifactKind::Instruction {
                    let content = render_instruction(entry, &c.source_abs, &manifest)?;
                    c.rendered = Some(materialize::RenderedContent::Instruction(content));
                }
                Ok(c)
            });
        match result {
            Ok(c) => {
                let origins: Vec<ResolvedOrigin> = entry
                    .sources
                    .iter()
                    .zip(&c.source_abs)
                    .map(|(source, path)| resolved_origin(source, path, &session))
                    .collect();
                checked.push((entry, origins, c));
            }
            Err(d) => diags.extend(d),
        }
    }
    if !diags.is_empty() {
        return Err(diags);
    }

    let mut results = Vec::new();
    let mut provenance_entries = Vec::new();
    for (entry, origins, checked) in checked {
        materialize::execute(&checked).map_err(|diag| {
            vec![if entry.skill_overrides.is_empty() {
                diag
            } else {
                materialize::override_diagnostic(entry, diag)
            }]
        })?;
        let mut declared_sources: Vec<DeclaredSource> = entry
            .sources
            .iter()
            .zip(&origins)
            .map(|(source, origin)| DeclaredSource {
                source: provenance_source(&source.reference, origin),
                declared_in: chain
                    .uses_extends()
                    .then(|| chain.layer(source.declared_in).origin.to_provenance()),
            })
            .collect();
        provenance_entries.push(ProvenanceEntry {
            source_name: entry.source_name.clone(),
            kind: entry.kind.as_str().to_owned(),
            origin: match entry.kind {
                ArtifactKind::Instruction => EntryOrigin::Composed {
                    sources: declared_sources,
                },
                ArtifactKind::Skill | ArtifactKind::Agent => {
                    EntryOrigin::Copied(declared_sources.remove(0))
                }
            },
            target_ai: entry.target_ai.as_str().to_owned(),
            target_path: entry.target_rel_path.clone(),
            overrides: (!entry.skill_overrides.is_empty()).then(|| {
                provenance::AppliedFrontmatter {
                    file: skill_override::FILE,
                    format: "frontmatter",
                    operations: entry.skill_overrides.clone(),
                }
            }),
            instruction_override_history: entry
                .instruction_override_history
                .iter()
                .map(|step| provenance::InstructionOverride {
                    replaced: step
                        .replaced
                        .iter()
                        .map(|layer| chain.layer(*layer).origin.to_provenance())
                        .collect(),
                    replacement: chain.layer(step.replacement).origin.to_provenance(),
                })
                .collect(),
        });
        results.push(MaterializedEntry {
            source_name: entry.source_name.clone(),
            kind: entry.kind,
            target_ai: entry.target_ai,
            origins,
            target_rel_path: entry.target_rel_path.clone(),
        });
    }

    provenance::write(
        project_root,
        &ProvenanceRecord {
            version: PROVENANCE_VERSION,
            manifest_chain: chain.uses_extends().then(|| {
                chain
                    .deepest_first()
                    .map(|layer| layer.origin.to_provenance())
                    .collect()
            }),
            entries: provenance_entries,
        },
    )
    .map_err(|d| vec![d])?;

    let lock_outcome = match lock_mode {
        LockMode::Frozen => LockOutcome::NotWritten,
        LockMode::Locked | LockMode::Update => {
            // Rebuilt from everything this run resolved — `extends` sources included — so a source that left the manifest or the chain is pruned.
            let record = lock::build(&session.git_sources).map_err(|d| vec![d])?;
            match lock::write(&lock_path, &record).map_err(|d| vec![d])? {
                lock::WriteOutcome::Created => LockOutcome::Created,
                lock::WriteOutcome::Updated => LockOutcome::Updated,
                lock::WriteOutcome::Unchanged => LockOutcome::Unchanged,
            }
        }
    };

    Ok(MaterializeOutcome {
        entries: results,
        lock: lock_outcome,
        lock_path,
        warnings: manifest.warnings(),
    })
}

/// Rejects a run whose targets would replace or delete a manifest of its own `extends` chain.
///
/// Only manifests read from the filesystem can collide; a manifest from a Git or Gist source lives in the resolver's export. The check applies only to runs that use `extends`, keeping standalone manifests on their established contract.
fn manifest_overlap_diagnostics(
    chain: &ManifestChain,
    project_root: &Path,
    target_rel_paths: &[String],
) -> Vec<Diagnostic> {
    let project_canon = match project_root.canonicalize() {
        Ok(path) => path,
        Err(e) => {
            return vec![Diagnostic::new(
                DiagnosticCode::Io,
                format!("failed to resolve project root: {e}"),
            )];
        }
    };
    let mut diags = Vec::new();
    for layer in chain.deepest_first() {
        let extends::ManifestOrigin::Local { resolved_path, .. } = &layer.origin else {
            continue;
        };
        for target_rel_path in target_rel_paths {
            let target =
                match materialize::overlap_check_target(&project_canon.join(target_rel_path)) {
                    Ok(target) => target,
                    Err(d) => {
                        diags.push(d);
                        continue;
                    }
                };
            if resolved_path.starts_with(&target) || target.starts_with(resolved_path) {
                diags.push(Diagnostic::new(
                    DiagnosticCode::UnsafePath,
                    format!(
                        "{} overlaps the materialization target `{target_rel_path}`; summon would replace or delete a manifest of its own `extends` chain",
                        layer.display()
                    ),
                ));
            }
        }
    }
    diags
}

/// Where one planned source's paths resolve from. Its remote source must already be resolved in `session`.
fn source_base<'a>(
    source: &PlannedSource,
    session: &'a Session,
    chain: &'a ManifestChain,
) -> SourceBase<'a> {
    let (dir, local_root) = match &source.reference {
        SourceReference::Git { url, selector, .. } => (
            &session.git_sources[&(url.clone(), selector.clone())].content_root,
            None,
        ),
        // A `local.path` resolves from the manifest that declared it, and stays inside the content of the Git or Gist source that provided that manifest.
        SourceReference::Local { .. } => {
            let declared_in = chain.layer(source.declared_in);
            (&declared_in.local_base, declared_in.content_root.as_deref())
        }
        SourceReference::Gist { id, revision, .. } => (
            &session.gist_sources[&gist_key(id, revision)].content_root,
            None,
        ),
    };
    SourceBase { dir, local_root }
}

/// What one planned source resolved to. Its remote source must already be resolved in `session`.
fn resolved_origin(source: &PlannedSource, source_abs: &Path, session: &Session) -> ResolvedOrigin {
    match &source.reference {
        SourceReference::Git { url, selector, .. } => ResolvedOrigin::Git {
            revision: session.git_sources[&(url.clone(), selector.clone())]
                .commit
                .clone(),
        },
        SourceReference::Local { .. } => ResolvedOrigin::Local {
            resolved_path: source_abs.display().to_string(),
        },
        SourceReference::Gist { id, revision, .. } => ResolvedOrigin::Gist {
            id: id.as_str().to_owned(),
            revision: session.gist_sources[&gist_key(id, revision)].commit.clone(),
        },
    }
}

/// Reads one instruction entry's base documents and renders them with its target's Skill usage rules, reporting every unreadable document.
fn render_instruction(
    entry: &PlannedMaterialization,
    source_abs: &[PathBuf],
    manifest: &manifest::Manifest,
) -> Result<String, Vec<Diagnostic>> {
    let mut documents = Vec::new();
    let mut diags = Vec::new();
    for (source, path) in entry.sources.iter().zip(source_abs) {
        match read_document(&source.label, path) {
            Ok(document) => documents.push(document),
            Err(d) => diags.push(d),
        }
    }
    if !diags.is_empty() {
        return Err(diags);
    }

    // The entry exists only because this target's consumer is declared (see plan_target), so the lookup cannot miss.
    let usages = match entry.target_ai {
        TargetAi::Claude => &manifest.consumer.claude,
        TargetAi::Codex => &manifest.consumer.codex,
    }
    .as_ref()
    .map(|c| c.use_skills.as_slice())
    .expect("an instruction is planned only for a declared consumer target");

    Ok(instruction::render(&documents, usages))
}

fn read_document(label: &str, path: &Path) -> Result<String, Diagnostic> {
    let bytes = std::fs::read(path).map_err(|e| {
        Diagnostic::new(
            DiagnosticCode::Io,
            format!("{label}: failed to read base document: {e}"),
        )
    })?;
    instruction::decode_document(&bytes).map_err(|e| match e {
        instruction::RenderError::InvalidUtf8 { valid_up_to } => Diagnostic::new(
            DiagnosticCode::ArtifactShape,
            format!("{label}: base document is not valid UTF-8 (valid up to byte {valid_up_to})"),
        ),
    })
}

/// Collects every reason frozen mode cannot resolve this run from the lock file.
///
/// A missing lock file fails unconditionally, even for a manifest with no mutable sources: every
/// successful non-frozen run writes a lock — an empty one when nothing is mutable — so a missing
/// file always means the lock was never created or never committed, which is exactly what frozen
/// mode exists to catch.
/// Per-source gaps are gathered before failing — matching how manifest validation reports
/// evidence — so one frozen run names every source that needs locking instead of failing one
/// source at a time.
/// The check runs before any resolution, keeping a frozen failure free of network side effects.
fn frozen_lock_diagnostics(
    planned: &[PlannedMaterialization],
    lock_file_exists: bool,
    lock_path: &Path,
    locked: &HashMap<(String, GitSelector), CommitSha>,
) -> Vec<Diagnostic> {
    if !lock_file_exists {
        return vec![Diagnostic::new(
            DiagnosticCode::LockOutOfDate,
            format!(
                "cannot materialize with --frozen: {} not found; run `enozunu summon` to create it",
                lock_path.display()
            ),
        )];
    }
    let mut diags = Vec::new();
    let mut seen = HashSet::new();
    for source in planned.iter().flat_map(|entry| &entry.sources) {
        let SourceReference::Git { url, selector, .. } = &source.reference else {
            continue;
        };
        let (kind, value) = match selector {
            GitSelector::Branch(branch) => ("branch", branch),
            GitSelector::Tag(tag) => ("tag", tag),
            GitSelector::Revision(_) => continue,
        };
        let key = (url.clone(), selector.clone());
        if locked.contains_key(&key) || !seen.insert(key) {
            continue;
        }
        diags.push(Diagnostic::new(
            DiagnosticCode::LockOutOfDate,
            format!(
                "cannot materialize with --frozen: source `{url}` ({kind} `{value}`) has no entry in {}; run `enozunu summon` to lock it",
                lock_path.display()
            ),
        ));
    }
    diags
}

fn provenance_source(reference: &SourceReference, origin: &ResolvedOrigin) -> ProvenanceSource {
    match (reference, origin) {
        (
            SourceReference::Git {
                url,
                selector,
                path,
            },
            ResolvedOrigin::Git { revision },
        ) => ProvenanceSource::Git {
            url: url.clone(),
            selector: ProvenanceGitSelector::from(selector),
            path: path.clone(),
            resolved_revision: revision.clone(),
        },
        (SourceReference::Local { path }, ResolvedOrigin::Local { resolved_path }) => {
            ProvenanceSource::Local {
                path: path.clone(),
                resolved_path: resolved_path.clone(),
            }
        }
        // The resolved revision equals the pinned revision (checkout is verified against it), so it is recorded as `gist`, never as `git`, even though Git transport produced it.
        (SourceReference::Gist { selector, .. }, ResolvedOrigin::Gist { id, revision }) => {
            ProvenanceSource::Gist {
                id: id.clone(),
                revision: revision.clone(),
                // A root-selecting Skill Gist records no `file`, keeping the provenance shape aligned with the manifest contract.
                file: match selector {
                    GistArtifactSelector::Root => None,
                    GistArtifactSelector::File { path } => Some(path.clone()),
                },
            }
        }
        // The origin is constructed from the reference in run_materialize, so the variants always match.
        _ => unreachable!("resolved origin kind diverged from its source reference kind"),
    }
}

/// The immutable cache key for a resolved Gist: `(id, revision)`.
///
/// The artifact kind and selector are not part of the key, so Skill and agent sources referencing one Gist revision share a single resolved content tree.
fn gist_key(id: &manifest::GistId, revision: &git::CommitSha) -> (String, String) {
    (id.as_str().to_owned(), revision.as_str().to_owned())
}

/// Resolves every planned Git source, collecting every failure instead of stopping at the first.
///
/// Local and Gist references are skipped here: local paths are checked directly against the filesystem, and Gist sources resolve through the Gist boundary. A source the `extends` chain already resolved is reused.
fn resolve_git_sources(
    planned: &[PlannedMaterialization],
    session: &mut Session,
) -> Result<(), Vec<Diagnostic>> {
    let mut diags = Vec::new();
    for (entry, source) in planned_sources(planned) {
        let SourceReference::Git { url, selector, .. } = &source.reference else {
            continue;
        };
        if let Err(d) = session.resolve_git(url, selector) {
            diags.push(located(d, entry, source));
        }
    }
    if diags.is_empty() { Ok(()) } else { Err(diags) }
}

/// Maps a Git-source transport failure to a diagnostic.
///
/// For a Git source, a fetch failure and an unresolved branch or revision are all `GitResolution`; only a local filesystem failure is `Io`. Gist sources use their own mapping so their transport failures are not reported as `GitResolution`.
pub(crate) fn git_error_diagnostic(error: GitError) -> Diagnostic {
    match error {
        GitError::Fetch(message) | GitError::RevisionNotFound(message) => {
            Diagnostic::new(DiagnosticCode::GitResolution, message)
        }
        GitError::Io(message) => Diagnostic::new(DiagnosticCode::Io, message),
    }
}

/// Resolves every planned Gist source, collecting every failure.
fn resolve_gist_sources(
    planned: &[PlannedMaterialization],
    session: &mut Session,
) -> Result<(), Vec<Diagnostic>> {
    let mut diags = Vec::new();
    for (entry, source) in planned_sources(planned) {
        let SourceReference::Gist { id, revision, .. } = &source.reference else {
            continue;
        };
        if let Err(d) = session.resolve_gist(id, revision) {
            diags.push(located(d, entry, source));
        }
    }
    if diags.is_empty() { Ok(()) } else { Err(diags) }
}

fn planned_sources(
    planned: &[PlannedMaterialization],
) -> impl Iterator<Item = (&PlannedMaterialization, &PlannedSource)> {
    planned
        .iter()
        .flat_map(|entry| entry.sources.iter().map(move |source| (entry, source)))
}

/// Names the failing source when its artifact has several, because a transport failure alone names only the repository or the Gist.
fn located(
    mut diagnostic: Diagnostic,
    entry: &PlannedMaterialization,
    source: &PlannedSource,
) -> Diagnostic {
    if entry.sources.len() > 1 {
        diagnostic.message = format!("{}: {}", source.label, diagnostic.message);
    }
    diagnostic
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn describe_keeps_each_origin_kind_identifiable() {
        assert_eq!(
            ResolvedOrigin::Git {
                revision: "abc123".to_owned()
            }
            .describe(),
            "abc123"
        );
        assert_eq!(
            ResolvedOrigin::Local {
                resolved_path: "/repo/skills/demo".to_owned()
            }
            .describe(),
            "local: /repo/skills/demo"
        );
        assert_eq!(
            ResolvedOrigin::Gist {
                id: "2decf6c462d9b4418f2".to_owned(),
                revision: "468aac8caed5f0c3b859b8286968e2c78e2b8760".to_owned(),
            }
            .describe(),
            "gist: 2decf6c462d9b4418f2@468aac8caed5f0c3b859b8286968e2c78e2b8760"
        );
    }
}
