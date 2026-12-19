//! Resolves a manifest's `extends` chain and composes the effective manifest.
//!
//! The manifest module parses each manifest as a layer and composes layers, but never touches the filesystem or the network. This module owns that side: it fetches each inherited manifest through the same source resolution the provider sources use, keeps the origin of every layer for diagnostics, `local` path resolution, and provenance, and rejects cycles and over-deep chains.
//! See docs/design/adr/20261219T120000Z_manifest-inheritance-with-extends.md for the inheritance contract.

use std::path::{Path, PathBuf};

use crate::Session;
use crate::diagnostics::{Diagnostic, DiagnosticCode};
use crate::manifest::{self, LayerId, Manifest, ManifestLayer, RootManifest, SourceReference};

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

        let fetched = fetch(reference.source(), &loaded[declaring.depth()], session)
            .map_err(|d| vec![in_chain(d, &loaded)])?;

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

/// Fetches the manifest `reference` names, resolving it in the context of the manifest that declares it.
fn fetch(
    reference: &SourceReference,
    declaring: &LoadedLayer,
    _session: &mut Session,
) -> Result<Fetched, Diagnostic> {
    match reference {
        SourceReference::Local { path } => fetch_local(path, declaring),
        SourceReference::Git { .. } | SourceReference::Gist { .. } => Err(Diagnostic::new(
            DiagnosticCode::UnsupportedSourceReference,
            "`extends` supports only a `local` block in this build",
        )),
    }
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
