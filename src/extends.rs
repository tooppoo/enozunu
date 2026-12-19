//! Resolves a manifest's `extends` chain and composes the effective manifest.
//!
//! The manifest module parses each manifest as a layer and composes layers, but never touches the filesystem or the network. This module owns that side: it fetches each inherited manifest through the same source resolution the provider sources use, keeps the origin of every layer for diagnostics, `local` path resolution, and provenance, and rejects cycles and over-deep chains.
//! See docs/design/adr/20261219T060100Z_manifest-inheritance-with-extends.md for the inheritance contract.

use std::path::{Path, PathBuf};

use crate::diagnostics::{Diagnostic, DiagnosticCode};
use crate::git::GitSelector;
use crate::manifest::{
    self, GistArtifactSelector, LayerId, Manifest, ManifestLayer, RootManifest, SourceReference,
};
use crate::provenance::{ProvenanceGitSelector, ProvenanceSource};
use crate::{LockMode, Session};

/// The most `extends` edges a chain may have, counted from the root manifest.
pub const MAX_EXTENDS_EDGES: usize = 32;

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

/// One manifest of a resolved chain.
#[derive(Debug, Clone)]
pub struct LoadedLayer {
    pub origin: ManifestOrigin,
    /// How diagnostics name this manifest, without the leading "manifest".
    label: String,
    /// Directory every `local.path` declared in this manifest resolves from.
    pub local_base: PathBuf,
    /// For a manifest read from inside a Git or Gist source, the canonical content root that its `local` references must stay inside.
    pub content_root: Option<PathBuf>,
}

impl LoadedLayer {
    /// The manifest's name in diagnostics, such as ``manifest `enozunu.kdl` ``.
    pub fn display(&self) -> String {
        format!("manifest {}", self.label)
    }
}

/// The resolved manifests of one run, indexed by `LayerId` (the root manifest first).
#[derive(Debug)]
pub struct ManifestChain {
    layers: Vec<LoadedLayer>,
}

impl ManifestChain {
    pub fn layer(&self, id: LayerId) -> &LoadedLayer {
        &self.layers[id.depth()]
    }

    /// Whether the root manifest extends another manifest; a standalone manifest is a chain of one.
    pub fn uses_extends(&self) -> bool {
        self.layers.len() > 1
    }

    /// The chain from the deepest base to the root manifest, which is composition order.
    pub fn deepest_first(&self) -> impl Iterator<Item = &LoadedLayer> {
        self.layers.iter().rev()
    }
}

/// What makes two chain members the same manifest, for cycle detection.
#[derive(Debug, PartialEq, Eq)]
enum ManifestIdentity {
    Local(PathBuf),
    /// URL identity is the raw declared string, exactly as Git source resolution keys it; no URL normalization is introduced for manifests.
    Git {
        url: String,
        revision: String,
        path: String,
    },
    Gist {
        id: String,
        revision: String,
        file: String,
    },
}

/// An inherited manifest fetched from its source, not yet parsed.
struct Fetched {
    text: String,
    layer: LoadedLayer,
    identity: ManifestIdentity,
}

