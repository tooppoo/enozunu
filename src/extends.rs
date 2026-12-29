//! Resolves the manifests a manifest `extends` and composes the effective manifest.
//!
//! The manifest module parses each manifest as a layer and composes layers, but never touches the filesystem or the network. This module owns that side: it fetches each inherited manifest through the same source resolution the provider sources use, decides the composition order, keeps the origin of every layer for diagnostics, `local` path resolution, and provenance, and rejects cycles, mixed revisions of one manifest, and runs that read too many manifests.
//! See docs/design/adr/20261219T060100Z_manifest-inheritance-with-extends.md for the inheritance contract.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use crate::diagnostics::{Diagnostic, DiagnosticCode};
use crate::git::GitSelector;
use crate::manifest::{
    self, GistArtifactSelector, LayerId, Manifest, ManifestLayer, ResolvedLayer, RootManifest,
    SourceReference,
};
use crate::provenance::{ProvenanceGitSelector, ProvenanceSource};
use crate::{LockMode, Session};

/// The most manifests one run may read, the root manifest included.
pub const MAX_MANIFESTS: usize = 33;

/// Where one manifest of a chain was read from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ManifestOrigin {
    /// A manifest file read from the filesystem: the root manifest, or one reached through `extends.local`.
    /// `path` is the path as given (the command's manifest path, or the declared `local.path`); `resolved_path` is the canonical file.
    Local {
        path: String,
        resolved_path: PathBuf,
    },
    /// A manifest read from a resolved Git checkout through `extends.git`.
    Git {
        url: String,
        selector: GitSelector,
        path: String,
        resolved_revision: String,
    },
    /// A manifest read from a pinned Gist revision through `extends.gist`.
    Gist {
        id: String,
        revision: String,
        file: String,
    },
}

impl ManifestOrigin {
    /// The origin as a provenance source object, in the same typed shapes provider sources use.
    pub fn to_provenance(&self) -> ProvenanceSource {
        match self {
            ManifestOrigin::Local {
                path,
                resolved_path,
            } => ProvenanceSource::Local {
                path: path.clone(),
                resolved_path: resolved_path.display().to_string(),
            },
            ManifestOrigin::Git {
                url,
                selector,
                path,
                resolved_revision,
            } => ProvenanceSource::Git {
                url: url.clone(),
                selector: ProvenanceGitSelector::from(selector),
                path: path.clone(),
                resolved_revision: resolved_revision.clone(),
            },
            ManifestOrigin::Gist { id, revision, file } => ProvenanceSource::Gist {
                id: id.clone(),
                revision: revision.clone(),
                file: Some(file.clone()),
            },
        }
    }
}

/// One manifest of a run.
#[derive(Debug, Clone)]
pub struct LoadedLayer {
    pub origin: ManifestOrigin,
    /// How diagnostics name this manifest, without the leading "manifest".
    label: String,
    /// Directory every `local.path` declared in this manifest resolves from.
    pub local_base: PathBuf,
    /// For a manifest read from inside a Git or Gist source, the canonical content root that its `local` references must stay inside.
    pub content_root: Option<PathBuf>,
    identity: ManifestIdentity,
    /// The manifest whose `extends` first reached this one; `None` for the root manifest.
    reached_from: Option<LayerId>,
}

impl LoadedLayer {
    /// The manifest's name in diagnostics, such as ``manifest `enozunu.kdl` ``.
    pub fn display(&self) -> String {
        format!("manifest {}", self.label)
    }

    /// Whether both manifests are one file of one Git or Gist source, at any revision.
    ///
    /// Declared `git` paths count too: a directory symlink on the path may lead somewhere else in each revision.
    fn same_file(&self, other: &Self) -> bool {
        let same_declared_path = match (&self.origin, &other.origin) {
            (ManifestOrigin::Git { path: a, .. }, ManifestOrigin::Git { path: b, .. }) => a == b,
            _ => false,
        };
        self.identity.content == other.identity.content
            && (self.identity.path == other.identity.path || same_declared_path)
    }
}

/// The resolved manifests of one run.
#[derive(Debug)]
pub struct ManifestChain {
    /// Indexed by `LayerId`, so the root manifest comes first.
    layers: Vec<LoadedLayer>,
    composition_order: Vec<LayerId>,
}

impl ManifestChain {
    pub fn layer(&self, id: LayerId) -> &LoadedLayer {
        &self.layers[id.index()]
    }

    /// Whether the root manifest extends another manifest; a standalone manifest is a chain of one.
    pub fn uses_extends(&self) -> bool {
        self.layers.len() > 1
    }

    /// Every manifest once, each after the manifests it extends; the root manifest comes last.
    pub fn in_composition_order(&self) -> impl Iterator<Item = &LoadedLayer> {
        self.composition_order.iter().map(|id| self.layer(*id))
    }

    /// The manifests from the root to `id`, along the `extends` declarations that first reached it.
    fn path_to(&self, id: LayerId) -> Vec<LayerId> {
        let mut path = vec![id];
        while let Some(from) = self.layer(path[path.len() - 1]).reached_from {
            path.push(from);
        }
        path.reverse();
        path
    }

    fn path_text(&self, id: LayerId) -> String {
        self.path_to(id)
            .into_iter()
            .map(|id| self.layer(id).label.as_str())
            .collect::<Vec<_>>()
            .join(" -> ")
    }

    /// Prefixes a diagnostic with the manifest it concerns and, past the root, the chain that reached it.
    fn in_chain(&self, diag: Diagnostic, id: LayerId) -> Diagnostic {
        let name = self.layer(id).display();
        let context = if id == LayerId::ROOT {
            format!("in {name}")
        } else {
            format!("in {name} (extends chain: {})", self.path_text(id))
        };
        Diagnostic::new(diag.code, format!("{context}: {}", diag.message))
    }
}