/// Loads the manifest at `manifest_path` and, when it declares `extends`, its whole chain.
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
    };

    let root_layer = match manifest::parse_root(text)? {
        RootManifest::Standalone(manifest) => {
            return Ok((manifest, ManifestChain { layers: vec![root] }));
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
    load_chain(
        root,
        root_layer,
        ManifestIdentity::Local(root_canon),
        session,
    )
}

fn load_chain(
    root: LoadedLayer,
    root_layer: ManifestLayer,
    root_identity: ManifestIdentity,
    session: &mut Session,
) -> Result<(Manifest, ManifestChain), Vec<Diagnostic>> {
    let mut loaded = vec![root];
    let mut identities = vec![root_identity];
    let mut layers = vec![root_layer];

    while let Some(reference) = layers.last().and_then(|l| l.extends.clone()) {
        let declaring = layers.last().expect("the chain is never empty").id;
        if declaring.depth() == MAX_EXTENDS_EDGES {
            return Err(vec![in_chain(
                Diagnostic::new(
                    DiagnosticCode::ManifestShape,
                    format!("the `extends` chain exceeds the maximum of {MAX_EXTENDS_EDGES} edges"),
                ),
                &loaded,
            )]);
        }

        let fetched = fetch(reference.source(), &loaded, session)?;

        if identities.contains(&fetched.identity) {
            loaded.push(fetched.layer);
            return Err(vec![Diagnostic::new(
                DiagnosticCode::ManifestShape,
                format!("the `extends` chain forms a cycle: {}", chain_text(&loaded)),
            )]);
        }

        let id = declaring.parent();
        loaded.push(fetched.layer);
        let layer = manifest::parse_layer(&fetched.text, id).map_err(|diags| {
            diags
                .into_iter()
                .map(|d| in_chain(d, &loaded))
                .collect::<Vec<_>>()
        })?;
        identities.push(fetched.identity);
        layers.push(layer);
    }

    layers.reverse();
    let manifest = manifest::compose(layers, &|id| loaded[id.depth()].display())?;
    Ok((manifest, ManifestChain { layers: loaded }))
}

/// Fetches the manifest `reference` names, resolving it in the context of the manifest that declares it — the last of `loaded`.
///
/// Errors are prefixed with the declaring manifest and the chain that reached it, except a lock file failure, which concerns the run rather than any manifest.
fn fetch(
    reference: &SourceReference,
    loaded: &[LoadedLayer],
    session: &mut Session,
) -> Result<Fetched, Vec<Diagnostic>> {
    let declaring = loaded.last().expect("the chain is never empty");
    let wrap = |d| vec![in_chain(d, loaded)];
    match reference {
        SourceReference::Local { path } => fetch_local(path, declaring).map_err(wrap),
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
            let (file, content_root, text) =
                fetch_remote_file(&source.content_root, path, &what).map_err(wrap)?;
            Ok(Fetched {
                text,
                layer: LoadedLayer {
                    label: format!("`{path}` in git `{url}` ({})", describe_selector(selector)),
                    local_base: parent_dir(&file),
                    content_root: Some(content_root),
                    origin: ManifestOrigin::Git {
                        url: url.clone(),
                        selector: selector.clone(),
                        path: path.clone(),
                        resolved_revision: source.commit.clone(),
                    },
                },
                identity: ManifestIdentity::Git {
                    url: url.clone(),
                    revision: source.commit,
                    path: path.clone(),
                },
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
            let (file_abs, content_root, text) =
                fetch_remote_file(&source.content_root, file, &what).map_err(wrap)?;
            Ok(Fetched {
                text,
                layer: LoadedLayer {
                    label: format!(
                        "`{file}` in gist `{}` (revision `{}`)",
                        id.as_str(),
                        revision.as_str()
                    ),
                    local_base: parent_dir(&file_abs),
                    content_root: Some(content_root),
                    origin: ManifestOrigin::Gist {
                        id: id.as_str().to_owned(),
                        revision: revision.as_str().to_owned(),
                        file: file.clone(),
                    },
                },
                identity: ManifestIdentity::Gist {
                    id: id.as_str().to_owned(),
                    revision: revision.as_str().to_owned(),
                    file: file.clone(),
                },
            })
        }
    }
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

/// Reads a manifest file inside a resolved remote content tree.
///
/// The file must exist, must not itself be a symlink, and must stay inside the content root after canonicalization, so a link inside the remote content cannot point the manifest elsewhere. Returns the canonical file, the canonical content root, and the text.
fn fetch_remote_file(
    content_root: &Path,
    path: &str,
    what: &str,
) -> Result<(PathBuf, PathBuf, String), Diagnostic> {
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
    let text = read_manifest_file(&canon, what)?;
    Ok((canon, root, text))
}

/// Fetches an `extends.local` manifest, relative to the declaring manifest's directory.
///
/// The local source policy applies: the path itself must not be a symlink, and a manifest declared inside a Git or Gist source must stay inside that source's content root.
fn fetch_local(path: &str, declaring: &LoadedLayer) -> Result<Fetched, Diagnostic> {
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
    let text = read_manifest_file(&canon, &format!("`extends` local manifest `{path}`"))?;
    Ok(Fetched {
        text,
        layer: LoadedLayer {
            origin: ManifestOrigin::Local {
                path: path.to_owned(),
                resolved_path: canon.clone(),
            },
            label: format!("`{}`", canon.display()),
            local_base: parent_dir(&canon),
            content_root: declaring.content_root.clone(),
        },
        identity: ManifestIdentity::Local(canon),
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

fn parent_dir(file: &Path) -> PathBuf {
    file.parent()
        .expect("a canonical file path has a parent directory")
        .to_path_buf()
}

/// Prefixes a diagnostic with the manifest it concerns — the last of `loaded` — and, past the root, the chain that reached it.
fn in_chain(diag: Diagnostic, loaded: &[LoadedLayer]) -> Diagnostic {
    let last = loaded.last().expect("the chain is never empty");
    let context = if loaded.len() == 1 {
        format!("in {}", last.display())
    } else {
        format!(
            "in {} (extends chain: {})",
            last.display(),
            chain_text(loaded)
        )
    };
    Diagnostic::new(diag.code, format!("{context}: {}", diag.message))
}

fn chain_text(loaded: &[LoadedLayer]) -> String {
    loaded
        .iter()
        .map(|l| l.label.as_str())
        .collect::<Vec<_>>()
        .join(" -> ")
}