/// What makes two manifests the same one, for composing a manifest once and for cycle detection.
///
/// A manifest read through `extends.local` inside a Git or Gist source is content of that source, so it is the same manifest as one reached there directly.
#[derive(Debug, Clone, PartialEq, Eq)]
struct ManifestIdentity {
    content: ContentSource,
    /// The resolved commit or Gist revision; `None` for the filesystem.
    revision: Option<String>,
    /// Canonical, and relative to the content root of a Git or Gist source.
    path: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum ContentSource {
    Filesystem,
    /// URL identity is the raw declared string, exactly as Git source resolution keys it; no URL normalization is introduced for manifests.
    Git(String),
    Gist(String),
}

impl ManifestIdentity {
    fn filesystem(path: PathBuf) -> Self {
        Self {
            content: ContentSource::Filesystem,
            revision: None,
            path,
        }
    }
}

/// An inherited manifest located in its source, not yet read.
///
/// Reading waits until the manifest is known to be a new one within the limit.
struct Located {
    file: PathBuf,
    /// How a failure to read the file names it.
    what: String,
    layer: LoadedLayer,
}

/// Loads the manifest at `manifest_path` and, when it declares `extends`, every manifest it inherits.
///
/// A manifest without `extends` is parsed exactly as a standalone manifest always was, and `session` is not consulted.
pub(crate) fn load(
    manifest_path: &Path,
    session: &mut Session,
) -> Result<(Manifest, ManifestChain), Vec<Diagnostic>> {
    let text = std::fs::read_to_string(manifest_path).map_err(|e| {
        vec![Diagnostic::new(
            DiagnosticCode::Io,
            format!("failed to read {}: {e}", manifest_path.display()),
        )]
    })?;
    load_text(manifest_path, &text, session)
}

/// Like [`load`], with `text` standing in for the file's current contents.
///
/// A manifest-editing command validates its candidate this way before replacing the file: the candidate takes the root manifest's place in the chain, so it is checked against everything it inherits.
pub(crate) fn load_text(
    manifest_path: &Path,
    text: &str,
    session: &mut Session,
) -> Result<(Manifest, ManifestChain), Vec<Diagnostic>> {
    // Relative `local.path` values resolve from the manifest file's directory, not the process working directory.
    let manifest_dir = match manifest_path.parent() {
        Some(dir) if !dir.as_os_str().is_empty() => dir,
        _ => Path::new("."),
    };
    let mut root = LoadedLayer {
        origin: ManifestOrigin::Local {
            path: manifest_path.display().to_string(),
            resolved_path: manifest_path.to_path_buf(),
        },
        label: format!("`{}`", manifest_path.display()),
        local_base: manifest_dir.to_path_buf(),
        content_root: None,
        identity: ManifestIdentity::filesystem(manifest_path.to_path_buf()),
        reached_from: None,
    };

    let root_layer = match manifest::parse_root(text)? {
        RootManifest::Standalone(manifest) => {
            return Ok((
                manifest,
                ManifestChain {
                    layers: vec![root],
                    composition_order: vec![LayerId::ROOT],
                },
            ));
        }
        RootManifest::Extends(layer) => layer,
    };

    // Only a chain needs the canonical root path: it is the root's cycle identity and the subject of the manifest/target overlap check.
    let root_canon = manifest_path.canonicalize().map_err(|e| {
        vec![Diagnostic::new(
            DiagnosticCode::Io,
            format!("failed to resolve {}: {e}", manifest_path.display()),
        )]
    })?;
    root.origin = ManifestOrigin::Local {
        path: manifest_path.display().to_string(),
        resolved_path: root_canon.clone(),
    };
    root.identity = ManifestIdentity::filesystem(root_canon);

    let mut loader = Loader {
        session,
        chain: ManifestChain {
            layers: vec![root],
            composition_order: Vec::new(),
        },
        resolved: Vec::new(),
    };
    loader.resolve(root_layer)?;
    let Loader {
        chain, resolved, ..
    } = loader;
    reject_mixed_revisions(&chain, &resolved)?;
    let manifest = manifest::compose(resolved, &|id| chain.layer(id).display())?;
    Ok((manifest, chain))
}

/// Reads every manifest the root manifest inherits, depth first.
struct Loader<'s, 'r> {
    session: &'s mut Session<'r>,
    chain: ManifestChain,
    /// The layers whose bases are all resolved, in composition order.
    resolved: Vec<ResolvedLayer>,
}

impl Loader<'_, '_> {
    /// Resolves everything `layer` extends, then places `layer` after it in composition order.
    ///
    /// A manifest reached again keeps the position it first got. Recursion is bounded by `MAX_MANIFESTS`.
    fn resolve(&mut self, layer: ManifestLayer) -> Result<BTreeSet<LayerId>, Vec<Diagnostic>> {
        let id = layer.id;
        let mut bases = BTreeSet::new();
        for reference in &layer.extends {
            let located = self.locate(reference.source(), id)?;
            let known = self
                .chain
                .layers
                .iter()
                .position(|l| l.identity == located.layer.identity)
                .map(LayerId::new);
            let base = match known {
                Some(base) if self.chain.path_to(id).contains(&base) => {
                    return Err(vec![Diagnostic::new(
                        DiagnosticCode::ManifestShape,
                        format!(
                            "the `extends` chain forms a cycle: {} -> {}",
                            self.chain.path_text(id),
                            located.layer.label
                        ),
                    )]);
                }
                Some(base) => {
                    let earlier = self
                        .resolved
                        .iter()
                        .find(|r| r.layer.id == base)
                        .expect("a known manifest outside the current path is resolved");
                    bases.extend(&earlier.bases);
                    base
                }
                None => {
                    let base = LayerId::new(self.chain.layers.len());
                    if base.index() == MAX_MANIFESTS {
                        return Err(vec![self.chain.in_chain(
                            Diagnostic::new(
                                DiagnosticCode::ManifestShape,
                                format!(
                                    "`extends` reaches more than the maximum of {MAX_MANIFESTS} manifests, counting the root manifest"
                                ),
                            ),
                            id,
                        )]);
                    }
                    let text = read_manifest_file(&located.file, &located.what)
                        .map_err(|d| vec![self.chain.in_chain(d, id)])?;
                    self.chain.layers.push(located.layer);
                    let base_layer = manifest::parse_layer(&text, base).map_err(|diags| {
                        diags
                            .into_iter()
                            .map(|d| self.chain.in_chain(d, base))
                            .collect::<Vec<_>>()
                    })?;
                    bases.extend(self.resolve(base_layer)?);
                    base
                }
            };
            bases.insert(base);
        }
        self.chain.composition_order.push(id);
        self.resolved.push(ResolvedLayer {
            layer,
            bases: bases.clone(),
        });
        Ok(bases)
    }

    /// Locates the manifest `reference` names, fetching its source if it is remote and resolving it in the context of `declaring`, the manifest that declares it.
    ///
    /// Errors are prefixed with the declaring manifest and the chain that reached it, except a lock file failure, which concerns the run rather than any manifest.
    fn locate(
        &mut self,
        reference: &SourceReference,
        declaring: LayerId,
    ) -> Result<Located, Vec<Diagnostic>> {
        let chain = &self.chain;
        let session = &mut *self.session;
        let wrap = |d| vec![chain.in_chain(d, declaring)];
        match reference {
            SourceReference::Local { path } => {
                locate_local(path, chain.layer(declaring), declaring).map_err(wrap)
            }
            SourceReference::Git {
                url,
                selector,
                path,
            } => {
                session.lock().map_err(|d| vec![d])?;
                require_locked(session, url, selector).map_err(wrap)?;
                let source = session
                    .resolve_git(url, selector)
                    .map_err(|d| wrap(resolving_extends(d)))?;
                let what = format!("`extends` manifest `{path}` in git `{url}`");
                let (file, content_root) =
                    locate_remote_file(&source.content_root, path, &what).map_err(wrap)?;
                Ok(Located {
                    what,
                    layer: LoadedLayer {
                        label: format!("`{path}` in git `{url}` ({})", describe_selector(selector)),
                        local_base: parent_dir(&file),
                        identity: ManifestIdentity {
                            content: ContentSource::Git(url.clone()),
                            revision: Some(source.commit.clone()),
                            path: path_in(&content_root, &file),
                        },
                        content_root: Some(content_root),
                        origin: ManifestOrigin::Git {
                            url: url.clone(),
                            selector: selector.clone(),
                            path: path.clone(),
                            resolved_revision: source.commit,
                        },
                        reached_from: Some(declaring),
                    },
                    file,
                })
            }
            SourceReference::Gist {
                id,
                revision,
                selector,
            } => {
                let GistArtifactSelector::File { path: file } = selector else {
                    unreachable!("a manifest reference never selects a Gist root");
                };
                let source = session
                    .resolve_gist(id, revision)
                    .map_err(|d| wrap(resolving_extends(d)))?;
                let what = format!("`extends` manifest `{file}` in gist `{}`", id.as_str());
                let (file_abs, content_root) =
                    locate_remote_file(&source.content_root, file, &what).map_err(wrap)?;
                Ok(Located {
                    what,
                    layer: LoadedLayer {
                        label: format!(
                            "`{file}` in gist `{}` (revision `{}`)",
                            id.as_str(),
                            revision.as_str()
                        ),
                        local_base: parent_dir(&file_abs),
                        identity: ManifestIdentity {
                            content: ContentSource::Gist(id.as_str().to_owned()),
                            revision: Some(revision.as_str().to_owned()),
                            path: path_in(&content_root, &file_abs),
                        },
                        content_root: Some(content_root),
                        origin: ManifestOrigin::Gist {
                            id: id.as_str().to_owned(),
                            revision: revision.as_str().to_owned(),
                            file: file.clone(),
                        },
                        reached_from: Some(declaring),
                    },
                    file: file_abs,
                })
            }
        }
    }
}

/// Rejects one manifest file inherited at two revisions, unless one of the two manifests inherits the other.
///
/// Each revision would add its own copy of what the file declares, and instruction documents would repeat without any other error.
fn reject_mixed_revisions(
    chain: &ManifestChain,
    resolved: &[ResolvedLayer],
) -> Result<(), Vec<Diagnostic>> {
    let mut diags = Vec::new();
    for (position, later) in resolved.iter().enumerate() {
        let later_id = later.layer.id;
        for earlier in &resolved[..position] {
            let earlier_id = earlier.layer.id;
            // Two layers never share an identity, so the same file always means different revisions. An earlier layer cannot inherit a later one.
            if !chain.layer(earlier_id).same_file(chain.layer(later_id))
                || later.bases.contains(&earlier_id)
            {
                continue;
            }
            let reached = |id| {
                format!(
                    "{} at revision `{}`",
                    chain.path_text(id),
                    chain
                        .layer(id)
                        .identity
                        .revision
                        .as_deref()
                        .unwrap_or_default()
                )
            };
            diags.push(Diagnostic::new(
                DiagnosticCode::ManifestShape,
                format!(
                    "`extends` reaches one manifest at two revisions: {}, and {}; make both paths use the same revision",
                    reached(earlier_id),
                    reached(later_id)
                ),
            ));
        }
    }
    if diags.is_empty() { Ok(()) } else { Err(diags) }
}

/// Marks a transport failure as the `extends` source's, so it is never read as an artifact source failure.
fn resolving_extends(diag: Diagnostic) -> Diagnostic {
    Diagnostic::new(
        diag.code,
        format!("failed to resolve the `extends` manifest: {}", diag.message),
    )
}

/// In frozen mode, refuses a mutable `extends.git` selector the lock file does not record.
///
/// A nested `extends` is only discovered by reading its parent, so frozen mode cannot list every missing entry up front; it fails at the first one, naming the chain that reached it, and always before any target, provenance, or lock write.
fn require_locked(
    session: &mut Session,
    url: &str,
    selector: &GitSelector,
) -> Result<(), Diagnostic> {
    if session.lock_mode != LockMode::Frozen || matches!(selector, GitSelector::Revision(_)) {
        return Ok(());
    }
    let lock_path = session.lock_path.display().to_string();
    let lock = session.lock()?;
    if !lock.exists {
        return Err(Diagnostic::new(
            DiagnosticCode::LockOutOfDate,
            format!(
                "cannot materialize with --frozen: {lock_path} not found; run `enozunu summon` to create it"
            ),
        ));
    }
    if lock
        .locked
        .contains_key(&(url.to_owned(), selector.clone()))
    {
        return Ok(());
    }
    Err(Diagnostic::new(
        DiagnosticCode::LockOutOfDate,
        format!(
            "cannot materialize with --frozen: `extends` source `{url}` ({}) has no entry in {lock_path}; run `enozunu summon` to lock it",
            describe_selector(selector)
        ),
    ))
}

fn describe_selector(selector: &GitSelector) -> String {
    match selector {
        GitSelector::Branch(branch) => format!("branch `{branch}`"),
        GitSelector::Tag(tag) => format!("tag `{tag}`"),
        GitSelector::Revision(revision) => format!("revision `{}`", revision.as_str()),
    }
}

/// Locates a manifest file inside a resolved remote content tree.
///
/// The file must exist, must not itself be a symlink, and must stay inside the content root after canonicalization, so a link inside the remote content cannot point the manifest elsewhere. Returns the canonical file and the canonical content root.
fn locate_remote_file(
    content_root: &Path,
    path: &str,
    what: &str,
) -> Result<(PathBuf, PathBuf), Diagnostic> {
    let root = content_root.canonicalize().map_err(|e| {
        Diagnostic::new(
            DiagnosticCode::Io,
            format!("failed to resolve the content root of {what}: {e}"),
        )
    })?;
    let abs = root.join(path);
    match abs.symlink_metadata() {
        Ok(metadata) if metadata.is_symlink() => {
            return Err(Diagnostic::new(
                DiagnosticCode::UnsafePath,
                format!("{what} is a symlink; symlinked manifests are not read"),
            ));
        }
        Ok(_) => {}
        Err(_) => {
            return Err(Diagnostic::new(
                DiagnosticCode::SourcePathNotFound,
                format!("{what} does not exist in the resolved source"),
            ));
        }
    }
    let canon = abs.canonicalize().map_err(|e| {
        Diagnostic::new(DiagnosticCode::Io, format!("failed to resolve {what}: {e}"))
    })?;
    if !canon.starts_with(&root) {
        return Err(Diagnostic::new(
            DiagnosticCode::UnsafePath,
            format!("{what} escapes the resolved source"),
        ));
    }
    Ok((canon, root))
}

/// Locates an `extends.local` manifest, relative to the declaring manifest's directory.
///
/// The local source policy applies: the path itself must not be a symlink, and a manifest declared inside a Git or Gist source must stay inside that source's content root.
fn locate_local(
    path: &str,
    declaring: &LoadedLayer,
    declaring_id: LayerId,
) -> Result<Located, Diagnostic> {
    let abs = declaring.local_base.join(path);
    match abs.symlink_metadata() {
        Ok(metadata) if metadata.is_symlink() => {
            return Err(Diagnostic::new(
                DiagnosticCode::UnsafePath,
                format!(
                    "`extends` local manifest `{path}` is a symlink; symlinked manifests are not read"
                ),
            ));
        }
        Ok(_) => {}
        Err(_) => {
            return Err(Diagnostic::new(
                DiagnosticCode::SourcePathNotFound,
                format!(
                    "`extends` local manifest `{path}` does not exist (resolved from the declaring manifest's directory)"
                ),
            ));
        }
    }
    let canon = abs.canonicalize().map_err(|e| {
        Diagnostic::new(
            DiagnosticCode::Io,
            format!("failed to resolve `extends` local manifest `{path}`: {e}"),
        )
    })?;
    if let Some(root) = &declaring.content_root
        && !canon.starts_with(root)
    {
        return Err(Diagnostic::new(
            DiagnosticCode::UnsafePath,
            format!(
                "`extends` local manifest `{path}` escapes the content of the source that provides the declaring manifest"
            ),
        ));
    }
    Ok(Located {
        file: canon.clone(),
        what: format!("`extends` local manifest `{path}`"),
        layer: LoadedLayer {
            origin: ManifestOrigin::Local {
                path: path.to_owned(),
                resolved_path: canon.clone(),
            },
            label: format!("`{}`", canon.display()),
            local_base: parent_dir(&canon),
            content_root: declaring.content_root.clone(),
            identity: ManifestIdentity {
                path: match &declaring.content_root {
                    Some(root) => path_in(root, &canon),
                    None => canon,
                },
                ..declaring.identity.clone()
            },
            reached_from: Some(declaring_id),
        },
    })
}

/// Reads a resolved manifest file: it must be a regular file holding UTF-8 text.
fn read_manifest_file(canon: &Path, what: &str) -> Result<String, Diagnostic> {
    if !canon.is_file() {
        return Err(Diagnostic::new(
            DiagnosticCode::ArtifactShape,
            format!("{what} is not a regular file"),
        ));
    }
    let bytes = std::fs::read(canon)
        .map_err(|e| Diagnostic::new(DiagnosticCode::Io, format!("failed to read {what}: {e}")))?;
    String::from_utf8(bytes).map_err(|e| {
        Diagnostic::new(
            DiagnosticCode::ArtifactShape,
            format!(
                "{what} is not valid UTF-8 (valid up to byte {})",
                e.utf8_error().valid_up_to()
            ),
        )
    })
}

fn path_in(content_root: &Path, file: &Path) -> PathBuf {
    file.strip_prefix(content_root)
        .expect("a fetched manifest is inside its content root")
        .to_path_buf()
}

fn parent_dir(file: &Path) -> PathBuf {
    file.parent()
        .expect("a canonical file path has a parent directory")
        .to_path_buf()
}
