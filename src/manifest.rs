//! Parses and validates `enozunu.kdl` into the domain model.
//!
//! This module owns syntax-level and schema-level validation of the human-authored manifest.
//! It does not resolve Git sources or inspect the filesystem; those checks belong to the resolution and materialization layers.

use std::collections::{BTreeMap, BTreeSet};

use kdl::{KdlDocument, KdlNode};

use crate::diagnostics::{Diagnostic, DiagnosticCode, Warning, WarningCode};
use crate::git::{CommitSha, GitSelector};
use crate::skill_override::{self, Operation};

pub const SUPPORTED_CONFIG_VERSION: i128 = 1;

/// A validated Gist identifier: the final path segment of a Gist URL.
///
/// v0 accepts a non-empty lowercase ASCII hexadecimal string with no fixed length. This is a conservative accepted-input contract, not a claim that GitHub guarantees a particular Gist id length or representation.
/// Percent-encoded and otherwise non-canonical forms are rejected because a validated id is interpolated directly into the Gist Git remote URL; Enozunu does not percent-encode arbitrary manifest input to build the remote.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct GistId(String);

impl GistId {
    /// Parses `raw` as a Gist id, returning `None` for any non-canonical form.
    pub fn parse(raw: &str) -> Option<Self> {
        let canonical = !raw.is_empty()
            && raw
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
        canonical.then(|| Self(raw.to_owned()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// A manifest that passed schema validation.
///
/// Reference existence (`use-skills` / `use-agents`) is already checked, so consumers of this type can index provider sources by name without failure handling.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Manifest {
    pub provider: Provider,
    pub consumer: Consumer,
}

impl Manifest {
    /// Reports references that repeat within one generated instruction file, once per repeated reference.
    ///
    /// Repeats are legal and every occurrence is generated, so they are worth a warning, not an error. Only targets that will be generated are checked.
    pub fn warnings(&self) -> Vec<Warning> {
        let mut warnings = Vec::new();
        for (ai, _) in self.consumer.targets() {
            let Some(instruction) = self.provider.instructions.get(ai) else {
                continue;
            };
            let sources = &instruction.sources;
            for (first, source) in sources.iter().enumerate() {
                if sources[..first].iter().any(|s| s.same_reference(source)) {
                    continue;
                }
                let positions: Vec<String> = sources
                    .iter()
                    .enumerate()
                    .filter(|(_, s)| s.same_reference(source))
                    .map(|(index, _)| format!("#{}", index + 1))
                    .collect();
                if let [earlier @ .., last] = positions.as_slice()
                    && !earlier.is_empty()
                {
                    warnings.push(Warning {
                        code: WarningCode::DuplicateInstructionSource,
                        message: format!(
                            "instruction `{}`: sources {} and {last} are the same reference ({}); the document is included more than once",
                            ai.as_str(),
                            earlier.join(", "),
                            source.reference.describe()
                        ),
                    });
                }
            }
        }
        warnings
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Provider {
    pub skills: Vec<SourceDecl>,
    pub agents: Vec<SourceDecl>,
    pub instructions: InstructionsDecl,
}

/// Which manifest of a run declared a value, numbered in the order the manifests are read.
///
/// The root manifest — the one a command was invoked on — is `LayerId::ROOT`. The number identifies a manifest and says nothing about composition order or inheritance, because a layer is numbered when it is parsed, before the manifests it extends are known.
/// A manifest without `extends` is read alone, so every declaration in it is `LayerId::ROOT`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct LayerId(usize);

impl LayerId {
    pub const ROOT: LayerId = LayerId(0);

    pub fn new(index: usize) -> LayerId {
        LayerId(index)
    }

    pub fn index(self) -> usize {
        self.0
    }
}

/// One manifest of a run that uses `extends`, parsed and checked on its own before composition.
///
/// A layer may be a fragment: `provider` and `consumer` are both optional here, because only the composed effective manifest has to be complete. Layer-local rules — KDL syntax, `config-version`, block shape, duplicates inside one manifest, and `use-same-*` references, which resolve within the declaring manifest — are already enforced; cross-layer rules are enforced by `compose`.
/// Where the layer was read from is tracked by the resolution layer, which owns filesystem and network access; this type carries only the `LayerId` its declarations are stamped with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManifestLayer {
    pub id: LayerId,
    /// The manifests this layer directly extends, in declaration order.
    pub extends: Vec<ManifestReference>,
    pub provider: Provider,
    /// `None` when the layer declares no `consumer` block; the effective manifest still needs one from some layer.
    pub consumer: Option<Consumer>,
}

/// A layer together with every manifest it inherits from, directly or through another manifest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedLayer {
    pub layer: ManifestLayer,
    pub bases: BTreeSet<LayerId>,
}

/// Per-target base document sources for generated root instruction files.
///
/// Unlike the shared `skills` / `agents` pools, an instruction source is bound to one target AI, because the artifact itself is target-bound: a root instruction file exists once per target and has no cross-target selection to express. See the root repository instructions ADR (docs/design/adr/20260803T172859Z_generate-root-repository-instructions-from-manifest.md).
/// A declared source without a corresponding `consumer` target is valid and simply stays unused, matching unselected Skill and agent sources.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct InstructionsDecl {
    pub claude: Option<InstructionSources>,
    pub codex: Option<InstructionSources>,
}

impl InstructionsDecl {
    pub fn get(&self, ai: TargetAi) -> Option<&InstructionSources> {
        match ai {
            TargetAi::Claude => self.claude.as_ref(),
            TargetAi::Codex => self.codex.as_ref(),
        }
    }

    fn slot(&mut self, ai: TargetAi) -> &mut Option<InstructionSources> {
        match ai {
            TargetAi::Claude => &mut self.claude,
            TargetAi::Codex => &mut self.codex,
        }
    }
}

/// One target's effective instruction sources, in output order.
///
/// A validated manifest never holds an empty list: a target declaration needs at least one source. The order decides where each document appears in the generated file and says nothing about which instruction wins.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstructionSources {
    pub sources: Vec<InstructionSource>,
}

/// One base document source and the manifest layer that declared it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstructionSource {
    pub reference: SourceReference,
    pub declared_in: LayerId,
}

impl InstructionSource {
    /// Whether both sources are the same declaration-level reference, judged without reading either document.
    ///
    /// A `local` path means a file relative to its declaring manifest, so equal paths from different layers are different references.
    fn same_reference(&self, other: &InstructionSource) -> bool {
        self.reference == other.reference
            && (!matches!(self.reference, SourceReference::Local { .. })
                || self.declared_in == other.declared_in)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceDecl {
    pub name: String,
    pub reference: SourceReference,
    /// The manifest layer that introduced the declaration, which is also the layer its `local` paths resolve from.
    pub declared_in: LayerId,
}

/// How a Gist source selects its artifact inside the resolved revision.
///
/// The shape difference is a typed selector rather than an optional `file`, so a root-selecting Skill Gist can never carry a stray `file` value into resolution or materialization.
/// The parser guarantees the mapping: only the directory-shaped `provider.skills` + `gist` produces `Root`; every file-shaped kind (`provider.agents`, `provider.instructions`) produces `File`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GistArtifactSelector {
    /// The root of the pinned Gist revision is the artifact (directory-shaped Skill sources).
    Root,
    /// One file inside the pinned Gist revision is the artifact (file-shaped sources).
    File { path: String },
}

/// A tagged source reference: exactly one `git`, `local`, or `gist` block per source declaration.
///
/// v0.0.x accepts only these kinds; shorthand forms are rejected during validation.
/// See docs/guide/manifest.md for the supported source reference policy.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SourceReference {
    /// The commit is selected by `selector` — a sum type rather than parallel optional `branch` / `tag` / `revision` fields — so the invalid states "more than one selector" and "no selector" cannot reach the resolution layer.
    Git {
        url: String,
        selector: GitSelector,
        path: String,
    },
    Local {
        path: String,
    },
    Gist {
        id: GistId,
        revision: CommitSha,
        selector: GistArtifactSelector,
    },
}

impl SourceReference {
    /// Names the declared reference in diagnostics, with every field that identifies it.
    pub fn describe(&self) -> String {
        match self {
            SourceReference::Git {
                url,
                selector,
                path,
            } => {
                let (kind, value) = match selector {
                    GitSelector::Branch(branch) => ("branch", branch.as_str()),
                    GitSelector::Tag(tag) => ("tag", tag.as_str()),
                    GitSelector::Revision(revision) => ("revision", revision.as_str()),
                };
                format!("git `{url}` {kind} `{value}` path `{path}`")
            }
            SourceReference::Local { path } => format!("local `{path}`"),
            SourceReference::Gist {
                id,
                revision,
                selector,
            } => {
                let pinned = format!("gist `{}` revision `{}`", id.as_str(), revision.as_str());
                match selector {
                    GistArtifactSelector::Root => pinned,
                    GistArtifactSelector::File { path } => format!("{pinned} file `{path}`"),
                }
            }
        }
    }
}

/// A source reference read as an Enozunu manifest: the target of an `extends` declaration.
///
/// The newtype adds no source kind and no field: `extends` reuses `SourceReference` together with its parser, resolvers, and lock semantics, and only records that the referenced file is read as a manifest.
/// It is constructed only by the parser through `new`, which refuses a Gist reference that selects the revision root, so a manifest reference is always file-shaped.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManifestReference(SourceReference);

impl ManifestReference {
    fn new(reference: SourceReference) -> Option<Self> {
        match reference {
            SourceReference::Gist {
                selector: GistArtifactSelector::Root,
                ..
            } => None,
            reference => Some(Self(reference)),
        }
    }

    pub fn source(&self) -> &SourceReference {
        &self.0
    }
}

/// The root manifest a command was invoked on, split by whether it extends another manifest.
#[derive(Debug)]
pub enum RootManifest {
    /// A manifest without `extends`, fully validated exactly as before inheritance existed.
    Standalone(Manifest),
    /// The root layer of an `extends` chain, still to be resolved and composed.
    Extends(ManifestLayer),
}

/// A target AI that Enozunu materializes configuration for.
///
/// Target AI is a closed domain type rather than a manifest string carried downstream, so native paths, the provenance `target_ai`, and CLI rendering all derive from the same validated value.
/// The set is closed at parse time: an unrecognized `consumer` block is a diagnostic, never a new `TargetAi`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TargetAi {
    Claude,
    Codex,
}

impl TargetAi {
    pub fn as_str(&self) -> &'static str {
        match self {
            TargetAi::Claude => "claude",
            TargetAi::Codex => "codex",
        }
    }
}

/// One Skill selection of a target consumer, normalized from the `use-skills` surface forms.
///
/// Both the blockless form (`use-skills "a" "b"`) and the block form with `when` annotations planned by issue #38 normalize to one `SkillUsage` per Skill name, so downstream planning and rendering never branch on which surface syntax selected the Skill.
/// `whens` is empty for a blockless selection; the block form is not parsed yet, so today every parsed usage has empty `whens`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillUsage {
    pub name: String,
    pub whens: Vec<String>,
}

/// The sources one target AI selects from the shared provider pool.
///
/// The type is target-independent: Claude and Codex select from the same `provider.skills` and `provider.agents`, and the target only changes where each selection materializes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TargetConsumer {
    pub use_skills: Vec<SkillUsage>,
    pub use_agents: Vec<String>,
    pub skill_overrides: BTreeMap<String, Vec<Operation>>,
}

/// The `consumer` block: which target AIs to materialize for.
///
/// A target is `None` when its block is absent, so a Claude-only manifest and a Codex-only manifest are both valid without a placeholder selection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Consumer {
    pub claude: Option<TargetConsumer>,
    pub codex: Option<TargetConsumer>,
}

impl Consumer {
    fn slot(&mut self, ai: TargetAi) -> &mut Option<TargetConsumer> {
        match ai {
            TargetAi::Claude => &mut self.claude,
            TargetAi::Codex => &mut self.codex,
        }
    }

    /// Iterates the declared targets, pairing each with its `TargetAi`, in a fixed order.
    ///
    /// Planning and reference validation walk every target through this one accessor, so neither has to special-case which targets exist.
    pub fn targets(&self) -> impl Iterator<Item = (TargetAi, &TargetConsumer)> {
        [
            (TargetAi::Claude, self.claude.as_ref()),
            (TargetAi::Codex, self.codex.as_ref()),
        ]
        .into_iter()
        .filter_map(|(ai, consumer)| consumer.map(|c| (ai, c)))
    }
}

/// Parses and validates the text of a manifest that stands alone.
///
/// Validation collects evidence rather than failing fast: a single run reports as many user-fixable errors as possible.
/// A standalone manifest is a chain of one layer, so this is `parse_layer` followed by `compose` over that one layer.
/// A manifest that declares `extends` is rejected here: resolving the chain needs the manifest's location and filesystem or network access, so callers load such a manifest from its file through the resolution layer instead.
pub fn parse(text: &str) -> Result<Manifest, Vec<Diagnostic>> {
    match parse_root(text)? {
        RootManifest::Standalone(manifest) => Ok(manifest),
        RootManifest::Extends(_) => Err(vec![Diagnostic::new(
            DiagnosticCode::ManifestShape,
            "manifest declares `extends`, which parsing text alone cannot resolve; load the manifest from its file so its chain can be resolved",
        )]),
    }
}

/// Parses the root manifest of a command.
///
/// A manifest without `extends` is validated completely, with exactly the diagnostics a standalone manifest has always produced. A manifest with `extends` is returned as its root layer once every layer-local rule passes; the rest of the chain is resolved and composed by the caller.
pub fn parse_root(text: &str) -> Result<RootManifest, Vec<Diagnostic>> {
    let mut diags = Vec::new();
    let (layer, extends_declared) = parse_layer_collecting(text, LayerId::ROOT, &mut diags)?;
    // A declared but malformed `extends` still marks the manifest as part of a chain, so it never falls back to the standalone completeness rules (such as requiring `consumer`) that would only add misleading errors.
    if extends_declared {
        return if diags.is_empty() {
            Ok(RootManifest::Extends(layer))
        } else {
            Err(diags)
        };
    }
    let manifest = compose_collecting(
        vec![ResolvedLayer {
            layer,
            bases: BTreeSet::new(),
        }],
        &|_| unreachable!("a single-layer composition names no layer"),
        &mut diags,
    );
    if diags.is_empty() {
        Ok(RootManifest::Standalone(manifest))
    } else {
        Err(diags)
    }
}

/// Parses one manifest of an `extends` chain as a layer, stamping its declarations with `id`.
///
/// Only layer-local rules apply here; a fragment without `provider` or `consumer` is accepted.
pub fn parse_layer(text: &str, id: LayerId) -> Result<ManifestLayer, Vec<Diagnostic>> {
    let mut diags = Vec::new();
    let (layer, _) = parse_layer_collecting(text, id, &mut diags)?;
    if diags.is_empty() {
        Ok(layer)
    } else {
        Err(diags)
    }
}

/// Parses a layer, appending every layer-local error to `diags`.
///
/// Returns `Err` only when no layer can be built at all (invalid KDL or a wrong root node); otherwise the best-effort layer is returned alongside the collected errors, so a standalone parse can still report reference errors in the same run.
/// The flag reports whether an `extends` node is present at all, even one that failed to parse.
fn parse_layer_collecting(
    text: &str,
    id: LayerId,
    diags: &mut Vec<Diagnostic>,
) -> Result<(ManifestLayer, bool), Vec<Diagnostic>> {
    let doc: KdlDocument = text.parse().map_err(|e: kdl::KdlError| {
        vec![Diagnostic::new(
            DiagnosticCode::ManifestSyntax,
            format!("manifest is not valid KDL: {e}"),
        )]
    })?;

    let root = match single_node(&doc, "enozunu") {
        Ok(node) => node,
        Err(d) => return Err(vec![d]),
    };

    check_config_version(root, diags);
    reject_override(root, &mut Vec::new(), diags);

    let children = root.children();
    let extends_declared =
        children.is_some_and(|c| c.nodes().iter().any(|n| n.name().value() == "extends"));
    let extends = parse_extends(children, diags);
    // Repeated provider blocks were historically ignored after the first.
    // Instruction declarations must never disappear or bypass duplicate checks.
    if let Some(children) = children {
        let providers: Vec<_> = children
            .nodes()
            .iter()
            .filter(|node| node.name().value() == "provider")
            .collect();
        if providers.len() > 1
            && providers.iter().any(|provider| {
                provider
                    .children()
                    .is_some_and(|blocks| blocks.get("instructions").is_some())
            })
        {
            diags.push(Diagnostic::new(
                DiagnosticCode::ManifestShape,
                "multiple provider blocks with instruction declarations",
            ));
        }
    }
    let provider = children
        .and_then(|c| c.get("provider"))
        .map(|n| parse_provider(n, id, diags));
    let consumer = children
        .and_then(|c| c.get("consumer"))
        .map(|n| parse_consumer(n, diags));

    // Historically repeated consumer blocks were ignored after the first.
    // An override in any such block must not silently disappear.
    if let Some(children) = children {
        let consumers: Vec<_> = children
            .nodes()
            .iter()
            .filter(|node| node.name().value() == "consumer")
            .collect();
        if consumers.len() > 1
            && consumers.iter().any(|consumer| {
                consumer.children().is_some_and(|targets| {
                    targets.nodes().iter().any(|target| {
                        target
                            .children()
                            .is_some_and(|nodes| nodes.get("override-skill").is_some())
                    })
                })
            })
        {
            diags.push(Diagnostic::new(
                DiagnosticCode::ManifestShape,
                "multiple consumer blocks with skill overrides",
            ));
        }
    }

    if let Some(children) = children {
        for node in children.nodes() {
            let name = node.name().value();
            if name != "provider" && name != "consumer" && name != "extends" {
                diags.push(Diagnostic::new(
                    DiagnosticCode::ManifestShape,
                    format!("unknown block `{name}` under `enozunu`"),
                ));
            }
        }
    }

    Ok((
        ManifestLayer {
            id,
            extends,
            provider: provider.unwrap_or_default(),
            consumer,
        },
        extends_declared,
    ))
}

/// Rejects the `override` property, which 0.9.0 accepted on instruction targets, on every node: most node parsers ignore properties, so a leftover one would silently change what the manifest generates.
fn reject_override<'a>(node: &'a KdlNode, path: &mut Vec<&'a str>, diags: &mut Vec<Diagnostic>) {
    path.push(node.name().value());
    if node.get("override").is_some() {
        diags.push(Diagnostic::new(
            DiagnosticCode::ManifestShape,
            format!(
                "`override` is not supported, but is set on `{}`; a declaration only adds to what the manifest inherits, so to use different instructions, extend a manifest that does not declare them, splitting the inherited one if necessary",
                path.join(".")
            ),
        ));
    }
    if let Some(children) = node.children() {
        for child in children.nodes() {
            reject_override(child, path, diags);
        }
    }
    path.pop();
}

/// Parses the root-level `extends` declaration: at most one per manifest, with no argument or property and one or more distinct `git` / `local` / `gist` blocks.
///
/// Each block is parsed by the shared source reference parser as a file-shaped reference, so `extends` accepts exactly the provider source contracts — `url` + one selector + `path`, `path`, or `id` + `revision` + `file` — and nothing manifest-specific.
fn parse_extends(
    children: Option<&KdlDocument>,
    diags: &mut Vec<Diagnostic>,
) -> Vec<ManifestReference> {
    let nodes: Vec<_> = children
        .map(|c| {
            c.nodes()
                .iter()
                .filter(|n| n.name().value() == "extends")
                .collect()
        })
        .unwrap_or_default();
    let node = match nodes.as_slice() {
        [] => return Vec::new(),
        [node] => node,
        _ => {
            diags.push(Diagnostic::new(
                DiagnosticCode::ManifestShape,
                format!(
                    "`extends` is declared {} times; list every manifest to extend inside one `extends` block",
                    nodes.len()
                ),
            ));
            return Vec::new();
        }
    };
    if !node.entries().is_empty() {
        diags.push(Diagnostic::new(
            DiagnosticCode::ManifestShape,
            "`extends` takes no argument or property; declare `git`, `local`, or `gist` blocks inside it",
        ));
        return Vec::new();
    }
    let blocks = node.children().map(|c| c.nodes()).unwrap_or_default();
    if blocks.is_empty() {
        diags.push(Diagnostic::new(
            DiagnosticCode::ManifestShape,
            "`extends` must contain at least one source reference block (`git`, `local`, or `gist`)",
        ));
    }
    let mut references: Vec<ManifestReference> = Vec::new();
    for (index, block) in blocks.iter().enumerate() {
        let label = if blocks.len() > 1 {
            format!("`extends` (node #{})", index + 1)
        } else {
            "`extends`".to_owned()
        };
        let Some(reference) = parse_source_block(block, ReferenceShape::File, &label, diags) else {
            continue;
        };
        let reference = ManifestReference::new(reference)
            .expect("a file-shaped reference never selects a Gist root");
        if references.contains(&reference) {
            diags.push(Diagnostic::new(
                DiagnosticCode::ManifestShape,
                format!(
                    "{label} repeats {}; list each manifest once",
                    reference.source().describe()
                ),
            ));
        } else {
            references.push(reference);
        }
    }
    references
}

/// Composes manifest layers into the effective manifest. Every layer comes after all of its bases, and the root manifest comes last.
///
/// Composition is additive.
/// Skill and agent references are validated per layer against what that layer and its bases declare, never against the final composition, so a manifest can never depend on one that extends it or on one merely listed beside it.
/// A `when` rule names no provider; it only needs some instruction source to be generated with, so that is checked on the final composition.
/// `describe` names a layer in diagnostics; it is only consulted for more than one layer.
pub fn compose(
    layers: Vec<ResolvedLayer>,
    describe: &dyn Fn(LayerId) -> String,
) -> Result<Manifest, Vec<Diagnostic>> {
    let mut diags = Vec::new();
    let manifest = compose_collecting(layers, describe, &mut diags);
    if diags.is_empty() {
        Ok(manifest)
    } else {
        Err(diags)
    }
}

fn compose_collecting(
    layers: Vec<ResolvedLayer>,
    describe: &dyn Fn(LayerId) -> String,
    diags: &mut Vec<Diagnostic>,
) -> Manifest {
    // A standalone manifest reports exactly as before inheritance existed: no layer prefix and no inheritance wording.
    let chain = layers.len() > 1;
    let mut provider = Provider::default();
    let mut consumer = Consumer {
        claude: None,
        codex: None,
    };
    let mut consumer_declared = false;
    let mut claims = Claims::default();
    // Each target a layer declares `when` rules for, with the layer's diagnostic prefix.
    let mut when_rules: Vec<(TargetAi, String)> = Vec::new();

    for ResolvedLayer { layer, bases } in layers {
        let scope = LayerScope {
            id: layer.id,
            bases,
            describe,
            prefix: if chain {
                format!("in {}: ", describe(layer.id))
            } else {
                String::new()
            },
            chain,
        };
        merge_provider(&mut provider, layer.provider, &scope, diags);
        let Some(layer_consumer) = layer.consumer else {
            continue;
        };
        consumer_declared = true;
        for (ai, target) in [
            (TargetAi::Claude, layer_consumer.claude),
            (TargetAi::Codex, layer_consumer.codex),
        ] {
            let Some(target) = target else {
                continue;
            };
            validate_target_layer(&provider, ai, &target, &claims, &scope, diags);
            if target.use_skills.iter().any(|u| !u.whens.is_empty()) {
                when_rules.push((ai, scope.prefix.clone()));
            }
            claims.record(ai, &target, layer.id);
            merge_target(consumer.slot(ai), target);
        }
    }

    // A `when` rule only exists in the generated instruction file, so annotating a selection without any base document source for the target would accept syntax the pipeline then ignores.
    for (ai, prefix) in when_rules {
        if provider.instructions.get(ai).is_some() {
            continue;
        }
        let target = ai.as_str();
        let undeclared = if chain {
            format!("no manifest in the `extends` chain declares `provider.instructions.{target}`")
        } else {
            format!("`provider.instructions.{target}` is not declared")
        };
        diags.push(Diagnostic::new(
            DiagnosticCode::ManifestShape,
            format!("{prefix}`consumer.{target}` declares `when` usage rules, but {undeclared}"),
        ));
    }

    if !consumer_declared {
        diags.push(Diagnostic::new(
            DiagnosticCode::ManifestShape,
            if chain {
                "no manifest in the `extends` chain declares a `consumer` block; the effective manifest must declare one"
            } else {
                "manifest must declare a `consumer` block"
            },
        ));
    }

    Manifest { provider, consumer }
}

/// The layer being composed: what it may refer to, and how its diagnostics are worded.
struct LayerScope<'a> {
    id: LayerId,
    bases: BTreeSet<LayerId>,
    describe: &'a dyn Fn(LayerId) -> String,
    /// Names the layer when several are composed; empty for a standalone manifest.
    prefix: String,
    chain: bool,
}

impl LayerScope<'_> {
    /// Whether a reference in this layer may resolve to a declaration in `declaring`.
    fn sees(&self, declaring: LayerId) -> bool {
        declaring == self.id || self.bases.contains(&declaring)
    }
}

/// What the layers composed so far claim per target, with the layer that claims it.
///
/// The composed `TargetConsumer` does not keep this: once merged, a selection no longer says whether the layer being checked inherits it or only sits beside its manifest.
#[derive(Default)]
struct Claims {
    /// (target, `skill` or `agent`, name, layer)
    selections: Vec<(TargetAi, &'static str, String, LayerId)>,
    /// (target, Skill name, frontmatter key, layer)
    overrides: Vec<(TargetAi, String, String, LayerId)>,
}

impl Claims {
    fn record(&mut self, ai: TargetAi, target: &TargetConsumer, id: LayerId) {
        let skills = target.use_skills.iter().map(|u| ("skill", &u.name));
        let agents = target.use_agents.iter().map(|a| ("agent", a));
        self.selections.extend(
            skills
                .chain(agents)
                .map(|(kind, name)| (ai, kind, name.clone(), id)),
        );
        for (name, operations) in &target.skill_overrides {
            self.overrides.extend(
                operations
                    .iter()
                    .map(|operation| (ai, name.clone(), operation.key.clone(), id)),
            );
        }
    }

    /// The first base of `scope`'s layer that selects `name` for `ai`.
    fn selected_by_base(
        &self,
        scope: &LayerScope,
        ai: TargetAi,
        kind: &str,
        name: &str,
    ) -> Option<LayerId> {
        self.selections
            .iter()
            .find(|(a, k, n, by)| *a == ai && *k == kind && n == name && scope.bases.contains(by))
            .map(|(.., by)| *by)
    }

    /// The first layer, inherited or not, that overrides `key` of the Skill `name` for `ai`.
    fn overridden_by(&self, ai: TargetAi, name: &str, key: &str) -> Option<LayerId> {
        self.overrides
            .iter()
            .find(|(a, n, k, _)| *a == ai && n == name && k == key)
            .map(|(.., by)| *by)
    }
}

/// Adds one layer's provider declarations to the composition of the layers before it.
///
/// A Skill or agent name identifies one source, so declaring it again is an error. An instruction target identifies an ordered list, so declaring it again appends to the list so far.
fn merge_provider(
    provider: &mut Provider,
    layer: Provider,
    scope: &LayerScope,
    diags: &mut Vec<Diagnostic>,
) {
    for (kind, pool, decls) in [
        ("skill", &mut provider.skills, layer.skills),
        ("agent", &mut provider.agents, layer.agents),
    ] {
        for decl in decls {
            // Duplicates inside one layer never reach here (the layer parser rejects them), so a hit is always a redeclaration across layers.
            if let Some(existing) = pool.iter().find(|d| d.name == decl.name) {
                diags.push(redeclared(
                    &format!("{kind} source `{}`", decl.name),
                    existing.declared_in,
                    scope,
                ));
            }
            // Kept even when rejected, so this layer's own references to it are not reported as undeclared too.
            pool.push(decl);
        }
    }
    let mut layer_instructions = layer.instructions;
    for ai in [TargetAi::Claude, TargetAi::Codex] {
        let Some(declared) = layer_instructions.slot(ai).take() else {
            continue;
        };
        match provider.instructions.slot(ai) {
            Some(earlier) => earlier.sources.extend(declared.sources),
            slot => *slot = Some(declared),
        }
    }
}

fn redeclared(what: &str, earlier: LayerId, scope: &LayerScope) -> Diagnostic {
    let reason = if scope.bases.contains(&earlier) {
        "`extends` composes additively, so an inherited declaration cannot be redeclared or overridden"
    } else {
        "neither extends the other, so declare it once in a manifest that both extend"
    };
    Diagnostic::new(
        DiagnosticCode::DuplicateSourceName,
        format!(
            "{what} is declared in both {} and {}; {reason}",
            (scope.describe)(earlier),
            (scope.describe)(scope.id)
        ),
    )
}

/// Validates one layer's selections for one target against what the layer and its bases declare.
///
/// `claims` holds the layers composed before this one. For a standalone manifest it is empty, and the checks reduce to the single-manifest reference rules.
fn validate_target_layer(
    provider: &Provider,
    ai: TargetAi,
    layer: &TargetConsumer,
    claims: &Claims,
    scope: &LayerScope,
    diags: &mut Vec<Diagnostic>,
) {
    let target = ai.as_str();
    let prefix = &scope.prefix;
    let declared_scope = if scope.chain {
        " in this manifest or a manifest it extends"
    } else {
        ""
    };
    let declared = |pool: &[SourceDecl], name: &str| {
        pool.iter()
            .any(|d| d.name == name && scope.sees(d.declared_in))
    };

    let mut repeated = BTreeSet::new();
    for usage in &layer.use_skills {
        let name = &usage.name;
        if !declared(&provider.skills, name) {
            diags.push(Diagnostic::new(
                DiagnosticCode::UnknownSourceReference,
                format!(
                    "{prefix}`consumer.{target}` `use-skills` references `{name}`, which is not declared under `provider.skills`{declared_scope}"
                ),
            ));
        } else if let Some(base) = claims.selected_by_base(scope, ai, "skill", name)
            && repeated.insert(name)
        {
            diags.push(repeated_selection(scope, target, "skill", name, base));
        }
    }
    for (name, operations) in &layer.skill_overrides {
        if !layer.use_skills.iter().any(|usage| &usage.name == name)
            && claims.selected_by_base(scope, ai, "skill", name).is_none()
        {
            let operations = operations
                .iter()
                .map(Operation::describe)
                .collect::<Vec<_>>()
                .join(", ");
            diags.push(Diagnostic::new(DiagnosticCode::ManifestShape,
                format!("{prefix}consumer.{target}: skill `{name}` SKILL.md ({operations}) is not selected by this consumer")));
            continue;
        }
        for operation in operations {
            if let Some(earlier) = claims.overridden_by(ai, name, &operation.key) {
                let earlier = if scope.bases.contains(&earlier) {
                    "a manifest it extends".to_owned()
                } else {
                    (scope.describe)(earlier)
                };
                diags.push(Diagnostic::new(DiagnosticCode::ManifestShape,
                    format!("{prefix}consumer.{target}: skill `{name}` SKILL.md {} conflicts with an operation on the same key in {earlier}", operation.describe())));
            }
        }
    }
    let mut repeated = BTreeSet::new();
    for name in &layer.use_agents {
        if !declared(&provider.agents, name) {
            diags.push(Diagnostic::new(
                DiagnosticCode::UnknownSourceReference,
                format!(
                    "{prefix}`consumer.{target}` `use-agents` references `{name}`, which is not declared under `provider.agents`{declared_scope}"
                ),
            ));
        } else if let Some(base) = claims.selected_by_base(scope, ai, "agent", name)
            && repeated.insert(name)
        {
            diags.push(repeated_selection(scope, target, "agent", name, base));
        }
    }
}

/// A layer selecting what a base already selects: inside one manifest a repeat is a valid no-op (issue #60), but a derived manifest can see the inherited selection, so composition rejects it — with or without `when`. Manifests that do not inherit from each other cannot, so both may select it (issue #106).
fn repeated_selection(
    scope: &LayerScope,
    target: &str,
    kind: &str,
    name: &str,
    base: LayerId,
) -> Diagnostic {
    let prefix = &scope.prefix;
    let base = (scope.describe)(base);
    Diagnostic::new(
        DiagnosticCode::ManifestShape,
        format!(
            "{prefix}`consumer.{target}` selects {kind} `{name}`, which {base}, a manifest it extends, already selects for `{target}`; `extends` composes additively, so a selection cannot be repeated across manifests"
        ),
    )
}

/// Appends one layer's target selections after the earlier layers', preserving order and every `when`.
fn merge_target(slot: &mut Option<TargetConsumer>, layer: TargetConsumer) {
    match slot {
        None => *slot = Some(layer),
        Some(composed) => {
            composed.use_skills.extend(layer.use_skills);
            composed.use_agents.extend(layer.use_agents);
            for (name, operations) in layer.skill_overrides {
                composed
                    .skill_overrides
                    .entry(name)
                    .or_default()
                    .extend(operations);
            }
        }
    }
}

fn single_node<'a>(doc: &'a KdlDocument, name: &str) -> Result<&'a KdlNode, Diagnostic> {
    let nodes: Vec<_> = doc.nodes().iter().collect();
    match nodes.as_slice() {
        [node] if node.name().value() == name => Ok(node),
        _ => Err(Diagnostic::new(
            DiagnosticCode::ManifestShape,
            format!("manifest must have exactly one root node named `{name}`"),
        )),
    }
}

fn check_config_version(root: &KdlNode, diags: &mut Vec<Diagnostic>) {
    match root.get("config-version").and_then(|v| v.as_integer()) {
        Some(SUPPORTED_CONFIG_VERSION) => {}
        Some(other) => diags.push(Diagnostic::new(
            DiagnosticCode::UnsupportedConfigVersion,
            format!("config-version {other} is not supported; this build supports config-version={SUPPORTED_CONFIG_VERSION}"),
        )),
        None => diags.push(Diagnostic::new(
            DiagnosticCode::ManifestShape,
            format!("root node must declare config-version={SUPPORTED_CONFIG_VERSION}"),
        )),
    }
}

fn parse_provider(node: &KdlNode, layer: LayerId, diags: &mut Vec<Diagnostic>) -> Provider {
    let mut skills = Vec::new();
    let mut agents = Vec::new();
    let mut instructions = None;

    if let Some(children) = node.children() {
        for child in children.nodes() {
            match child.name().value() {
                "skills" => skills = parse_source_decls(child, "skill", layer, diags),
                "agents" => agents = parse_source_decls(child, "agent", layer, diags),
                "instructions" => {
                    // A repeated block is a shape error rather than last-wins, so a manifest cannot silently generate from a different base document than the one it appears to declare.
                    if instructions.is_some() {
                        diags.push(Diagnostic::new(
                            DiagnosticCode::ManifestShape,
                            "`provider.instructions` is declared more than once",
                        ));
                    } else {
                        instructions = Some(parse_instructions(child, layer, diags));
                    }
                }
                other => diags.push(Diagnostic::new(
                    DiagnosticCode::ManifestShape,
                    format!("unknown block `{other}` under `provider`"),
                )),
            }
        }
    }

    Provider {
        skills,
        agents,
        instructions: instructions.unwrap_or_default(),
    }
}

/// The parsed-but-unresolved `provider.instructions` block.
///
/// A target whose declaration failed to parse keeps the items that did parse, so a reference to it neither misreports it as undeclared nor repeats an error it already produced.
#[derive(Default)]
struct InstructionsParsed {
    claude: Option<Vec<SequenceItem<SourceReference>>>,
    codex: Option<Vec<SequenceItem<SourceReference>>>,
}

impl InstructionsParsed {
    fn slot(&mut self, ai: TargetAi) -> &mut Option<Vec<SequenceItem<SourceReference>>> {
        match ai {
            TargetAi::Claude => &mut self.claude,
            TargetAi::Codex => &mut self.codex,
        }
    }

    fn get(&self, ai: TargetAi) -> Option<&Vec<SequenceItem<SourceReference>>> {
        match ai {
            TargetAi::Claude => self.claude.as_ref(),
            TargetAi::Codex => self.codex.as_ref(),
        }
    }
}

/// Parses `provider.instructions`: at most one declaration per target AI, each an ordered list of base document sources declared directly or reused from another target with `use-same-instruction`.
///
/// The child node name doubles as the instruction's diagnostic and provenance identity (`instruction `claude``), because an instruction declaration has no user-defined name.
fn parse_instructions(
    node: &KdlNode,
    layer: LayerId,
    diags: &mut Vec<Diagnostic>,
) -> InstructionsDecl {
    let mut parsed = InstructionsParsed::default();

    if first_string_arg(node).is_some() {
        diags.push(Diagnostic::new(
            DiagnosticCode::ManifestShape,
            "`provider.instructions` takes no argument",
        ));
    }

    if let Some(children) = node.children() {
        for child in children.nodes() {
            let target = child.name().value();
            let target_ai = match target {
                "claude" => TargetAi::Claude,
                "codex" => TargetAi::Codex,
                other => {
                    diags.push(Diagnostic::new(
                        DiagnosticCode::UnsupportedConsumer,
                        format!(
                            "`provider.instructions.{other}` is not a supported target AI; supported target AIs are `claude` and `codex`"
                        ),
                    ));
                    continue;
                }
            };
            if first_string_arg(child).is_some() {
                diags.push(Diagnostic::new(
                    DiagnosticCode::ManifestShape,
                    format!("`provider.instructions.{target}` takes no argument"),
                ));
                continue;
            }
            if parsed.get(target_ai).is_some() {
                diags.push(Diagnostic::new(
                    DiagnosticCode::ManifestShape,
                    format!("`provider.instructions.{target}` is declared more than once"),
                ));
                continue;
            }
            for entry in child.entries() {
                // `same-as` and `override` are removed forms with their own diagnostics.
                if !matches!(
                    entry.name().map(|name| name.value()),
                    Some("same-as" | "override")
                ) {
                    diags.push(Diagnostic::new(
                        DiagnosticCode::ManifestShape,
                        format!("`provider.instructions.{target}` takes no argument or property"),
                    ));
                }
            }
            // The removed issue #53 alias form is detected by its `same-as` property and rejected with a migration hint rather than falling through to the normal-declaration shape errors, because released config-version=1 manifests used it (issue #68).
            let items = if child.get("same-as").is_some() {
                diags.push(Diagnostic::new(
                    DiagnosticCode::ManifestShape,
                    format!(
                        "`provider.instructions.{target}` `same-as` is no longer supported; declare `use-same-instruction \"<target>\"` inside the target block instead"
                    ),
                ));
                Vec::new()
            } else {
                parse_instruction_items(child, target_ai, diags)
            };
            // A failed declaration is still recorded, so the target counts as declared for a later reference and duplicate check.
            *parsed.slot(target_ai) = Some(items);
        }
    }

    resolve_instructions(&parsed, layer, diags)
}

/// Parses one instruction target's children into its ordered items, reporting every invalid child.
fn parse_instruction_items(
    node: &KdlNode,
    target_ai: TargetAi,
    diags: &mut Vec<Diagnostic>,
) -> Vec<SequenceItem<SourceReference>> {
    let target = target_ai.as_str();
    let nodes = node.children().map(|c| c.nodes()).unwrap_or_default();
    if nodes.is_empty() {
        diags.push(Diagnostic::new(
            DiagnosticCode::ManifestShape,
            format!(
                "instruction `{target}` must contain at least one source reference block (`git`, `local`, or `gist`) or `use-same-instruction`"
            ),
        ));
    }

    let mut items = Vec::new();
    for (index, child) in nodes.iter().enumerate() {
        // The position counts manifest nodes, which differs from the source position once `use-same-instruction` expands, so the wording keeps the two apart.
        let position = if nodes.len() > 1 {
            format!(" (node #{})", index + 1)
        } else {
            String::new()
        };
        if child.name().value() == "use-same-instruction" {
            items.extend(
                parse_use_same(
                    child,
                    "use-same-instruction",
                    &format!("provider.instructions.{target}"),
                    target_ai,
                    diags,
                )
                .map(SequenceItem::UseSame),
            );
        } else {
            items.extend(
                parse_source_block(
                    child,
                    ReferenceShape::File,
                    &format!("instruction `{target}`{position}"),
                    diags,
                )
                .map(|reference| SequenceItem::Local(vec![reference])),
            );
        }
    }
    items
}

/// Resolves parsed instruction declarations into the domain `InstructionsDecl`.
///
/// `use-same-instruction` expands to the referenced target's effective sources at its own position. It resolves within this layer only, so every resulting source is declared by this layer.
fn resolve_instructions(
    parsed: &InstructionsParsed,
    layer: LayerId,
    diags: &mut Vec<Diagnostic>,
) -> InstructionsDecl {
    let mut resolver = SequenceResolver::new(
        |ai| parsed.get(ai).map(Vec::as_slice),
        "provider.instructions",
        "use-same-instruction",
    );
    let mut sources = |ai| {
        parsed.get(ai)?;
        Some(InstructionSources {
            sources: resolver
                .effective(ai, diags)
                .into_iter()
                .map(|reference| InstructionSource {
                    reference,
                    declared_in: layer,
                })
                .collect(),
        })
    };
    InstructionsDecl {
        claude: sources(TargetAi::Claude),
        codex: sources(TargetAi::Codex),
    }
}

fn parse_source_decls(
    node: &KdlNode,
    kind: &str,
    layer: LayerId,
    diags: &mut Vec<Diagnostic>,
) -> Vec<SourceDecl> {
    let mut decls: Vec<SourceDecl> = Vec::new();

    let Some(children) = node.children() else {
        return decls;
    };

    for child in children.nodes() {
        if child.name().value() != kind {
            diags.push(Diagnostic::new(
                DiagnosticCode::ManifestShape,
                format!(
                    "unknown node `{}` under `provider.{}s`; expected `{kind}`",
                    child.name().value(),
                    kind
                ),
            ));
            continue;
        }

        let Some(name) = first_string_arg(child) else {
            diags.push(Diagnostic::new(
                DiagnosticCode::ManifestShape,
                format!("`{kind}` node must have a string name argument"),
            ));
            continue;
        };

        if let Err(d) = validate_name(&name, kind) {
            diags.push(d);
            continue;
        }

        if decls.iter().any(|d| d.name == name) {
            diags.push(Diagnostic::new(
                DiagnosticCode::DuplicateSourceName,
                format!("{kind} source `{name}` is declared more than once"),
            ));
            continue;
        }

        let shape = if kind == "skill" {
            ReferenceShape::Directory
        } else {
            ReferenceShape::File
        };
        if let Some(reference) =
            parse_source_reference(child, shape, &format!("{kind} `{name}`"), diags)
        {
            decls.push(SourceDecl {
                name,
                reference,
                declared_in: layer,
            });
        }
    }

    decls
}

/// The artifact shape a source reference selects, which decides the Gist field contract.
///
/// One parser serves every reference context; the shape — not the context — is what changes the accepted fields: a directory-shaped reference (`provider.skills`) selects the pinned Gist root, and every file-shaped reference (`provider.agents`, `provider.instructions`, `extends`) selects one `file` inside it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ReferenceShape {
    Directory,
    File,
}

/// Parses one declaration's `git` / `local` / `gist` source reference block.
///
/// `label` names the declaration in diagnostics (``skill `a` ``, ``instruction `claude` ``, `` `extends` ``), so every context reports in its own terms through the same validation.
fn parse_source_reference(
    node: &KdlNode,
    shape: ReferenceShape,
    label: &str,
    diags: &mut Vec<Diagnostic>,
) -> Option<SourceReference> {
    let mut blocks = Vec::new();
    let mut ok = true;

    for child in node.children().map(|c| c.nodes()).unwrap_or_default() {
        if matches!(child.name().value(), "git" | "local" | "gist") {
            blocks.push(child);
        } else {
            // Only reports the unsupported node; it never yields a reference.
            parse_source_block(child, shape, label, diags);
            ok = false;
        }
    }

    let reference = match blocks.as_slice() {
        [] => {
            diags.push(Diagnostic::new(
                DiagnosticCode::ManifestShape,
                format!(
                    "{label} must contain exactly one source reference block (`git`, `local`, or `gist`)"
                ),
            ));
            None
        }
        [block] => parse_source_block(block, shape, label, diags),
        _ => {
            diags.push(Diagnostic::new(
                DiagnosticCode::ManifestShape,
                format!(
                    "{label} declares {} source reference blocks; exactly one is allowed",
                    blocks.len()
                ),
            ));
            None
        }
    };

    if ok { reference } else { None }
}

/// Parses one node as a `git` / `local` / `gist` source reference block, rejecting any other node.
fn parse_source_block(
    block: &KdlNode,
    shape: ReferenceShape,
    label: &str,
    diags: &mut Vec<Diagnostic>,
) -> Option<SourceReference> {
    match block.name().value() {
        "git" => parse_git_reference(block, label, diags),
        "local" => parse_local_reference(block, label, diags),
        "gist" => parse_gist_reference(block, shape, label, diags),
        // `branch` and `path` were top-level fields before source reference blocks existed, so their appearance here most likely means an unmigrated manifest; `revision` and `tag` are grouped with them because they are also `git` block fields.
        other @ ("branch" | "revision" | "tag" | "path" | "url") => {
            diags.push(Diagnostic::new(
                DiagnosticCode::UnsupportedSourceReference,
                format!(
                    "{label} declares `{other}` outside a source reference block; declare it inside a `git` block"
                ),
            ));
            None
        }
        other => {
            diags.push(Diagnostic::new(
                DiagnosticCode::UnsupportedSourceReference,
                format!(
                    "{label} uses unsupported source reference block `{other}`; supported blocks are `git`, `local`, and `gist`"
                ),
            ));
            None
        }
    }
}

fn parse_git_reference(
    node: &KdlNode,
    label: &str,
    diags: &mut Vec<Diagnostic>,
) -> Option<SourceReference> {
    // A positional argument on `git` is the pre-block manifest form (`git "<url>"`), so point at the migration instead of reporting a missing `url`.
    if first_string_arg(node).is_some() {
        diags.push(Diagnostic::new(
            DiagnosticCode::ManifestShape,
            format!("`git` block of {label} takes no argument; declare `url` inside the block"),
        ));
        return None;
    }

    let mut url = None;
    let mut branch = None;
    let mut tag = None;
    let mut revision = None;
    let mut path = None;
    let mut ok = true;

    if let Some(children) = node.children() {
        for field in children.nodes() {
            let field_name = field.name().value();
            let value = first_string_arg(field);
            // A repeated field is a shape error rather than last-value-wins, so a manifest cannot silently resolve a different commit than the one it appears to declare.
            let slot = match field_name {
                "url" => Some(&mut url),
                "branch" => Some(&mut branch),
                "tag" => Some(&mut tag),
                "revision" => Some(&mut revision),
                "path" => Some(&mut path),
                _ => None,
            };
            match (slot, value) {
                (Some(slot), Some(v)) => {
                    if slot.is_some() {
                        diags.push(Diagnostic::new(
                            DiagnosticCode::ManifestShape,
                            format!(
                                "`git` block of {label} declares `{field_name}` more than once"
                            ),
                        ));
                        ok = false;
                    } else {
                        *slot = Some(v);
                    }
                }
                (Some(_), None) => {
                    diags.push(Diagnostic::new(
                        DiagnosticCode::ManifestShape,
                        format!("`{field_name}` of {label} must have a string value"),
                    ));
                    ok = false;
                }
                (None, _) => {
                    diags.push(Diagnostic::new(
                        DiagnosticCode::UnsupportedSourceReference,
                        format!(
                            "`git` block of {label} uses unsupported field `{field_name}`; it accepts url + path + exactly one of branch, tag, revision"
                        ),
                    ));
                    ok = false;
                }
            }
        }
    }

    for (field, value) in [("url", &url), ("path", &path)] {
        if value.is_none() {
            diags.push(Diagnostic::new(
                DiagnosticCode::ManifestShape,
                format!("`git` block of {label} is missing required field `{field}`"),
            ));
            ok = false;
        }
    }

    // Exclusivity is checked over the whole selector set rather than pairwise, so the report names exactly which selectors were declared for any combination of the three.
    let declared_selectors: Vec<&str> = [
        ("branch", branch.is_some()),
        ("tag", tag.is_some()),
        ("revision", revision.is_some()),
    ]
    .into_iter()
    .filter_map(|(field, declared)| declared.then_some(field))
    .collect();

    if declared_selectors.len() != 1 {
        let detail = if declared_selectors.is_empty() {
            "none is declared".to_owned()
        } else {
            let declared = declared_selectors
                .iter()
                .map(|field| format!("`{field}`"))
                .collect::<Vec<_>>()
                .join(", ");
            format!("{declared} are declared")
        };
        diags.push(Diagnostic::new(
            DiagnosticCode::ManifestShape,
            format!(
                "`git` block of {label} must declare exactly one selector out of `branch`, `tag`, and `revision`, but {detail}"
            ),
        ));
        ok = false;
    }

    if !ok {
        return None;
    }

    let url = url.unwrap();
    let path = path.unwrap();

    // Manifest values reach the external git command as arguments.
    // A leading `-` would let git parse a value as an option (for example `--upload-pack=<command>`), so such values are rejected as configuration errors.
    // A validated revision is lowercase hexadecimal, so only `url`, `branch`, and `tag` can carry such a value.
    for (field, value) in [
        ("url", Some(&url)),
        ("branch", branch.as_ref()),
        ("tag", tag.as_ref()),
    ] {
        if value.is_some_and(|v| v.starts_with('-')) {
            diags.push(Diagnostic::new(
                DiagnosticCode::ManifestShape,
                format!(
                    "`{field}` of {label} must not start with `-`; it would be interpreted as a git option"
                ),
            ));
            return None;
        }
    }

    let selector = match (branch, tag, revision) {
        (Some(branch), None, None) => {
            if branch.is_empty() {
                diags.push(Diagnostic::new(
                    DiagnosticCode::ManifestShape,
                    format!("`branch` of {label} must not be empty"),
                ));
                return None;
            }
            GitSelector::Branch(branch)
        }
        (None, Some(tag), None) => {
            if tag.is_empty() {
                diags.push(Diagnostic::new(
                    DiagnosticCode::ManifestShape,
                    format!("`tag` of {label} must not be empty"),
                ));
                return None;
            }
            // The value reaches git inside a `refs/tags/<tag>` refspec, where `:` separates source from destination; a tag carrying one would fetch a different ref than the manifest declares.
            if tag.contains(':') {
                diags.push(Diagnostic::new(
                    DiagnosticCode::ManifestShape,
                    format!(
                        "`tag` of {label} must not contain `:`; it would be interpreted as a git refspec separator"
                    ),
                ));
                return None;
            }
            // The resolver adds the `refs/tags/` prefix, so an already-qualified value would resolve `refs/tags/refs/tags/<tag>`. Rejecting it here reports a manifest mistake as a manifest error instead of as a remote-resolution failure after a network round-trip.
            if tag.starts_with("refs/") {
                diags.push(Diagnostic::new(
                    DiagnosticCode::ManifestShape,
                    format!(
                        "`tag` of {label} must be a bare tag name without a `refs/` prefix; the `refs/tags/` namespace is applied during resolution"
                    ),
                ));
                return None;
            }
            GitSelector::Tag(tag)
        }
        (None, None, Some(revision_raw)) => {
            let Some(revision) = CommitSha::parse(&revision_raw) else {
                diags.push(Diagnostic::new(
                    DiagnosticCode::InvalidRevision,
                    format!(
                        "`revision` of {label} (`{revision_raw}`) must be exactly 40 lowercase hexadecimal characters"
                    ),
                ));
                return None;
            };
            GitSelector::Revision(revision)
        }
        // Exactly one selector is present here; the exclusivity check above already returned otherwise.
        _ => unreachable!("selector exclusivity was validated above"),
    };

    if is_github_tree_blob_shorthand(&url) {
        diags.push(Diagnostic::new(
            DiagnosticCode::UnsupportedSourceReference,
            format!(
                "{label} uses a GitHub tree/blob URL shorthand; use the normalized url + selector + path form"
            ),
        ));
        return None;
    }

    if let Err(d) = validate_source_path(&path, label) {
        diags.push(d);
        return None;
    }

    Some(SourceReference::Git {
        url,
        selector,
        path,
    })
}

fn parse_local_reference(
    node: &KdlNode,
    label: &str,
    diags: &mut Vec<Diagnostic>,
) -> Option<SourceReference> {
    if first_string_arg(node).is_some() {
        diags.push(Diagnostic::new(
            DiagnosticCode::ManifestShape,
            format!("`local` block of {label} takes no argument; declare `path` inside the block"),
        ));
        return None;
    }

    let mut path = None;
    let mut ok = true;

    if let Some(children) = node.children() {
        for field in children.nodes() {
            let field_name = field.name().value();
            let value = first_string_arg(field);
            match (field_name, value) {
                ("path", Some(v)) => path = Some(v),
                ("path", None) => {
                    diags.push(Diagnostic::new(
                        DiagnosticCode::ManifestShape,
                        format!("`path` of {label} must have a string value"),
                    ));
                    ok = false;
                }
                (other, _) => {
                    diags.push(Diagnostic::new(
                        DiagnosticCode::UnsupportedSourceReference,
                        format!(
                            "`local` block of {label} uses unsupported field `{other}`; it accepts only path"
                        ),
                    ));
                    ok = false;
                }
            }
        }
    }

    let Some(path) = path else {
        diags.push(Diagnostic::new(
            DiagnosticCode::ManifestShape,
            format!("`local` block of {label} is missing required field `path`"),
        ));
        return None;
    };

    if !ok {
        return None;
    }

    if let Err(d) = validate_local_source_path(&path, label) {
        diags.push(d);
        return None;
    }

    Some(SourceReference::Local { path })
}

fn parse_gist_reference(
    node: &KdlNode,
    shape: ReferenceShape,
    label: &str,
    diags: &mut Vec<Diagnostic>,
) -> Option<SourceReference> {
    // Only the directory-shaped Skill Gist selects the pinned revision root; every file-shaped kind (`agent`, `instruction`, `extends`) selects one `file` inside it, so a new file-shaped kind inherits this contract instead of adding a kind-specific branch.
    let file_supported = shape == ReferenceShape::File;
    let accepted_fields = if file_supported {
        "id + revision + file"
    } else {
        "id + revision"
    };

    if first_string_arg(node).is_some() {
        diags.push(Diagnostic::new(
            DiagnosticCode::ManifestShape,
            format!(
                "`gist` block of {label} takes no argument; declare {accepted_fields} inside the block"
            ),
        ));
        return None;
    }

    let mut id = None;
    let mut revision = None;
    let mut file = None;
    let mut ok = true;

    if let Some(children) = node.children() {
        for field in children.nodes() {
            let field_name = field.name().value();
            let value = first_string_arg(field);
            // A repeated field is a shape error rather than last-value-wins, so a manifest cannot silently pin a different revision than the one it appears to declare.
            let slot = match field_name {
                "id" => Some(&mut id),
                "revision" => Some(&mut revision),
                "file" if file_supported => Some(&mut file),
                _ => None,
            };
            match (slot, value) {
                (Some(slot), Some(v)) => {
                    if slot.is_some() {
                        diags.push(Diagnostic::new(
                            DiagnosticCode::ManifestShape,
                            format!(
                                "`gist` block of {label} declares `{field_name}` more than once"
                            ),
                        ));
                        ok = false;
                    } else {
                        *slot = Some(v);
                    }
                }
                (Some(_), None) => {
                    diags.push(Diagnostic::new(
                        DiagnosticCode::ManifestShape,
                        format!("`{field_name}` of {label} must have a string value"),
                    ));
                    ok = false;
                }
                (None, _) => {
                    diags.push(Diagnostic::new(
                        DiagnosticCode::UnsupportedSourceReference,
                        format!(
                            "`gist` block of {label} uses unsupported field `{field_name}`; it accepts only {accepted_fields}"
                        ),
                    ));
                    ok = false;
                }
            }
        }
    }

    let mut required = vec![("id", &id), ("revision", &revision)];
    if file_supported {
        required.push(("file", &file));
    }
    for (field, value) in required {
        if value.is_none() {
            diags.push(Diagnostic::new(
                DiagnosticCode::ManifestShape,
                format!("`gist` block of {label} is missing required field `{field}`"),
            ));
            ok = false;
        }
    }

    if !ok {
        return None;
    }

    let id_raw = id.unwrap();
    let revision_raw = revision.unwrap();

    let Some(id) = GistId::parse(&id_raw) else {
        diags.push(Diagnostic::new(
            DiagnosticCode::InvalidGistId,
            format!(
                "`id` of {label} (`{id_raw}`) must be a non-empty lowercase hexadecimal Gist id"
            ),
        ));
        return None;
    };

    let Some(revision) = CommitSha::parse(&revision_raw) else {
        diags.push(Diagnostic::new(
            DiagnosticCode::InvalidRevision,
            format!(
                "`revision` of {label} (`{revision_raw}`) must be exactly 40 lowercase hexadecimal characters"
            ),
        ));
        return None;
    };

    let selector = if let Some(file) = file {
        // The `file` path follows the same safe-relative-path policy as a Git source path; it is resolved and containment-checked against the exported Gist content during materialization.
        if let Err(d) = validate_source_path(&file, label) {
            diags.push(d);
            return None;
        }
        GistArtifactSelector::File { path: file }
    } else {
        GistArtifactSelector::Root
    };

    Some(SourceReference::Gist {
        id,
        revision,
        selector,
    })
}

/// One ordered item of a repeatable declaration sequence: a consumer target's selections or an instruction target's sources.
///
/// `Local` holds one node's own values; `UseSame` expands the referenced target's effective sequence at this position (issue #60). Item order is the manifest node order, and expansion preserves it, so a `use-same-*` node behaves like the referenced declarations written inline.
enum SequenceItem<T> {
    Local(Vec<T>),
    UseSame(TargetAi),
}

/// One `consumer.<target>` block before cross-target reference resolution.
struct TargetConsumerParsed {
    use_skills: Vec<SequenceItem<SkillUsage>>,
    use_agents: Vec<SequenceItem<String>>,
    skill_overrides: BTreeMap<String, Vec<Operation>>,
}

/// The parsed-but-unresolved `consumer` block.
#[derive(Default)]
struct ConsumerParsed {
    claude: Option<TargetConsumerParsed>,
    codex: Option<TargetConsumerParsed>,
}

impl ConsumerParsed {
    fn slot(&mut self, ai: TargetAi) -> &mut Option<TargetConsumerParsed> {
        match ai {
            TargetAi::Claude => &mut self.claude,
            TargetAi::Codex => &mut self.codex,
        }
    }

    fn get(&self, ai: TargetAi) -> Option<&TargetConsumerParsed> {
        match ai {
            TargetAi::Claude => self.claude.as_ref(),
            TargetAi::Codex => self.codex.as_ref(),
        }
    }
}

fn parse_consumer(node: &KdlNode, diags: &mut Vec<Diagnostic>) -> Consumer {
    let mut parsed = ConsumerParsed::default();

    if let Some(children) = node.children() {
        for child in children.nodes() {
            let target_ai = match child.name().value() {
                "claude" => TargetAi::Claude,
                "codex" => TargetAi::Codex,
                other => {
                    diags.push(Diagnostic::new(
                        DiagnosticCode::UnsupportedConsumer,
                        format!(
                            "`consumer.{other}` is not a supported target AI; supported target AIs are `claude` and `codex`"
                        ),
                    ));
                    continue;
                }
            };
            let consumer = parse_target_consumer(child, target_ai, diags);
            if let Some(previous) = parsed.get(target_ai)
                && (!previous.skill_overrides.is_empty() || !consumer.skill_overrides.is_empty())
            {
                diags.push(Diagnostic::new(
                    DiagnosticCode::ManifestShape,
                    format!(
                        "consumer.{}: multiple target blocks with skill overrides",
                        target_ai.as_str()
                    ),
                ));
            }
            *parsed.slot(target_ai) = Some(consumer);
        }
    }

    resolve_consumer(&parsed, diags)
}

fn parse_target_consumer(
    node: &KdlNode,
    target_ai: TargetAi,
    diags: &mut Vec<Diagnostic>,
) -> TargetConsumerParsed {
    let target = target_ai.as_str();
    let mut skill_items: Vec<SequenceItem<SkillUsage>> = Vec::new();
    let mut agent_items: Vec<SequenceItem<String>> = Vec::new();
    let mut skill_overrides: BTreeMap<String, Vec<Operation>> = BTreeMap::new();

    if let Some(children) = node.children() {
        for child in children.nodes() {
            match child.name().value() {
                // A `use-skills` / `use-agents` node declares selections; it is not a value later nodes override.
                // Nodes concatenate in declaration order, so the grouped form (`use-skills "a" "b"`) and the split form (`use-skills "a"` + `use-skills "b"`) parse identically and node boundaries carry no meaning after parse.
                // A `use-same-*` node joins the same order-preserving concatenation, expanding at its own position (issue #60).
                "use-skills" => {
                    // The removed issue #53 alias form is detected by its `same-as` property and rejected with a migration hint rather than falling through to the generic property rejection, because released config-version=1 manifests used it (issue #68).
                    if child.get("same-as").is_some() {
                        diags.push(Diagnostic::new(
                            DiagnosticCode::ManifestShape,
                            format!(
                                "`use-skills same-as` under `consumer.{target}` is no longer supported; use `use-same-skills \"<target>\"` instead"
                            ),
                        ));
                    } else {
                        skill_items
                            .push(SequenceItem::Local(parse_use_skills(child, target, diags)));
                    }
                }
                "use-same-skills" => {
                    if let Some(referenced) = parse_use_same(
                        child,
                        "use-same-skills",
                        &format!("consumer.{target}"),
                        target_ai,
                        diags,
                    ) {
                        skill_items.push(SequenceItem::UseSame(referenced));
                    }
                }
                "override-skill" => match skill_override::parse(child) {
                    Ok((name, operations)) => {
                        let declared = skill_overrides.entry(name.clone()).or_default();
                        for operation in operations {
                            if declared
                                .iter()
                                .any(|previous| previous.key == operation.key)
                            {
                                diags.push(Diagnostic::new(DiagnosticCode::ManifestShape,
                                    format!("consumer.{target}: skill `{name}` SKILL.md {} conflicts with an earlier operation on the same key", operation.describe())));
                            } else {
                                declared.push(operation);
                            }
                        }
                    }
                    Err(reason) => diags.push(Diagnostic::new(
                        DiagnosticCode::ManifestShape,
                        format!("consumer.{target} override-skill: {reason}"),
                    )),
                },
                "use-agents" => {
                    agent_items.push(SequenceItem::Local(string_args(child, "use-agents", diags)));
                }
                "use-same-agents" => {
                    if let Some(referenced) = parse_use_same(
                        child,
                        "use-same-agents",
                        &format!("consumer.{target}"),
                        target_ai,
                        diags,
                    ) {
                        agent_items.push(SequenceItem::UseSame(referenced));
                    }
                }
                other => diags.push(Diagnostic::new(
                    DiagnosticCode::ManifestShape,
                    format!("unknown node `{other}` under `consumer.{target}`"),
                )),
            }
        }
    }

    TargetConsumerParsed {
        use_skills: skill_items,
        use_agents: agent_items,
        skill_overrides,
    }
}

/// Parses a `use-same-skills` / `use-same-agents` / `use-same-instruction` node (issue #60).
///
/// The node carries exactly one positional string argument naming the referenced target, and nothing else: no properties, no children.
/// A self-reference is rejected here with a direct message; a transitive cycle through the other target is only detectable during resolution and is rejected there.
/// `context` is the declaring manifest path (`consumer.<target>` or `provider.instructions.<target>`), used verbatim in diagnostics.
fn parse_use_same(
    node: &KdlNode,
    node_name: &str,
    context: &str,
    target_ai: TargetAi,
    diags: &mut Vec<Diagnostic>,
) -> Option<TargetAi> {
    let mut ok = true;
    let fail = |diags: &mut Vec<Diagnostic>, detail: &str| {
        diags.push(Diagnostic::new(
            DiagnosticCode::ManifestShape,
            format!("`{node_name}` under `{context}` {detail}"),
        ));
    };

    if node.entries().iter().any(|e| e.name().is_some()) {
        fail(diags, "must not declare properties");
        ok = false;
    }
    if node.children().is_some() {
        fail(diags, "must not have a child block");
        ok = false;
    }

    let positional: Vec<_> = node
        .entries()
        .iter()
        .filter(|e| e.name().is_none())
        .collect();
    let [entry] = positional.as_slice() else {
        fail(diags, "must have exactly one target argument");
        return None;
    };
    let Some(value) = entry.value().as_string() else {
        fail(diags, "must have a string target argument");
        return None;
    };

    let referenced = match value {
        "claude" => TargetAi::Claude,
        "codex" => TargetAi::Codex,
        other => {
            fail(
                diags,
                &format!(
                    "references unsupported target `{other}`; supported targets are `claude` and `codex`"
                ),
            );
            return None;
        }
    };

    if referenced == target_ai {
        fail(diags, "must not reference itself");
        return None;
    }

    if !ok {
        return None;
    }

    Some(referenced)
}

/// Resolves parsed consumer targets into the domain `Consumer`.
///
/// Resolution runs after the whole `consumer` block is parsed, so a `use-same-*` reference reads the referenced target's effective value regardless of sibling declaration order.
/// Skills and agents resolve as independent reference graphs, each memoized across targets so every sequence is computed once and a cycle is reported once.
fn resolve_consumer(parsed: &ConsumerParsed, diags: &mut Vec<Diagnostic>) -> Consumer {
    let mut skills = SequenceResolver::new(
        |ai| parsed.get(ai).map(|target| target.use_skills.as_slice()),
        "consumer",
        "use-same-skills",
    );
    let mut agents = SequenceResolver::new(
        |ai| parsed.get(ai).map(|target| target.use_agents.as_slice()),
        "consumer",
        "use-same-agents",
    );

    let mut resolve = |ai: TargetAi, diags: &mut Vec<Diagnostic>| {
        let target = parsed.get(ai)?;
        Some(TargetConsumer {
            use_skills: skills.effective(ai, diags),
            use_agents: agents.effective(ai, diags),
            skill_overrides: target.skill_overrides.clone(),
        })
    };

    Consumer {
        claude: resolve(TargetAi::Claude, diags),
        codex: resolve(TargetAi::Codex, diags),
    }
}

/// Resolution state of one target's slot in a cross-target reference walk.
enum SequenceState<T> {
    Pending,
    /// The slot is on the current resolution path; reaching it again means a reference cycle.
    InProgress,
    Done(T),
}

/// Resolves one logical repeatable value (`use-skills`, `use-agents`, or instruction sources) across targets.
///
/// `use-same-*` items expand the referenced target's *effective* sequence — itself resolved through this resolver — so references compose, and item order is preserved through expansion (issue #60).
struct SequenceResolver<T, F> {
    /// The items one target declared, or `None` when it is not declared.
    get: F,
    /// The manifest path of the block that holds the targets, used verbatim in diagnostics.
    scope: &'static str,
    /// The `use-same-*` node name for this logical value, used verbatim in diagnostics.
    node_name: &'static str,
    states: [SequenceState<Vec<T>>; 2],
}

fn state_index(ai: TargetAi) -> usize {
    match ai {
        TargetAi::Claude => 0,
        TargetAi::Codex => 1,
    }
}

impl<'a, T, F> SequenceResolver<T, F>
where
    T: Clone + 'a,
    F: Fn(TargetAi) -> Option<&'a [SequenceItem<T>]>,
{
    fn new(get: F, scope: &'static str, node_name: &'static str) -> Self {
        SequenceResolver {
            get,
            scope,
            node_name,
            states: [SequenceState::Pending, SequenceState::Pending],
        }
    }

    fn effective(&mut self, ai: TargetAi, diags: &mut Vec<Diagnostic>) -> Vec<T> {
        match &self.states[state_index(ai)] {
            SequenceState::Done(values) => return values.clone(),
            // Cycles are detected at the referencing item before recursing, so resolution never re-enters an in-progress sequence.
            SequenceState::InProgress => unreachable!("cycle detected before recursion"),
            SequenceState::Pending => {}
        }
        self.states[state_index(ai)] = SequenceState::InProgress;

        let items = (self.get)(ai).expect("only declared targets are resolved or referenced");
        let mut values = Vec::new();
        for item in items {
            match item {
                SequenceItem::Local(local) => values.extend(local.iter().cloned()),
                SequenceItem::UseSame(referenced) => {
                    if let Some(expanded) = self.expansion(ai, *referenced, diags) {
                        values.extend(expanded);
                    }
                }
            }
        }

        self.states[state_index(ai)] = SequenceState::Done(values.clone());
        values
    }

    /// The referenced target's effective sequence, or `None` with a diagnostic when the reference is invalid.
    ///
    /// An existing but empty referenced sequence is a valid no-op expansion, not an error.
    fn expansion(
        &mut self,
        ai: TargetAi,
        referenced: TargetAi,
        diags: &mut Vec<Diagnostic>,
    ) -> Option<Vec<T>> {
        let scope = self.scope;
        if (self.get)(referenced).is_none() {
            diags.push(Diagnostic::new(
                DiagnosticCode::ManifestShape,
                format!(
                    "`{scope}.{}` `{}` references `{scope}.{}`, but `{scope}.{}` is not declared",
                    ai.as_str(),
                    self.node_name,
                    referenced.as_str(),
                    referenced.as_str()
                ),
            ));
            return None;
        }

        if matches!(
            self.states[state_index(referenced)],
            SequenceState::InProgress
        ) {
            diags.push(Diagnostic::new(
                DiagnosticCode::ManifestShape,
                format!(
                    "`{scope}.{}` `{}` reference to `{scope}.{}` forms a reference cycle",
                    ai.as_str(),
                    self.node_name,
                    referenced.as_str()
                ),
            ));
            return None;
        }

        Some(self.effective(referenced, diags))
    }
}

/// Parses one `use-skills` node into `SkillUsage` declarations.
///
/// The blockless form selects one or more Skill names with no usage annotation.
/// The block form (`use-skills "name" { when "..." }`) names exactly one Skill and attaches one usage rule per `when`; grouping several Skills under one block is deliberately unsupported (issue #38).
/// Properties are rejected in both forms, so a mistyped `use-skills skill="a"` cannot silently select nothing.
fn parse_use_skills(node: &KdlNode, target: &str, diags: &mut Vec<Diagnostic>) -> Vec<SkillUsage> {
    if node.entries().iter().any(|e| e.name().is_some()) {
        diags.push(Diagnostic::new(
            DiagnosticCode::ManifestShape,
            format!("`use-skills` under `consumer.{target}` must not declare properties"),
        ));
        return Vec::new();
    }

    let names = string_args(node, "use-skills", diags);

    let Some(children) = node.children() else {
        if names.is_empty() {
            diags.push(Diagnostic::new(
                DiagnosticCode::ManifestShape,
                format!(
                    "`use-skills` under `consumer.{target}` must select at least one Skill name"
                ),
            ));
        }
        return names
            .into_iter()
            .map(|name| SkillUsage {
                name,
                whens: Vec::new(),
            })
            .collect();
    };

    if names.len() != 1 {
        diags.push(Diagnostic::new(
            DiagnosticCode::ManifestShape,
            format!(
                "a `use-skills` block under `consumer.{target}` must name exactly one Skill, but {} are named",
                names.len()
            ),
        ));
        return Vec::new();
    }

    let mut whens = Vec::new();
    let mut ok = true;
    for child in children.nodes() {
        if child.name().value() != "when" {
            diags.push(Diagnostic::new(
                DiagnosticCode::ManifestShape,
                format!(
                    "unknown node `{}` inside a `use-skills` block under `consumer.{target}`; only `when` is allowed",
                    child.name().value()
                ),
            ));
            ok = false;
            continue;
        }
        match parse_when(child, target, diags) {
            Some(when) => whens.push(when),
            None => ok = false,
        }
    }

    if ok && whens.is_empty() {
        diags.push(Diagnostic::new(
            DiagnosticCode::ManifestShape,
            format!(
                "a `use-skills` block under `consumer.{target}` must declare at least one `when`"
            ),
        ));
        ok = false;
    }

    if !ok {
        return Vec::new();
    }

    vec![SkillUsage {
        name: names
            .into_iter()
            .next()
            .expect("exactly one name was checked above"),
        whens,
    }]
}

/// Validates the `when` contract fixed by issue #38.
///
/// A `when` value is free text inserted verbatim into a generated usage rule, so the contract is purely lexical: exactly one single-line string argument with no surrounding whitespace, and no properties or children.
/// Surrounding whitespace is rejected rather than trimmed, because silently rewriting the value would contradict verbatim insertion.
/// The natural-language content is deliberately not inspected.
fn parse_when(node: &KdlNode, target: &str, diags: &mut Vec<Diagnostic>) -> Option<String> {
    let mut fail = |detail: &str| {
        diags.push(Diagnostic::new(
            DiagnosticCode::ManifestShape,
            format!("`when` under `consumer.{target}` {detail}"),
        ));
        None
    };

    if node.entries().iter().any(|e| e.name().is_some()) {
        return fail("must not declare properties");
    }
    if node.children().is_some() {
        return fail("must not have children");
    }

    let positional: Vec<_> = node
        .entries()
        .iter()
        .filter(|e| e.name().is_none())
        .collect();
    let [entry] = positional.as_slice() else {
        return fail("must have exactly one argument");
    };
    let Some(value) = entry.value().as_string() else {
        return fail("must have a string argument");
    };

    if let Err(detail) = validate_when_value(value) {
        return fail(detail);
    }

    Some(value.to_owned())
}

/// Checks the lexical `when` value contract shared by manifest parsing and the `use-skill`
/// CLI: exactly the value checks of `parse_when`, without the node-shape checks.
pub(crate) fn validate_when_value(value: &str) -> Result<(), &'static str> {
    if value.trim().is_empty() {
        return Err("must not be empty");
    }
    if value.contains(['\r', '\n']) {
        return Err("must be a single line without CR or LF");
    }
    if value != value.trim() {
        return Err(
            "must not have leading or trailing whitespace; the value is inserted verbatim and never trimmed",
        );
    }
    Ok(())
}

/// Source names become path segments under `.claude/`, so they must be single safe segments.
pub(crate) fn validate_name(name: &str, kind: &str) -> Result<(), Diagnostic> {
    let safe = !name.is_empty()
        && name != "."
        && name != ".."
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'));
    if safe {
        Ok(())
    } else {
        Err(Diagnostic::new(
            DiagnosticCode::InvalidName,
            format!(
                "{kind} name `{name}` must be a single path-safe segment (ASCII letters, digits, `-`, `_`, `.`)"
            ),
        ))
    }
}

/// Local paths resolve from the manifest directory, so `..` segments are allowed for sibling repositories.
/// Absolute paths are a portability hazard in a shared manifest, so v0.0.x rejects them until support is decided explicitly.
pub(crate) fn validate_local_source_path(path: &str, label: &str) -> Result<(), Diagnostic> {
    // The manifest is shared across hosts, so Windows-style absolute forms (drive letter, `\` root, UNC) are rejected on every platform, not only where `Path::is_absolute` recognizes them.
    let absolute_like = path.starts_with('/')
        || path.starts_with('\\')
        || path.chars().nth(1) == Some(':')
        || std::path::Path::new(path).is_absolute();
    if absolute_like {
        return Err(Diagnostic::new(
            DiagnosticCode::UnsupportedSourceReference,
            format!(
                "{label} local path `{path}` is absolute; v0.0.x accepts only paths relative to the manifest directory"
            ),
        ));
    }
    if path.is_empty() || path.split('/').any(|seg| seg.is_empty()) {
        return Err(Diagnostic::new(
            DiagnosticCode::ManifestShape,
            format!(
                "{label} local path `{path}` must be a non-empty relative path without empty segments"
            ),
        ));
    }
    Ok(())
}

/// A lone `.` selects the source root; dot segments inside a longer path are rejected rather
/// than normalized so that path containment does not depend on host-specific normalization.
pub(crate) fn validate_source_path(path: &str, label: &str) -> Result<(), Diagnostic> {
    if path == "." {
        return Ok(());
    }
    let invalid = path.is_empty()
        || path.starts_with('/')
        || path
            .split('/')
            .any(|seg| seg.is_empty() || seg == "." || seg == "..");
    if invalid {
        Err(Diagnostic::new(
            DiagnosticCode::UnsafePath,
            format!(
                "{label} path `{path}` must be `.` or a relative path without empty, `.`, or `..` segments"
            ),
        ))
    } else {
        Ok(())
    }
}

fn is_github_tree_blob_shorthand(url: &str) -> bool {
    let Some(rest) = url
        .strip_prefix("https://github.com/")
        .or_else(|| url.strip_prefix("http://github.com/"))
    else {
        return false;
    };
    let segments: Vec<&str> = rest.split('/').collect();
    segments.len() > 2 && matches!(segments[2], "tree" | "blob")
}

fn first_string_arg(node: &KdlNode) -> Option<String> {
    node.entries()
        .iter()
        .find(|e| e.name().is_none())
        .and_then(|e| e.value().as_string())
        .map(str::to_owned)
}

fn string_args(node: &KdlNode, label: &str, diags: &mut Vec<Diagnostic>) -> Vec<String> {
    let mut values = Vec::new();
    for entry in node.entries() {
        if entry.name().is_some() {
            continue;
        }
        match entry.value().as_string() {
            Some(v) => values.push(v.to_owned()),
            None => diags.push(Diagnostic::new(
                DiagnosticCode::ManifestShape,
                format!("`{label}` arguments must be strings"),
            )),
        }
    }
    values
}

#[cfg(test)]
mod tests {
    use super::*;

    const VALID: &str = r#"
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

      skill "local-git-kura" {
        local {
          path "../reportage/.claude/skills/git-kura"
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

  consumer {
    claude {
      use-skills "git-kura" "local-git-kura"
      use-agents "shell-script-reviewer"
    }
  }
}
"#;

    fn codes(result: Result<Manifest, Vec<Diagnostic>>) -> Vec<DiagnosticCode> {
        result.unwrap_err().into_iter().map(|d| d.code).collect()
    }

    /// Projects a consumer's Skill selections back to their names, so assertions about selection order stay readable.
    fn skill_names(consumer: &TargetConsumer) -> Vec<&str> {
        consumer
            .use_skills
            .iter()
            .map(|u| u.name.as_str())
            .collect()
    }

    fn messages(result: Result<Manifest, Vec<Diagnostic>>) -> Vec<String> {
        result.unwrap_err().into_iter().map(|d| d.message).collect()
    }

    #[test]
    fn parses_valid_manifest() {
        let manifest = parse(VALID).unwrap();
        assert_eq!(manifest.provider.skills.len(), 2);
        assert_eq!(manifest.provider.agents.len(), 1);
        assert_eq!(
            skill_names(manifest.consumer.claude.as_ref().unwrap()),
            ["git-kura", "local-git-kura"]
        );
        assert_eq!(
            manifest.provider.skills[0].reference,
            SourceReference::Git {
                url: "https://github.com/tooppoo/reportage".to_owned(),
                selector: GitSelector::Branch("main".to_owned()),
                path: ".claude/skills/git-kura".to_owned(),
            }
        );
        assert_eq!(
            manifest.provider.skills[1].reference,
            SourceReference::Local {
                path: "../reportage/.claude/skills/git-kura".to_owned(),
            }
        );
    }

    #[test]
    fn rejects_invalid_kdl_syntax() {
        assert!(codes(parse("enozunu {")).contains(&DiagnosticCode::ManifestSyntax));
    }

    #[test]
    fn rejects_missing_config_version() {
        assert!(
            codes(parse("enozunu { consumer { claude {} } }"))
                .contains(&DiagnosticCode::ManifestShape)
        );
    }

    #[test]
    fn rejects_unsupported_config_version() {
        assert!(
            codes(parse("enozunu config-version=2 { consumer { claude {} } }"))
                .contains(&DiagnosticCode::UnsupportedConfigVersion)
        );
    }

    #[test]
    fn accepts_a_codex_only_manifest() {
        let text = r#"
enozunu config-version=1 {
  provider {
    skills {
      skill "git-kura" { git { url "https://example.com/r"; branch "main"; path "s/git-kura" } }
    }
    agents {
      agent "reviewer-codex" { git { url "https://example.com/r"; branch "main"; path "a/reviewer.toml" } }
    }
  }
  consumer {
    codex {
      use-skills "git-kura"
      use-agents "reviewer-codex"
    }
  }
}
"#;
        let manifest = parse(text).unwrap();
        assert!(manifest.consumer.claude.is_none());
        let codex = manifest.consumer.codex.as_ref().unwrap();
        assert_eq!(skill_names(codex), ["git-kura"]);
        assert_eq!(codex.use_agents, ["reviewer-codex"]);
    }

    #[test]
    fn accepts_a_manifest_selecting_one_skill_from_both_targets() {
        let text = r#"
enozunu config-version=1 {
  provider {
    skills {
      skill "git-kura" { git { url "https://example.com/r"; branch "main"; path "s/git-kura" } }
    }
  }
  consumer {
    claude {
      use-skills "git-kura"
    }
    codex {
      use-skills "git-kura"
    }
  }
}
"#;
        let manifest = parse(text).unwrap();
        assert_eq!(
            skill_names(manifest.consumer.claude.as_ref().unwrap()),
            ["git-kura"]
        );
        assert_eq!(
            skill_names(manifest.consumer.codex.as_ref().unwrap()),
            ["git-kura"]
        );
    }

    /// Wraps consumer node bodies in a manifest declaring skills `a` / `b` and agents `x` / `y`, so tests compare grouped and split selection forms against one provider pool.
    fn consumer_claude(body: &str) -> String {
        format!(
            r#"
enozunu config-version=1 {{
  provider {{
    skills {{
      skill "a" {{ git {{ url "https://example.com/r"; branch "main"; path "s/a" }} }}
      skill "b" {{ git {{ url "https://example.com/r"; branch "main"; path "s/b" }} }}
    }}
    agents {{
      agent "x" {{ git {{ url "https://example.com/r"; branch "main"; path "a/x.md" }} }}
      agent "y" {{ git {{ url "https://example.com/r"; branch "main"; path "a/y.md" }} }}
    }}
  }}
  consumer {{
    claude {{
{body}
    }}
  }}
}}
"#
        )
    }

    #[test]
    fn parses_split_use_skills_nodes_identically_to_the_grouped_form() {
        let grouped = parse(&consumer_claude(r#"      use-skills "a" "b""#)).unwrap();
        let split = parse(&consumer_claude(
            r#"      use-skills "a"
      use-skills "b""#,
        ))
        .unwrap();
        assert_eq!(
            skill_names(grouped.consumer.claude.as_ref().unwrap()),
            ["a", "b"]
        );
        assert_eq!(grouped, split);
    }

    #[test]
    fn normalizes_blockless_selections_to_skill_usages_without_whens() {
        // The blockless form carries no usage annotations, so each name normalizes to a `SkillUsage` with empty `whens`.
        let manifest = parse(&consumer_claude(r#"      use-skills "a" "b""#)).unwrap();
        let claude = manifest.consumer.claude.as_ref().unwrap();
        assert_eq!(claude.use_skills.len(), 2);
        assert!(claude.use_skills.iter().all(|u| u.whens.is_empty()));
    }

    #[test]
    fn parses_split_use_agents_nodes_identically_to_the_grouped_form() {
        let grouped = parse(&consumer_claude(r#"      use-agents "x" "y""#)).unwrap();
        let split = parse(&consumer_claude(
            r#"      use-agents "x"
      use-agents "y""#,
        ))
        .unwrap();
        assert_eq!(
            grouped.consumer.claude.as_ref().unwrap().use_agents,
            ["x", "y"]
        );
        assert_eq!(grouped, split);
    }

    #[test]
    fn keeps_declaration_order_across_mixed_grouped_and_split_nodes() {
        let manifest = parse(&consumer_claude(
            r#"      use-skills "b"
      use-agents "y"
      use-skills "a"
      use-agents "x""#,
        ))
        .unwrap();
        let claude = manifest.consumer.claude.as_ref().unwrap();
        assert_eq!(skill_names(claude), ["b", "a"]);
        assert_eq!(claude.use_agents, ["y", "x"]);
    }

    #[test]
    fn rejects_an_unknown_node_under_consumer_codex() {
        let text = r#"
enozunu config-version=1 {
  consumer {
    codex {
      use-plugins "x"
    }
  }
}
"#;
        assert!(codes(parse(text)).contains(&DiagnosticCode::ManifestShape));
    }

    #[test]
    fn rejects_an_undeclared_codex_reference() {
        let text = r#"
enozunu config-version=1 {
  consumer {
    codex {
      use-skills "missing"
    }
  }
}
"#;
        assert!(codes(parse(text)).contains(&DiagnosticCode::UnknownSourceReference));
    }

    #[test]
    fn rejects_an_unknown_consumer_target() {
        let text = r#"
enozunu config-version=1 {
  consumer {
    gemini {}
  }
}
"#;
        assert!(codes(parse(text)).contains(&DiagnosticCode::UnsupportedConsumer));
    }

    #[test]
    fn rejects_duplicate_source_names_within_kind() {
        let text = r#"
enozunu config-version=1 {
  provider {
    skills {
      skill "a" { git { url "https://example.com/r"; branch "main"; path "p" } }
      skill "a" { git { url "https://example.com/r"; branch "main"; path "q" } }
    }
  }
  consumer { claude {} }
}
"#;
        assert!(codes(parse(text)).contains(&DiagnosticCode::DuplicateSourceName));
    }

    #[test]
    fn rejects_unknown_use_reference() {
        let text = r#"
enozunu config-version=1 {
  consumer {
    claude {
      use-skills "missing"
    }
  }
}
"#;
        assert!(codes(parse(text)).contains(&DiagnosticCode::UnknownSourceReference));
    }

    #[test]
    fn rejects_github_tree_shorthand() {
        let text = r#"
enozunu config-version=1 {
  provider {
    skills {
      skill "a" {
        git {
          url "https://github.com/owner/repo/tree/main/path"
          branch "main"
          path "p"
        }
      }
    }
  }
  consumer { claude {} }
}
"#;
        assert!(codes(parse(text)).contains(&DiagnosticCode::UnsupportedSourceReference));
    }

    #[test]
    fn rejects_missing_git_reference_fields() {
        // A url-only block is missing `path` and a selector, so both are reported in one run.
        let text = r#"
enozunu config-version=1 {
  provider {
    skills {
      skill "a" { git { url "https://example.com/r" } }
    }
  }
  consumer { claude {} }
}
"#;
        let codes = codes(parse(text));
        assert_eq!(
            codes
                .iter()
                .filter(|c| **c == DiagnosticCode::ManifestShape)
                .count(),
            2
        );
    }

    /// Wraps a `git { ... }` block body in a skill declaration, without selecting it, so tests exercise git block parsing in isolation.
    fn skill_git(git_body: &str) -> String {
        format!(
            r#"
enozunu config-version=1 {{
  provider {{
    skills {{
      skill "example" {{
        git {{
{git_body}
        }}
      }}
    }}
  }}
  consumer {{ claude {{}} }}
}}
"#
        )
    }

    #[test]
    fn parses_a_git_source_with_a_revision_selector() {
        let text = skill_git(
            r#"          url "https://example.com/r"
          revision "468aac8caed5f0c3b859b8286968e2c78e2b8760"
          path "s/example""#,
        );
        let manifest = parse(&text).unwrap();
        assert_eq!(
            manifest.provider.skills[0].reference,
            SourceReference::Git {
                url: "https://example.com/r".to_owned(),
                selector: GitSelector::Revision(
                    CommitSha::parse("468aac8caed5f0c3b859b8286968e2c78e2b8760").unwrap()
                ),
                path: "s/example".to_owned(),
            }
        );
    }

    #[test]
    fn rejects_a_git_source_with_both_branch_and_revision() {
        let text = skill_git(
            r#"          url "https://example.com/r"
          branch "main"
          revision "468aac8caed5f0c3b859b8286968e2c78e2b8760"
          path "s/example""#,
        );
        assert!(codes(parse(&text)).contains(&DiagnosticCode::ManifestShape));
    }

    #[test]
    fn rejects_a_git_source_without_a_selector() {
        let text = skill_git(
            r#"          url "https://example.com/r"
          path "s/example""#,
        );
        assert!(codes(parse(&text)).contains(&DiagnosticCode::ManifestShape));
        // The report names every selector the author may choose from, so a manifest missing one does not have to be cross-referenced against the guide.
        assert!(
            messages(parse(&text)).iter().any(|m| {
                m.contains("`branch`") && m.contains("`tag`") && m.contains("`revision`")
            }),
            "the missing-selector report must name all three selectors"
        );
    }

    #[test]
    fn parses_a_git_source_with_a_tag_selector() {
        let text = skill_git(
            r#"          url "https://example.com/r"
          tag "v1.0.0"
          path "s/example""#,
        );
        let manifest = parse(&text).unwrap();
        assert_eq!(
            manifest.provider.skills[0].reference,
            SourceReference::Git {
                url: "https://example.com/r".to_owned(),
                selector: GitSelector::Tag("v1.0.0".to_owned()),
                path: "s/example".to_owned(),
            }
        );
    }

    #[test]
    fn rejects_a_git_source_declaring_a_tag_with_another_selector() {
        for other in [
            r#"branch "main""#,
            r#"revision "468aac8caed5f0c3b859b8286968e2c78e2b8760""#,
        ] {
            let text = skill_git(&format!(
                r#"          url "https://example.com/r"
          tag "v1.0.0"
          {other}
          path "s/example""#
            ));
            assert!(
                codes(parse(&text)).contains(&DiagnosticCode::ManifestShape),
                "`tag` combined with `{other}` must be rejected"
            );
        }
    }

    #[test]
    fn rejects_a_git_source_declaring_all_three_selectors() {
        let text = skill_git(
            r#"          url "https://example.com/r"
          branch "main"
          tag "v1.0.0"
          revision "468aac8caed5f0c3b859b8286968e2c78e2b8760"
          path "s/example""#,
        );
        assert!(codes(parse(&text)).contains(&DiagnosticCode::ManifestShape));
        // The report lists exactly which selectors collided, not just that more than one was present.
        assert!(
            messages(parse(&text)).iter().any(|m| {
                m.contains("`branch`") && m.contains("`tag`") && m.contains("`revision`")
            }),
            "the conflicting-selector report must name each declared selector"
        );
    }

    #[test]
    fn rejects_an_empty_tag() {
        let text = skill_git(
            r#"          url "https://example.com/r"
          tag ""
          path "s/example""#,
        );
        assert!(codes(parse(&text)).contains(&DiagnosticCode::ManifestShape));
    }

    #[test]
    fn rejects_a_tag_that_looks_like_a_git_option() {
        let text = skill_git(
            r#"          url "https://example.com/r"
          tag "--upload-pack=touch /tmp/pwned"
          path "s/example""#,
        );
        assert!(codes(parse(&text)).contains(&DiagnosticCode::ManifestShape));
    }

    #[test]
    fn rejects_a_tag_containing_a_refspec_separator() {
        // The value is interpolated into `refs/tags/<tag>`, so a `:` would turn the refspec into a source:destination pair.
        let text = skill_git(
            r#"          url "https://example.com/r"
          tag "v1.0.0:refs/heads/main"
          path "s/example""#,
        );
        assert!(codes(parse(&text)).contains(&DiagnosticCode::ManifestShape));
    }

    #[test]
    fn rejects_an_already_qualified_tag() {
        // The resolver applies `refs/tags/` itself, so these would resolve `refs/tags/refs/...` and fail only at fetch time.
        for tag in ["refs/tags/v1.0.0", "refs/heads/main"] {
            let text = skill_git(&format!(
                r#"          url "https://example.com/r"
          tag "{tag}"
          path "s/example""#
            ));
            assert!(
                codes(parse(&text)).contains(&DiagnosticCode::ManifestShape),
                "an already-qualified tag `{tag}` must be rejected at parse time"
            );
        }
    }

    #[test]
    fn rejects_duplicate_git_fields() {
        for (field, duplicate) in [
            ("url", r#"url "https://example.com/other""#),
            ("branch", r#"branch "develop""#),
            ("path", r#"path "s/other""#),
        ] {
            let text = skill_git(&format!(
                r#"          url "https://example.com/r"
          branch "main"
          path "s/example"
          {duplicate}"#
            ));
            assert!(
                codes(parse(&text)).contains(&DiagnosticCode::ManifestShape),
                "duplicate `{field}` must be rejected"
            );
        }

        // A duplicate `revision` is checked with a revision selector so the duplication is the only error.
        let text = skill_git(
            r#"          url "https://example.com/r"
          revision "468aac8caed5f0c3b859b8286968e2c78e2b8760"
          revision "468aac8caed5f0c3b859b8286968e2c78e2b8760"
          path "s/example""#,
        );
        assert!(codes(parse(&text)).contains(&DiagnosticCode::ManifestShape));

        // A duplicate `tag` is likewise checked with a tag selector so the duplication is the only error.
        let text = skill_git(
            r#"          url "https://example.com/r"
          tag "v1.0.0"
          tag "v1.0.0"
          path "s/example""#,
        );
        assert!(codes(parse(&text)).contains(&DiagnosticCode::ManifestShape));
    }

    #[test]
    fn rejects_non_canonical_git_revisions() {
        for revision in [
            "468aac8",                                   // abbreviated
            "468AAC8CAED5F0C3B859B8286968E2C78E2B8760",  // uppercase
            " 468aac8caed5f0c3b859b8286968e2c78e2b876",  // whitespace-padded
            "468aac8caed5f0c3b859b8286968e2c78e2b8760a", // too long
            // 64-char SHA-256 object id
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855",
            "v1.0.0", // tag
            "HEAD",   // symbolic ref
            "main~3", // relative revspec
        ] {
            let text = skill_git(&format!(
                r#"          url "https://example.com/r"
          revision "{revision}"
          path "s/example""#
            ));
            assert!(
                codes(parse(&text)).contains(&DiagnosticCode::InvalidRevision),
                "revision `{revision}` must be rejected"
            );
        }
    }

    #[test]
    fn rejects_unknown_field_inside_a_git_block() {
        let text = skill_git(
            r#"          url "https://example.com/r"
          branch "main"
          path "s/example"
          depth "1""#,
        );
        assert!(codes(parse(&text)).contains(&DiagnosticCode::UnsupportedSourceReference));
    }

    #[test]
    fn rejects_source_without_reference_block() {
        let text = r#"
enozunu config-version=1 {
  provider {
    skills {
      skill "a" {}
    }
  }
  consumer { claude {} }
}
"#;
        assert!(codes(parse(text)).contains(&DiagnosticCode::ManifestShape));
    }

    #[test]
    fn rejects_source_with_both_git_and_local() {
        let text = r#"
enozunu config-version=1 {
  provider {
    skills {
      skill "a" {
        git { url "https://example.com/r"; branch "main"; path "p" }
        local { path "../p" }
      }
    }
  }
  consumer { claude {} }
}
"#;
        assert!(codes(parse(text)).contains(&DiagnosticCode::ManifestShape));
    }

    #[test]
    fn rejects_source_with_multiple_git_blocks() {
        let text = r#"
enozunu config-version=1 {
  provider {
    skills {
      skill "a" {
        git { url "https://example.com/r"; branch "main"; path "p" }
        git { url "https://example.com/r"; branch "main"; path "q" }
      }
    }
  }
  consumer { claude {} }
}
"#;
        assert!(codes(parse(text)).contains(&DiagnosticCode::ManifestShape));
    }

    #[test]
    fn rejects_source_with_multiple_local_blocks() {
        let text = r#"
enozunu config-version=1 {
  provider {
    skills {
      skill "a" {
        local { path "../p" }
        local { path "../q" }
      }
    }
  }
  consumer { claude {} }
}
"#;
        assert!(codes(parse(text)).contains(&DiagnosticCode::ManifestShape));
    }

    #[test]
    fn rejects_unsupported_source_reference_block() {
        let text = r#"
enozunu config-version=1 {
  provider {
    skills {
      skill "a" { svn { path "p" } }
    }
  }
  consumer { claude {} }
}
"#;
        assert!(codes(parse(text)).contains(&DiagnosticCode::UnsupportedSourceReference));
    }

    #[test]
    fn rejects_pre_block_flat_reference_form() {
        let text = r#"
enozunu config-version=1 {
  provider {
    skills {
      skill "a" {
        git "https://example.com/r"
        branch "main"
        path "p"
      }
    }
  }
  consumer { claude {} }
}
"#;
        let codes = codes(parse(text));
        // `branch` and `path` outside a block are reported as unsupported, and the argument-carrying `git` node as a shape error.
        assert!(codes.contains(&DiagnosticCode::UnsupportedSourceReference));
        assert!(codes.contains(&DiagnosticCode::ManifestShape));
    }

    #[test]
    fn rejects_traversal_git_source_path() {
        let text = r#"
enozunu config-version=1 {
  provider {
    skills {
      skill "a" { git { url "https://example.com/r"; branch "main"; path "../escape" } }
    }
  }
  consumer { claude {} }
}
"#;
        assert!(codes(parse(text)).contains(&DiagnosticCode::UnsafePath));
    }

    #[test]
    fn rejects_unsafe_source_name() {
        let text = r#"
enozunu config-version=1 {
  provider {
    skills {
      skill "../evil" { git { url "https://example.com/r"; branch "main"; path "p" } }
    }
  }
  consumer { claude {} }
}
"#;
        assert!(codes(parse(text)).contains(&DiagnosticCode::InvalidName));
    }

    #[test]
    fn rejects_branch_that_looks_like_a_git_option() {
        let text = r#"
enozunu config-version=1 {
  provider {
    skills {
      skill "a" { git { url "https://example.com/r"; branch "--upload-pack=evil"; path "p" } }
    }
  }
  consumer { claude { use-skills "a" } }
}
"#;
        assert!(codes(parse(text)).contains(&DiagnosticCode::ManifestShape));
    }

    #[test]
    fn rejects_git_url_that_looks_like_a_git_option() {
        let text = r#"
enozunu config-version=1 {
  provider {
    skills {
      skill "a" { git { url "--upload-pack=evil"; branch "main"; path "p" } }
    }
  }
  consumer { claude { use-skills "a" } }
}
"#;
        assert!(codes(parse(text)).contains(&DiagnosticCode::ManifestShape));
    }

    #[test]
    fn accepts_source_path_outside_dot_claude() {
        let text = r#"
enozunu config-version=1 {
  provider {
    skills {
      skill "a" { git { url "https://example.com/r"; branch "main"; path "anywhere/else" } }
    }
  }
  consumer { claude { use-skills "a" } }
}
"#;
        assert!(parse(text).is_ok());
    }

    #[test]
    fn accepts_local_path_with_parent_segments() {
        let text = r#"
enozunu config-version=1 {
  provider {
    skills {
      skill "a" { local { path "../../sibling/skills/a" } }
    }
  }
  consumer { claude { use-skills "a" } }
}
"#;
        assert!(parse(text).is_ok());
    }

    #[test]
    fn rejects_absolute_local_path() {
        let text = r#"
enozunu config-version=1 {
  provider {
    skills {
      skill "a" { local { path "/etc/skills/a" } }
    }
  }
  consumer { claude { use-skills "a" } }
}
"#;
        assert!(codes(parse(text)).contains(&DiagnosticCode::UnsupportedSourceReference));
    }

    #[test]
    fn rejects_windows_style_absolute_local_paths() {
        for path in [r"C:/skills/a", r"C:\skills\a", r"\\server\share\a"] {
            // KDL strings escape `\` as `\\`.
            let kdl_path = path.replace('\\', "\\\\");
            let text = format!(
                r#"
enozunu config-version=1 {{
  provider {{
    skills {{
      skill "a" {{ local {{ path "{kdl_path}" }} }}
    }}
  }}
  consumer {{ claude {{ use-skills "a" }} }}
}}
"#
            );
            assert!(
                codes(parse(&text)).contains(&DiagnosticCode::UnsupportedSourceReference),
                "path {path} must be rejected as absolute"
            );
        }
    }

    #[test]
    fn rejects_local_block_missing_path() {
        let text = r#"
enozunu config-version=1 {
  provider {
    skills {
      skill "a" { local {} }
    }
  }
  consumer { claude {} }
}
"#;
        assert!(codes(parse(text)).contains(&DiagnosticCode::ManifestShape));
    }

    #[test]
    fn rejects_unsupported_field_inside_local_block() {
        let text = r#"
enozunu config-version=1 {
  provider {
    skills {
      skill "a" { local { path "../p"; branch "main" } }
    }
  }
  consumer { claude {} }
}
"#;
        assert!(codes(parse(text)).contains(&DiagnosticCode::UnsupportedSourceReference));
    }

    /// Wraps `provider.instructions` children and consumer children in a manifest declaring skill `a`, so tests exercise instruction and `when` parsing together.
    fn manifest_with_instructions(instructions_body: &str, claude_body: &str) -> String {
        format!(
            r#"
enozunu config-version=1 {{
  provider {{
    skills {{
      skill "a" {{ git {{ url "https://example.com/r"; branch "main"; path "s/a" }} }}
    }}
    instructions {{
{instructions_body}
    }}
  }}
  consumer {{
    claude {{
{claude_body}
    }}
  }}
}}
"#
        )
    }

    fn instruction_references(manifest: &Manifest, ai: TargetAi) -> Vec<SourceReference> {
        let declared = manifest.provider.instructions.get(ai);
        declared
            .expect("the target declares an instruction")
            .sources
            .iter()
            .map(|s| s.reference.clone())
            .collect()
    }

    fn local(path: &str) -> SourceReference {
        SourceReference::Local {
            path: path.to_owned(),
        }
    }

    const CLAUDE_LOCAL_INSTRUCTION: &str = r#"      claude { local { path "CLAUDE.base.md" } }"#;

    #[test]
    fn parses_instruction_sources_per_target() {
        let text = r#"
enozunu config-version=1 {
  provider {
    instructions {
      claude { git { url "https://example.com/r"; branch "main"; path "instructions/CLAUDE.base.md" } }
      codex { local { path "AGENTS.base.md" } }
    }
  }
  consumer { claude {} }
}
"#;
        let manifest = parse(text).unwrap();
        assert_eq!(
            instruction_references(&manifest, TargetAi::Claude),
            [SourceReference::Git {
                url: "https://example.com/r".to_owned(),
                selector: GitSelector::Branch("main".to_owned()),
                path: "instructions/CLAUDE.base.md".to_owned(),
            }]
        );
        assert_eq!(
            instruction_references(&manifest, TargetAi::Codex),
            [SourceReference::Local {
                path: "AGENTS.base.md".to_owned(),
            }]
        );
    }

    #[test]
    fn parses_an_instruction_gist_with_the_file_shaped_contract() {
        let text = manifest_with_instructions(
            r#"      claude {
        gist {
          id "2decf6c462d9b4418f2"
          revision "468aac8caed5f0c3b859b8286968e2c78e2b8760"
          file "CLAUDE.base.md"
        }
      }"#,
            r#"      use-skills "a""#,
        );
        let manifest = parse(&text).unwrap();
        let Some(SourceReference::Gist { selector, .. }) = manifest
            .provider
            .instructions
            .claude
            .as_ref()
            .map(|s| &s.sources[0].reference)
        else {
            panic!("expected a gist instruction source");
        };
        assert_eq!(
            selector,
            &GistArtifactSelector::File {
                path: "CLAUDE.base.md".to_owned()
            }
        );
    }

    #[test]
    fn reports_an_instruction_gist_missing_file_as_instruction_not_agent() {
        // The file-shaped contract is shared with agents, but the report must name the actual kind.
        let text = manifest_with_instructions(
            r#"      claude {
        gist {
          id "2decf6c462d9b4418f2"
          revision "468aac8caed5f0c3b859b8286968e2c78e2b8760"
        }
      }"#,
            r#"      use-skills "a""#,
        );
        let messages = messages(parse(&text));
        assert!(
            messages
                .iter()
                .any(|m| m.contains("instruction `claude`") && m.contains("`file`")),
            "missing `file` must be reported for `instruction `claude``: {messages:?}"
        );
        assert!(
            messages.iter().all(|m| !m.contains("agent `")),
            "an instruction failure must not be reported as an agent's: {messages:?}"
        );
    }

    #[test]
    fn rejects_a_duplicate_instructions_block() {
        let text = r#"
enozunu config-version=1 {
  provider {
    instructions { claude { local { path "a.md" } } }
    instructions { codex { local { path "b.md" } } }
  }
  consumer { claude {} }
}
"#;
        assert!(codes(parse(text)).contains(&DiagnosticCode::ManifestShape));
    }

    #[test]
    fn rejects_a_duplicate_instruction_target() {
        let text = manifest_with_instructions(
            r#"      claude { local { path "a.md" } }
      claude { local { path "b.md" } }"#,
            "",
        );
        assert!(codes(parse(&text)).contains(&DiagnosticCode::ManifestShape));
    }

    #[test]
    fn rejects_an_unknown_instruction_target() {
        let text = manifest_with_instructions(r#"      gemini { local { path "a.md" } }"#, "");
        assert!(codes(parse(&text)).contains(&DiagnosticCode::UnsupportedConsumer));
    }

    #[test]
    fn rejects_arguments_on_instruction_nodes() {
        for body in [r#"      claude "x" { local { path "a.md" } }"#] {
            let text = manifest_with_instructions(body, "");
            assert!(
                codes(parse(&text)).contains(&DiagnosticCode::ManifestShape),
                "instruction node argument must be rejected: {body}"
            );
        }
    }

    #[test]
    fn rejects_the_removed_instruction_same_as_alias_with_a_migration_hint() {
        // The migration wording is pinned by e2e/validate_use_same.repor; every `same-as` variant on an instruction target yields a configuration error and resolves to no source.
        for codex_body in [
            r#"      codex same-as="provider.instructions.claude""#,
            r#"      codex same-as="provider.instructions.claude" {
        local { path "AGENTS.base.md" }
      }"#,
            r#"      codex "x" same-as="provider.instructions.claude""#,
            r#"      codex same-as=1"#,
        ] {
            let text = manifest_with_instructions(
                &format!("      claude {{ local {{ path \"CLAUDE.base.md\" }} }}\n{codex_body}"),
                "",
            );
            let codes = codes(parse(&text));
            assert!(
                codes.contains(&DiagnosticCode::ManifestShape),
                "`{codex_body}` must be rejected: {codes:?}"
            );
        }
    }

    #[test]
    fn resolves_use_same_instruction_to_the_referenced_source() {
        let text = manifest_with_instructions(
            r#"      claude { git { url "https://example.com/r"; branch "main"; path "instructions/base.md" } }
      codex {
        use-same-instruction "claude"
      }"#,
            "",
        );
        let manifest = parse(&text).unwrap();
        // The referencing target reuses the referenced declaration's source reference itself, not a copy re-derived from its own context.
        assert_eq!(
            manifest.provider.instructions.get(TargetAi::Codex),
            manifest.provider.instructions.get(TargetAi::Claude)
        );
        assert!(
            manifest
                .provider
                .instructions
                .get(TargetAi::Codex)
                .is_some()
        );
    }

    #[test]
    fn resolves_use_same_instruction_declared_before_its_referent() {
        let text = manifest_with_instructions(
            r#"      claude {
        use-same-instruction "codex"
      }
      codex { local { path "AGENTS.base.md" } }"#,
            "",
        );
        let manifest = parse(&text).unwrap();
        assert_eq!(
            instruction_references(&manifest, TargetAi::Claude),
            [local("AGENTS.base.md")]
        );
    }

    #[test]
    fn rejects_use_same_instruction_referencing_an_undeclared_target() {
        // Diagnostic wording is pinned by e2e/validate_use_same.repor; unit tests assert the code only.
        let text = manifest_with_instructions(
            r#"      codex {
        use-same-instruction "claude"
      }"#,
            "",
        );
        assert_eq!(codes(parse(&text)), [DiagnosticCode::ManifestShape]);
    }

    #[test]
    fn rejects_a_self_referential_use_same_instruction() {
        let text = manifest_with_instructions(
            r#"      claude {
        use-same-instruction "claude"
      }"#,
            "",
        );
        assert_eq!(codes(parse(&text)), [DiagnosticCode::ManifestShape]);
    }

    #[test]
    fn rejects_a_use_same_instruction_reference_cycle() {
        let text = manifest_with_instructions(
            r#"      claude {
        use-same-instruction "codex"
      }
      codex {
        use-same-instruction "claude"
      }"#,
            "",
        );
        // Memoization reports the cycle once, so the manifest yields exactly one diagnostic.
        assert_eq!(codes(parse(&text)), [DiagnosticCode::ManifestShape]);
    }

    #[test]
    fn keeps_mixed_instruction_sources_in_declaration_order() {
        let text = manifest_with_instructions(
            r#"      claude {
        local { path "b.md" }
        git { url "https://example.com/r"; branch "main"; path "a.md" }
        gist { id "2decf6c462d9b4418f2"; revision "468aac8caed5f0c3b859b8286968e2c78e2b8760"; file "c.md" }
        local { path "a.md" }
      }"#,
            "",
        );
        let described: Vec<String> =
            instruction_references(&parse(&text).unwrap(), TargetAi::Claude)
                .iter()
                .map(SourceReference::describe)
                .collect();
        assert_eq!(
            described,
            [
                "local `b.md`",
                "git `https://example.com/r` branch `main` path `a.md`",
                "gist `2decf6c462d9b4418f2` revision `468aac8caed5f0c3b859b8286968e2c78e2b8760` file `c.md`",
                "local `a.md`",
            ]
        );
    }

    #[test]
    fn expands_use_same_instruction_at_its_position_each_time_it_appears() {
        let text = manifest_with_instructions(
            r#"      codex {
        local { path "first.md" }
        use-same-instruction "claude"
        local { path "between.md" }
        use-same-instruction "claude"
      }
      claude { local { path "a.md" }; local { path "b.md" } }"#,
            "",
        );
        let manifest = parse(&text).unwrap();
        assert_eq!(
            instruction_references(&manifest, TargetAi::Codex),
            ["first.md", "a.md", "b.md", "between.md", "a.md", "b.md"].map(local)
        );
        assert_eq!(
            instruction_references(&manifest, TargetAi::Claude),
            ["a.md", "b.md"].map(local)
        );
    }

    #[test]
    fn rejects_an_instruction_target_without_sources() {
        for body in ["      claude", "      claude {}"] {
            assert_eq!(
                codes(parse(&manifest_with_instructions(body, ""))),
                [DiagnosticCode::ManifestShape],
                "`{body}`"
            );
        }
    }

    #[test]
    fn reports_every_invalid_node_of_an_instruction_list_by_position() {
        let text = manifest_with_instructions(
            r#"      claude {
        local {}
        local { path "ok.md" }
        bogus {}
      }"#,
            "",
        );
        let messages: Vec<String> = parse(&text)
            .unwrap_err()
            .into_iter()
            .map(|d| d.message)
            .collect();
        assert_eq!(messages.len(), 2, "{messages:?}");
        assert!(messages[0].contains("instruction `claude` (node #1)"));
        assert!(messages[1].contains("instruction `claude` (node #3)"));
    }

    fn warnings(instructions_body: &str) -> Vec<String> {
        parse(&manifest_with_instructions(instructions_body, ""))
            .unwrap()
            .warnings()
            .iter()
            .map(|w| w.to_string())
            .collect()
    }

    #[test]
    fn warns_once_per_repeated_reference_naming_every_position() {
        assert_eq!(
            warnings(
                r#"      claude {
        local { path "a.md" }
        git { url "https://example.com/r"; branch "main"; path "g.md" }
        local { path "a.md" }
        local { path "a.md" }
        git { url "https://example.com/r"; branch "main"; path "g.md" }
        gist { id "2decf6c462d9b4418f2"; revision "468aac8caed5f0c3b859b8286968e2c78e2b8760"; file "a.md" }
        gist { id "2decf6c462d9b4418f2"; revision "468aac8caed5f0c3b859b8286968e2c78e2b8760"; file "a.md" }
      }"#
            ),
            [
                "warning[duplicate-instruction-source]: instruction `claude`: sources #1, #3 and #4 are the same reference (local `a.md`); the document is included more than once",
                "warning[duplicate-instruction-source]: instruction `claude`: sources #2 and #5 are the same reference (git `https://example.com/r` branch `main` path `g.md`); the document is included more than once",
                "warning[duplicate-instruction-source]: instruction `claude`: sources #6 and #7 are the same reference (gist `2decf6c462d9b4418f2` revision `468aac8caed5f0c3b859b8286968e2c78e2b8760` file `a.md`); the document is included more than once",
            ]
        );
    }

    #[test]
    fn does_not_warn_about_references_that_differ_in_any_field() {
        assert_eq!(
            warnings(
                r#"      claude {
        git { url "https://example.com/r"; branch "main"; path "a.md" }
        git { url "https://example.com/r"; tag "main"; path "a.md" }
        git { url "https://example.com/r"; branch "main"; path "b.md" }
        git { url "https://example.com/other"; branch "main"; path "a.md" }
        local { path "a.md" }
        local { path "./a.md" }
        gist { id "2decf6c462d9b4418f2"; revision "468aac8caed5f0c3b859b8286968e2c78e2b8760"; file "a.md" }
        gist { id "2decf6c462d9b4418f2"; revision "468aac8caed5f0c3b859b8286968e2c78e2b8760"; file "b.md" }
        gist { id "2decf6c462d9b4418f2"; revision "0123456789abcdef0123456789abcdef01234567"; file "a.md" }
        gist { id "aaaaaaaaaaaaaaaaaaaa"; revision "468aac8caed5f0c3b859b8286968e2c78e2b8760"; file "a.md" }
      }"#
            ),
            Vec::<String>::new()
        );
    }

    #[test]
    fn does_not_warn_about_a_target_that_is_not_generated() {
        // Only `consumer.claude` is declared, so the repeated Codex sources are never composed.
        assert_eq!(
            warnings(r#"      codex { local { path "a.md" }; local { path "a.md" } }"#),
            Vec::<String>::new()
        );
    }

    #[test]
    fn rejects_use_same_instruction_shape_violations() {
        for body in [
            r#"      codex {
        use-same-instruction
      }"#,
            r#"      codex {
        use-same-instruction "claude" "claude"
      }"#,
            r#"      codex {
        use-same-instruction 5
      }"#,
            r#"      codex {
        use-same-instruction target="claude"
      }"#,
            r#"      codex {
        use-same-instruction "claude" {
          local { path "AGENTS.base.md" }
        }
      }"#,
            r#"      codex {
        use-same-instruction "gemini"
      }"#,
        ] {
            let text = manifest_with_instructions(
                &format!("      claude {{ local {{ path \"CLAUDE.base.md\" }} }}\n{body}"),
                "",
            );
            let codes = codes(parse(&text));
            assert!(
                codes.contains(&DiagnosticCode::ManifestShape),
                "`{body}` must be rejected: {codes:?}"
            );
        }
    }

    #[test]
    fn a_use_same_instruction_to_a_malformed_referent_adds_no_second_error() {
        // The referenced declaration's own parse failure is the only diagnostic; the reference resolves to no source without a misleading "not declared" report.
        let text = manifest_with_instructions(
            r#"      claude { bogus {} }
      codex {
        use-same-instruction "claude"
      }"#,
            "",
        );
        let diags = parse(&text).unwrap_err();
        assert!(
            diags
                .iter()
                .all(|d| !d.message.contains("use-same-instruction")),
            "{diags:?}"
        );
    }

    /// Wraps `consumer.claude` and `consumer.codex` bodies in a manifest declaring skills `a` / `b`, agent `x`, and both instruction sources, so `use-same-*` tests exercise both targets against one provider pool without tripping reference or `when` validation.
    fn consumer_targets(claude_body: &str, codex_body: &str) -> String {
        format!(
            r#"
enozunu config-version=1 {{
  provider {{
    skills {{
      skill "a" {{ git {{ url "https://example.com/r"; branch "main"; path "s/a" }} }}
      skill "b" {{ git {{ url "https://example.com/r"; branch "main"; path "s/b" }} }}
    }}
    agents {{
      agent "x" {{ git {{ url "https://example.com/r"; branch "main"; path "a/x.md" }} }}
    }}
    instructions {{
      claude {{ local {{ path "CLAUDE.base.md" }} }}
      codex {{ local {{ path "AGENTS.base.md" }} }}
    }}
  }}
  consumer {{
    claude {{
{claude_body}
    }}
    codex {{
{codex_body}
    }}
  }}
}}
"#
        )
    }

    #[test]
    fn rejects_the_removed_use_skills_same_as_alias_with_a_migration_hint() {
        // The migration wording is pinned by e2e/validate_use_same.repor; this asserts the removed alias yields exactly one configuration error and nothing resolves from it.
        let text = consumer_targets(
            r#"      use-skills "a""#,
            r#"      use-skills same-as="consumer.claude.use-skills""#,
        );
        assert_eq!(codes(parse(&text)), [DiagnosticCode::ManifestShape]);
    }

    #[test]
    fn expands_use_same_skills_at_its_declaration_position() {
        let text = consumer_targets(
            r#"      use-skills "a" "b""#,
            r#"      use-skills "b"
      use-same-skills "claude"
      use-skills "a""#,
        );
        let manifest = parse(&text).unwrap();
        let codex = manifest.consumer.codex.as_ref().unwrap();
        // The expansion replaces the `use-same-skills` node in place, so the referenced sequence lands between the local selections.
        assert_eq!(skill_names(codex), ["b", "a", "b", "a"]);
    }

    #[test]
    fn expands_use_same_skills_declared_before_its_referent() {
        // The claude block references the codex block declared after it, so resolution must be independent of sibling order.
        let text = consumer_targets(
            r#"      use-same-skills "codex""#,
            r#"      use-skills "a""#,
        );
        let manifest = parse(&text).unwrap();
        assert_eq!(
            skill_names(manifest.consumer.claude.as_ref().unwrap()),
            ["a"]
        );
    }

    #[test]
    fn expands_repeated_use_same_skills_nodes_keeping_duplicates() {
        let text = consumer_targets(
            r#"      use-skills "a""#,
            r#"      use-same-skills "claude"
      use-skills "b"
      use-same-skills "claude""#,
        );
        let manifest = parse(&text).unwrap();
        let codex = manifest.consumer.codex.as_ref().unwrap();
        assert_eq!(skill_names(codex), ["a", "b", "a"]);
    }

    #[test]
    fn expands_use_same_skills_preserving_when_rules_per_declaration() {
        let text = consumer_targets(
            r#"      use-skills "a" {
        when "before completion"
      }"#,
            r#"      use-same-skills "claude"
      use-skills "a" {
        when "after implementation"
      }"#,
        );
        let manifest = parse(&text).unwrap();
        let codex = manifest.consumer.codex.as_ref().unwrap();
        // Both declarations of `a` stay separate, each with its own `when`; nothing folds them into one usage.
        assert_eq!(
            codex.use_skills,
            [
                SkillUsage {
                    name: "a".to_owned(),
                    whens: vec!["before completion".to_owned()],
                },
                SkillUsage {
                    name: "a".to_owned(),
                    whens: vec!["after implementation".to_owned()],
                },
            ]
        );
    }

    #[test]
    fn expands_an_empty_referenced_use_skills_as_a_no_op() {
        let text = consumer_targets(
            "",
            r#"      use-same-skills "claude"
      use-skills "a""#,
        );
        let manifest = parse(&text).unwrap();
        assert_eq!(
            skill_names(manifest.consumer.codex.as_ref().unwrap()),
            ["a"]
        );
    }

    #[test]
    fn rejects_use_same_skills_referencing_an_undeclared_consumer() {
        let text = r#"
enozunu config-version=1 {
  provider {
    skills {
      skill "a" { git { url "https://example.com/r"; branch "main"; path "s/a" } }
    }
  }
  consumer {
    codex {
      use-same-skills "claude"
    }
  }
}
"#;
        // Unit tests assert only the diagnostic code; the user-visible wording of each `use-same-*` diagnostic is pinned by e2e/validate_use_same.repor.
        assert_eq!(codes(parse(text)), [DiagnosticCode::ManifestShape]);
    }

    #[test]
    fn rejects_a_self_referential_use_same_skills() {
        let text = consumer_targets(r#"      use-same-skills "claude""#, "");
        assert_eq!(codes(parse(&text)), [DiagnosticCode::ManifestShape]);
    }

    #[test]
    fn rejects_a_use_same_skills_reference_cycle() {
        let text = consumer_targets(
            r#"      use-same-skills "codex""#,
            r#"      use-same-skills "claude""#,
        );
        // Memoization reports the cycle once, so the manifest yields exactly one diagnostic.
        assert_eq!(codes(parse(&text)), [DiagnosticCode::ManifestShape]);
    }

    #[test]
    fn rejects_use_same_skills_shape_violations() {
        for body in [
            r#"      use-same-skills"#,
            r#"      use-same-skills "claude" "claude""#,
            r#"      use-same-skills 5"#,
            r#"      use-same-skills target="claude""#,
            r#"      use-same-skills "claude" {
        when "reviewing code"
      }"#,
            r#"      use-same-skills "gemini""#,
        ] {
            let text = consumer_targets(r#"      use-skills "a""#, body);
            let codes = codes(parse(&text));
            assert!(
                codes.contains(&DiagnosticCode::ManifestShape),
                "`{body}` must be rejected: {codes:?}"
            );
        }
    }

    #[test]
    fn validates_provider_references_of_expanded_use_same_skills() {
        // Claude references a Skill missing from the provider pool; the expansion must fail codex's reference validation too, not just claude's.
        let text = r#"
enozunu config-version=1 {
  provider {
    skills {
      skill "a" { git { url "https://example.com/r"; branch "main"; path "s/a" } }
    }
  }
  consumer {
    claude {
      use-skills "missing"
    }
    codex {
      use-same-skills "claude"
    }
  }
}
"#;
        let diags = parse(text).unwrap_err();
        let unknown: Vec<_> = diags
            .iter()
            .filter(|d| d.code == DiagnosticCode::UnknownSourceReference)
            .collect();
        assert_eq!(unknown.len(), 2, "{diags:?}");
    }

    #[test]
    fn use_same_skills_carries_when_rules_into_the_when_instruction_requirement() {
        // Claude's selection carries a `when`, so the codex expansion inherits it and codex must declare its own instruction source.
        let text = r#"
enozunu config-version=1 {
  provider {
    skills {
      skill "a" { git { url "https://example.com/r"; branch "main"; path "s/a" } }
    }
    instructions {
      claude { local { path "CLAUDE.base.md" } }
    }
  }
  consumer {
    claude {
      use-skills "a" {
        when "reviewing code"
      }
    }
    codex {
      use-same-skills "claude"
    }
  }
}
"#;
        let messages = messages(parse(text));
        assert!(
            messages
                .iter()
                .any(|m| m.contains("`provider.instructions.codex` is not declared")),
            "{messages:?}"
        );
    }

    #[test]
    fn expands_use_same_agents_at_its_declaration_position() {
        let text = consumer_targets(
            r#"      use-agents "x""#,
            r#"      use-agents "x"
      use-same-agents "claude"
      use-agents "x""#,
        );
        let manifest = parse(&text).unwrap();
        let codex = manifest.consumer.codex.as_ref().unwrap();
        assert_eq!(codex.use_agents, ["x", "x", "x"]);
    }

    #[test]
    fn expands_use_same_agents_independently_of_use_same_skills() {
        // Skills and agents are separate reference graphs: codex reuses claude's agents while declaring its own skills, and neither leaks into the other.
        let text = consumer_targets(
            r#"      use-skills "a"
      use-agents "x""#,
            r#"      use-same-agents "claude"
      use-skills "b""#,
        );
        let manifest = parse(&text).unwrap();
        let codex = manifest.consumer.codex.as_ref().unwrap();
        assert_eq!(skill_names(codex), ["b"]);
        assert_eq!(codex.use_agents, ["x"]);
    }

    #[test]
    fn rejects_use_same_agents_referencing_an_undeclared_consumer() {
        let text = r#"
enozunu config-version=1 {
  provider {
    agents {
      agent "x" { git { url "https://example.com/r"; branch "main"; path "a/x.md" } }
    }
  }
  consumer {
    codex {
      use-same-agents "claude"
    }
  }
}
"#;
        assert_eq!(codes(parse(text)), [DiagnosticCode::ManifestShape]);
    }

    #[test]
    fn rejects_a_self_referential_use_same_agents() {
        let text = consumer_targets(r#"      use-same-agents "claude""#, "");
        assert_eq!(codes(parse(&text)), [DiagnosticCode::ManifestShape]);
    }

    #[test]
    fn rejects_a_use_same_agents_reference_cycle() {
        let text = consumer_targets(
            r#"      use-same-agents "codex""#,
            r#"      use-same-agents "claude""#,
        );
        assert_eq!(codes(parse(&text)), [DiagnosticCode::ManifestShape]);
    }

    #[test]
    fn a_use_same_skills_cycle_does_not_reject_use_same_agents() {
        // Cycle detection runs per logical value: the skills cycle is the single diagnostic, while claude's valid agents expansion resolves without one.
        let text = consumer_targets(
            r#"      use-same-skills "codex"
      use-same-agents "codex""#,
            r#"      use-same-skills "claude"
      use-agents "x""#,
        );
        assert_eq!(codes(parse(&text)), [DiagnosticCode::ManifestShape]);
    }

    #[test]
    fn parses_a_use_skills_block_with_multiple_whens_in_order() {
        let text = manifest_with_instructions(
            CLAUDE_LOCAL_INSTRUCTION,
            r#"      use-skills "a" {
        when "updating documentation"
        when "writing or modifying code comments"
      }"#,
        );
        let manifest = parse(&text).unwrap();
        let claude = manifest.consumer.claude.as_ref().unwrap();
        assert_eq!(
            claude.use_skills,
            [SkillUsage {
                name: "a".to_owned(),
                whens: vec![
                    "updating documentation".to_owned(),
                    "writing or modifying code comments".to_owned(),
                ],
            }]
        );
    }

    #[test]
    fn rejects_a_use_skills_block_naming_zero_or_multiple_skills() {
        for selection in [
            r#"      use-skills { when "x" }"#,
            r#"      use-skills "a" "a2" { when "x" }"#,
        ] {
            let text = manifest_with_instructions(CLAUDE_LOCAL_INSTRUCTION, selection);
            assert!(
                codes(parse(&text)).contains(&DiagnosticCode::ManifestShape),
                "block form with wrong name count must be rejected: {selection}"
            );
        }
    }

    #[test]
    fn rejects_a_use_skills_block_without_a_when() {
        let text =
            manifest_with_instructions(CLAUDE_LOCAL_INSTRUCTION, r#"      use-skills "a" {}"#);
        assert!(codes(parse(&text)).contains(&DiagnosticCode::ManifestShape));
    }

    #[test]
    fn rejects_an_unknown_node_inside_a_use_skills_block() {
        let text = manifest_with_instructions(
            CLAUDE_LOCAL_INSTRUCTION,
            r#"      use-skills "a" { condition "x" }"#,
        );
        assert!(codes(parse(&text)).contains(&DiagnosticCode::ManifestShape));
    }

    #[test]
    fn rejects_use_skills_properties_in_both_forms() {
        for selection in [
            r#"      use-skills skill="a""#,
            r#"      use-skills "a" priority="high" { when "x" }"#,
        ] {
            let text = manifest_with_instructions(CLAUDE_LOCAL_INSTRUCTION, selection);
            assert!(
                codes(parse(&text)).contains(&DiagnosticCode::ManifestShape),
                "use-skills property must be rejected: {selection}"
            );
        }
    }

    #[test]
    fn rejects_a_blockless_use_skills_without_names() {
        let text = manifest_with_instructions(CLAUDE_LOCAL_INSTRUCTION, r#"      use-skills"#);
        assert!(codes(parse(&text)).contains(&DiagnosticCode::ManifestShape));
    }

    #[test]
    fn rejects_when_contract_violations() {
        for when in [
            r#"when"#,                    // no argument
            r#"when "x" "y""#,            // two arguments
            r#"when 1"#,                  // non-string
            r#"when """#,                 // empty
            r#"when "   ""#,              // whitespace-only
            r#"when " padded""#,          // leading whitespace
            r#"when "padded ""#,          // trailing whitespace
            r#"when "multi\nline""#,      // LF
            r#"when "carriage\rreturn""#, // CR
            r#"when "x" lang="en""#,      // property
            r#"when "x" { nested "y" }"#, // children
        ] {
            let text = manifest_with_instructions(
                CLAUDE_LOCAL_INSTRUCTION,
                &format!(
                    r#"      use-skills "a" {{
        {when}
      }}"#
                ),
            );
            assert!(
                codes(parse(&text)).contains(&DiagnosticCode::ManifestShape),
                "`{when}` must be rejected"
            );
        }
    }

    #[test]
    fn rejects_when_rules_without_a_declared_instruction_source() {
        let text = manifest_with_instructions(
            "",
            r#"      use-skills "a" {
        when "updating documentation"
      }"#,
        );
        let messages = messages(parse(&text));
        assert!(
            messages
                .iter()
                .any(|m| m.contains("`provider.instructions.claude` is not declared")),
            "{messages:?}"
        );
    }

    #[test]
    fn accepts_instruction_sources_without_a_consumer() {
        // A declared source without a consumer stays unused, like an unselected Skill.
        let text = r#"
enozunu config-version=1 {
  provider {
    instructions { codex { local { path "AGENTS.base.md" } } }
  }
  consumer { claude {} }
}
"#;
        assert!(parse(text).is_ok());
    }

    #[test]
    fn keeps_declaration_order_across_blockless_and_block_forms() {
        let text = r#"
enozunu config-version=1 {
  provider {
    skills {
      skill "a" { git { url "https://example.com/r"; branch "main"; path "s/a" } }
      skill "b" { git { url "https://example.com/r"; branch "main"; path "s/b" } }
      skill "c" { git { url "https://example.com/r"; branch "main"; path "s/c" } }
    }
    instructions { claude { local { path "CLAUDE.base.md" } } }
  }
  consumer {
    claude {
      use-skills "a"
      use-skills "b" { when "reviewing" }
      use-skills "c"
    }
  }
}
"#;
        let manifest = parse(text).unwrap();
        let claude = manifest.consumer.claude.as_ref().unwrap();
        assert_eq!(skill_names(claude), ["a", "b", "c"]);
        assert_eq!(claude.use_skills[1].whens, ["reviewing"]);
        assert!(claude.use_skills[0].whens.is_empty());
        assert!(claude.use_skills[2].whens.is_empty());
    }

    /// Wraps a `gist { ... }` block body in an agent declaration, without selecting it, so tests exercise gist parsing in isolation.
    fn agent_gist(gist_body: &str) -> String {
        format!(
            r#"
enozunu config-version=1 {{
  provider {{
    agents {{
      agent "reviewer" {{
        gist {{
{gist_body}
        }}
      }}
    }}
  }}
  consumer {{ claude {{}} }}
}}
"#
        )
    }

    #[test]
    fn parses_valid_gist_agent() {
        let text = r#"
enozunu config-version=1 {
  provider {
    agents {
      agent "shell-script-reviewer" {
        gist {
          id "2decf6c462d9b4418f2"
          revision "468aac8caed5f0c3b859b8286968e2c78e2b8760"
          file "shell-script-reviewer.md"
        }
      }
    }
  }
  consumer { claude { use-agents "shell-script-reviewer" } }
}
"#;
        let manifest = parse(text).unwrap();
        let SourceReference::Gist {
            id,
            revision,
            selector,
        } = &manifest.provider.agents[0].reference
        else {
            panic!("expected a gist source reference");
        };
        assert_eq!(id.as_str(), "2decf6c462d9b4418f2");
        assert_eq!(
            revision.as_str(),
            "468aac8caed5f0c3b859b8286968e2c78e2b8760"
        );
        assert_eq!(
            selector,
            &GistArtifactSelector::File {
                path: "shell-script-reviewer.md".to_owned()
            }
        );
    }

    /// Wraps a `gist { ... }` block body in a skill declaration, without selecting it, so tests exercise Skill Gist parsing in isolation.
    fn skill_gist(gist_body: &str) -> String {
        format!(
            r#"
enozunu config-version=1 {{
  provider {{
    skills {{
      skill "semantic-line-breaks" {{
        gist {{
{gist_body}
        }}
      }}
    }}
  }}
  consumer {{ claude {{}} }}
}}
"#
        )
    }

    #[test]
    fn parses_a_skill_gist_as_a_root_selector() {
        let text = skill_gist(
            r#"          id "2decf6c462d9b4418f2"
          revision "468aac8caed5f0c3b859b8286968e2c78e2b8760""#,
        );
        let manifest = parse(&text).unwrap();
        let SourceReference::Gist {
            id,
            revision,
            selector,
        } = &manifest.provider.skills[0].reference
        else {
            panic!("expected a gist source reference");
        };
        assert_eq!(id.as_str(), "2decf6c462d9b4418f2");
        assert_eq!(
            revision.as_str(),
            "468aac8caed5f0c3b859b8286968e2c78e2b8760"
        );
        assert_eq!(selector, &GistArtifactSelector::Root);
    }

    #[test]
    fn rejects_file_inside_a_skill_gist() {
        let text = skill_gist(
            r#"          id "2decf6c462d9b4418f2"
          revision "468aac8caed5f0c3b859b8286968e2c78e2b8760"
          file "a.md""#,
        );
        assert!(codes(parse(&text)).contains(&DiagnosticCode::UnsupportedSourceReference));
    }

    #[test]
    fn rejects_unknown_field_inside_a_skill_gist() {
        let text = skill_gist(
            r#"          id "2decf6c462d9b4418f2"
          revision "468aac8caed5f0c3b859b8286968e2c78e2b8760"
          owner "monalisa""#,
        );
        assert!(codes(parse(&text)).contains(&DiagnosticCode::UnsupportedSourceReference));
    }

    #[test]
    fn rejects_a_skill_gist_missing_a_required_field() {
        let text = skill_gist(r#"          id "2decf6c462d9b4418f2""#);
        assert!(codes(parse(&text)).contains(&DiagnosticCode::ManifestShape));
    }

    #[test]
    fn rejects_a_duplicate_skill_gist_field() {
        let text = skill_gist(
            r#"          id "2decf6c462d9b4418f2"
          revision "468aac8caed5f0c3b859b8286968e2c78e2b8760"
          revision "468aac8caed5f0c3b859b8286968e2c78e2b8760""#,
        );
        assert!(codes(parse(&text)).contains(&DiagnosticCode::ManifestShape));
    }

    #[test]
    fn rejects_a_skill_gist_combined_with_git() {
        let text = r#"
enozunu config-version=1 {
  provider {
    skills {
      skill "a" {
        gist {
          id "2decf6c462d9b4418f2"
          revision "468aac8caed5f0c3b859b8286968e2c78e2b8760"
        }
        git {
          url "https://example.com/r"
          branch "main"
          path "s/a"
        }
      }
    }
  }
  consumer { claude {} }
}
"#;
        assert!(codes(parse(text)).contains(&DiagnosticCode::ManifestShape));
    }

    #[test]
    fn rejects_gist_combined_with_git() {
        let text = r#"
enozunu config-version=1 {
  provider {
    agents {
      agent "reviewer" {
        gist {
          id "2decf6c462d9b4418f2"
          revision "468aac8caed5f0c3b859b8286968e2c78e2b8760"
          file "a.md"
        }
        git {
          url "https://example.com/r"
          branch "main"
          path "a.md"
        }
      }
    }
  }
  consumer { claude {} }
}
"#;
        assert!(codes(parse(text)).contains(&DiagnosticCode::ManifestShape));
    }

    #[test]
    fn rejects_multiple_gist_blocks() {
        let text = r#"
enozunu config-version=1 {
  provider {
    agents {
      agent "reviewer" {
        gist {
          id "2decf6c462d9b4418f2"
          revision "468aac8caed5f0c3b859b8286968e2c78e2b8760"
          file "a.md"
        }
        gist {
          id "2decf6c462d9b4418f2"
          revision "468aac8caed5f0c3b859b8286968e2c78e2b8760"
          file "b.md"
        }
      }
    }
  }
  consumer { claude {} }
}
"#;
        assert!(codes(parse(text)).contains(&DiagnosticCode::ManifestShape));
    }

    #[test]
    fn rejects_gist_missing_required_field() {
        let text = agent_gist(
            r#"          id "2decf6c462d9b4418f2"
          file "a.md""#,
        );
        assert!(codes(parse(&text)).contains(&DiagnosticCode::ManifestShape));
    }

    #[test]
    fn rejects_duplicate_gist_field() {
        let text = agent_gist(
            r#"          id "2decf6c462d9b4418f2"
          revision "468aac8caed5f0c3b859b8286968e2c78e2b8760"
          revision "468aac8caed5f0c3b859b8286968e2c78e2b8760"
          file "a.md""#,
        );
        assert!(codes(parse(&text)).contains(&DiagnosticCode::ManifestShape));
    }

    #[test]
    fn rejects_unknown_gist_field() {
        let text = agent_gist(
            r#"          id "2decf6c462d9b4418f2"
          revision "468aac8caed5f0c3b859b8286968e2c78e2b8760"
          file "a.md"
          owner "monalisa""#,
        );
        assert!(codes(parse(&text)).contains(&DiagnosticCode::UnsupportedSourceReference));
    }

    #[test]
    fn rejects_non_canonical_gist_id() {
        for id in ["2DECF6C462D9B4418F2", "2decf6c4%62d9", "not-hex", ""] {
            let text = agent_gist(&format!(
                r#"          id "{id}"
          revision "468aac8caed5f0c3b859b8286968e2c78e2b8760"
          file "a.md""#
            ));
            assert!(
                codes(parse(&text)).contains(&DiagnosticCode::InvalidGistId),
                "id `{id}` must be rejected"
            );
        }
    }

    #[test]
    fn rejects_unsupported_revision_forms() {
        for revision in [
            "468aac8",                                   // abbreviated
            "468AAC8CAED5F0C3B859B8286968E2C78E2B8760",  // uppercase
            "468aac8caed5f0c3b859b8286968e2c78e2b8760a", // too long
            // 64-char SHA-256 object id
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855",
            "main", // branch name
        ] {
            let text = agent_gist(&format!(
                r#"          id "2decf6c462d9b4418f2"
          revision "{revision}"
          file "a.md""#
            ));
            assert!(
                codes(parse(&text)).contains(&DiagnosticCode::InvalidRevision),
                "revision `{revision}` must be rejected"
            );
        }
    }

    #[test]
    fn rejects_unsafe_gist_file_path() {
        let text = agent_gist(
            r#"          id "2decf6c462d9b4418f2"
          revision "468aac8caed5f0c3b859b8286968e2c78e2b8760"
          file "../escape.md""#,
        );
        assert!(codes(parse(&text)).contains(&DiagnosticCode::UnsafePath));
    }

    /// Parses `texts` as one `extends` chain ordered from the deepest base to the root, and composes it.
    ///
    /// A layer is numbered by its distance from the root, as the loader numbers a chain.
    fn compose_chain(texts: &[&str]) -> Result<Manifest, Vec<Diagnostic>> {
        compose_layers(texts, |distance| (distance + 1..texts.len()).collect())
    }

    /// Composes `texts` as manifests one root manifest extends side by side: layer 0, the last one, extends all others, which do not extend each other.
    fn compose_side_by_side(texts: &[&str]) -> Result<Manifest, Vec<Diagnostic>> {
        compose_layers(texts, |layer| match layer {
            0 => (1..texts.len()).collect(),
            _ => Vec::new(),
        })
    }

    fn compose_layers(
        texts: &[&str],
        bases: impl Fn(usize) -> Vec<usize>,
    ) -> Result<Manifest, Vec<Diagnostic>> {
        let layers = texts
            .iter()
            .enumerate()
            .map(|(i, text)| {
                let index = texts.len() - 1 - i;
                ResolvedLayer {
                    layer: parse_layer(text, LayerId::new(index)).expect("test layer must parse"),
                    bases: bases(index).into_iter().map(LayerId::new).collect(),
                }
            })
            .collect();
        compose(layers, &|id| format!("layer {}", id.index()))
    }

    const BASE_PROVIDER: &str = r#"
enozunu config-version=1 {
  provider {
    skills {
      skill "a" { local { path "skills/a" } }
    }
    agents {
      agent "x" { local { path "agents/x.md" } }
    }
    instructions {
      claude { local { path "CLAUDE.base.md" } }
    }
  }
}
"#;

    #[test]
    fn a_layer_may_be_a_provider_only_or_consumer_only_fragment() {
        let manifest = compose_chain(&[
            BASE_PROVIDER,
            r#"enozunu config-version=1 { consumer { claude { use-skills "a"; use-agents "x" } } }"#,
        ])
        .unwrap();
        assert_eq!(manifest.provider.skills[0].declared_in, LayerId::new(1));
        let claude = manifest.consumer.claude.unwrap();
        assert_eq!(claude.use_skills[0].name, "a");
        assert_eq!(claude.use_agents, ["x"]);
    }

    #[test]
    fn the_effective_manifest_needs_a_consumer_from_some_layer() {
        let result = compose_chain(&[BASE_PROVIDER, "enozunu config-version=1 { provider {} }"]);
        assert!(
            messages(result)[0]
                .contains("no manifest in the `extends` chain declares a `consumer` block")
        );
    }

    #[test]
    fn providers_and_selections_concatenate_from_base_to_derived_keeping_every_when() {
        let manifest = compose_chain(&[
            r#"
enozunu config-version=1 {
  provider {
    skills { skill "a" { local { path "skills/a" } } }
    instructions { claude { local { path "CLAUDE.base.md" } } }
  }
  consumer { claude { use-skills "a" { when "base rule 1"; when "base rule 2" } } }
}
"#,
            r#"
enozunu config-version=1 {
  provider { skills { skill "b" { local { path "skills/b" } } } }
  consumer { claude { use-skills "b" { when "derived rule" } } }
}
"#,
        ])
        .unwrap();
        let names: Vec<_> = manifest
            .provider
            .skills
            .iter()
            .map(|s| s.name.as_str())
            .collect();
        assert_eq!(names, ["a", "b"]);
        assert_eq!(
            manifest.consumer.claude.unwrap().use_skills,
            [
                SkillUsage {
                    name: "a".to_owned(),
                    whens: vec!["base rule 1".to_owned(), "base rule 2".to_owned()],
                },
                SkillUsage {
                    name: "b".to_owned(),
                    whens: vec!["derived rule".to_owned()],
                },
            ]
        );
    }

    #[test]
    fn an_inherited_skill_or_agent_cannot_be_redeclared_even_identically() {
        let result = compose_chain(&[
            BASE_PROVIDER,
            r#"
enozunu config-version=1 {
  provider {
    skills { skill "a" { local { path "skills/a" } } }
    agents { agent "x" { local { path "agents/x.md" } } }
  }
  consumer { claude {} }
}
"#,
        ]);
        let diags = result.unwrap_err();
        assert!(
            diags
                .iter()
                .all(|d| d.code == DiagnosticCode::DuplicateSourceName)
        );
        let messages: Vec<_> = diags.iter().map(|d| d.message.as_str()).collect();
        assert_eq!(
            messages,
            [
                "skill source `a` is declared in both layer 1 and layer 0; `extends` composes additively, so an inherited declaration cannot be redeclared or overridden",
                "agent source `x` is declared in both layer 1 and layer 0; `extends` composes additively, so an inherited declaration cannot be redeclared or overridden",
            ]
        );
    }

    #[test]
    fn a_selection_repeated_across_layers_is_rejected_with_or_without_when() {
        let result = compose_chain(&[
            r#"
enozunu config-version=1 {
  provider {
    skills { skill "a" { local { path "skills/a" } } }
    agents { agent "x" { local { path "agents/x.md" } } }
    instructions { claude { local { path "CLAUDE.base.md" } } }
  }
  consumer { claude { use-skills "a"; use-agents "x" } }
}
"#,
            // The middle layer selects nothing, so only the deepest layer may be named.
            r#"enozunu config-version=1 { provider { agents { agent "y" { local { path "agents/y.md" } } } } }"#,
            r#"enozunu config-version=1 { consumer { claude { use-skills "a" { when "again" }; use-agents "x" } } }"#,
        ]);
        assert_eq!(
            messages(result),
            [
                "in layer 0: `consumer.claude` selects skill `a`, which layer 2, a manifest it extends, already selects for `claude`; `extends` composes additively, so a selection cannot be repeated across manifests",
                "in layer 0: `consumer.claude` selects agent `x`, which layer 2, a manifest it extends, already selects for `claude`; `extends` composes additively, so a selection cannot be repeated across manifests",
            ]
        );
    }

    #[test]
    fn a_selection_repeated_inside_one_layer_of_a_chain_stays_valid() {
        let manifest = compose_chain(&[
            BASE_PROVIDER,
            r#"enozunu config-version=1 { consumer { claude { use-skills "a"; use-skills "a" } } }"#,
        ])
        .unwrap();
        assert_eq!(manifest.consumer.claude.unwrap().use_skills.len(), 2);
    }

    #[test]
    fn the_same_selection_for_different_targets_is_not_a_repeat() {
        compose_chain(&[
            r#"
enozunu config-version=1 {
  provider { skills { skill "a" { local { path "skills/a" } } } }
  consumer { claude { use-skills "a" } }
}
"#,
            r#"enozunu config-version=1 { consumer { codex { use-skills "a" } } }"#,
        ])
        .unwrap();
    }

    #[test]
    fn a_base_cannot_select_a_provider_only_a_descendant_declares() {
        let result = compose_chain(&[
            r#"enozunu config-version=1 { consumer { claude { use-skills "a"; use-agents "x" } } }"#,
            BASE_PROVIDER,
        ]);
        assert_eq!(
            messages(result),
            [
                "in layer 1: `consumer.claude` `use-skills` references `a`, which is not declared under `provider.skills` in this manifest or a manifest it extends",
                "in layer 1: `consumer.claude` `use-agents` references `x`, which is not declared under `provider.agents` in this manifest or a manifest it extends",
            ]
        );
    }

    const EMPTY: &str = "enozunu config-version=1 {}";

    #[test]
    fn a_manifest_cannot_reference_what_one_listed_beside_it_declares() {
        let declares = r#"
enozunu config-version=1 {
  provider {
    skills { skill "a" { local { path "skills/a" } } }
    agents { agent "x" { local { path "agents/x.md" } } }
  }
  consumer { claude { use-skills "a" } }
}
"#;
        for (reference, expected) in [
            (r#"use-skills "a""#, "`use-skills` references `a`"),
            (r#"use-agents "x""#, "`use-agents` references `x`"),
            (
                r#"override-skill "a" { frontmatter "SKILL.md" { set "model" "m" } }"#,
                "is not selected by this consumer",
            ),
        ] {
            let references =
                format!("enozunu config-version=1 {{ consumer {{ claude {{ {reference} }} }} }}");
            let found = messages(compose_side_by_side(&[declares, &references, EMPTY]));
            assert_eq!(found.len(), 1, "{found:?}");
            assert!(
                found[0].starts_with("in layer 1: ") && found[0].contains(expected),
                "{found:?}"
            );
            // The manifest that extends both may use it, unless the selection repeats an inherited one.
            if !reference.starts_with("use-skills") {
                compose_side_by_side(&[declares, EMPTY, &references]).unwrap();
            }
        }
    }

    #[test]
    fn manifests_side_by_side_declaring_one_name_are_told_to_share_a_base() {
        let declares = r#"
enozunu config-version=1 {
  provider {
    skills { skill "a" { local { path "skills/a" } } }
    agents { agent "x" { local { path "agents/x.md" } } }
  }
  consumer { claude { use-skills "a"; use-agents "x" } }
}
"#;
        assert_eq!(
            messages(compose_side_by_side(&[declares, declares, EMPTY])),
            [
                "skill source `a` is declared in both layer 2 and layer 1; neither extends the other, so declare it once in a manifest that both extend",
                "agent source `x` is declared in both layer 2 and layer 1; neither extends the other, so declare it once in a manifest that both extend",
            ]
        );
    }

    /// A shared base, two manifests that extend it without extending each other, and a root that extends both.
    fn compose_diamond(left: &str, right: &str, root: &str) -> Result<Manifest, Vec<Diagnostic>> {
        const BASE: &str = r#"
enozunu config-version=1 {
  provider {
    skills { skill "a" { local { path "skills/a" } } }
    agents { agent "x" { local { path "agents/x.md" } } }
    instructions { claude { local { path "CLAUDE.base.md" } } }
  }
}
"#;
        compose_layers(&[BASE, left, right, root], |layer| match layer {
            0 => vec![1, 2, 3],
            1 | 2 => vec![3],
            _ => Vec::new(),
        })
    }

    #[test]
    fn unrelated_manifests_may_make_the_same_selection_and_keep_every_when_in_order() {
        let select = |when: &str| {
            format!(
                r#"enozunu config-version=1 {{ consumer {{ claude {{ use-skills "a" {{ when "{when}" }}; use-agents "x" }} }} }}"#
            )
        };
        let manifest = compose_diamond(&select("left"), &select("right"), EMPTY).unwrap();
        let claude = manifest.consumer.claude.unwrap();
        let whens: Vec<_> = claude.use_skills.iter().flat_map(|u| &u.whens).collect();
        assert_eq!(whens, ["left", "right"]);

        // The root extends both, so its own selection repeats an inherited one even when only the later manifest makes it.
        let found = messages(compose_diamond(EMPTY, &select("right"), &select("root")));
        assert_eq!(found.len(), 2, "{found:?}");
        for message in &found {
            assert!(
                message.starts_with("in layer 0: ")
                    && message.contains("layer 1, a manifest it extends, already selects"),
                "{found:?}"
            );
        }
    }

    #[test]
    fn unrelated_manifests_may_override_different_keys_of_one_skill_but_not_the_same_key() {
        let set = |key: &str| {
            format!(
                r#"enozunu config-version=1 {{ consumer {{ claude {{ use-skills "a"; override-skill "a" {{ frontmatter "SKILL.md" {{ set "{key}" "v" }} }} }} }} }}"#
            )
        };
        let manifest = compose_diamond(&set("model"), &set("effort"), EMPTY).unwrap();
        let keys: Vec<_> = manifest.consumer.claude.unwrap().skill_overrides["a"]
            .iter()
            .map(|operation| operation.key.clone())
            .collect();
        assert_eq!(keys, ["model", "effort"]);

        let found = messages(compose_diamond(&set("model"), &set("model"), EMPTY));
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(
            found[0].starts_with("in layer 1: ")
                && found[0].ends_with("conflicts with an operation on the same key in layer 2"),
            "{found:?}"
        );
    }

    #[test]
    fn extends_takes_one_or_more_distinct_references() {
        let parse = |extends: &str| {
            parse_layer(
                &format!("enozunu config-version=1 {{ {extends} }}"),
                LayerId::ROOT,
            )
        };
        let layer = parse(
            r#"extends {
              git { url "https://example.com/c"; tag "v1"; path "a.kdl" }
              git { url "https://example.com/c"; tag "v1"; path "b.kdl" }
              local { path "a.kdl" }
            }"#,
        )
        .unwrap();
        let described: Vec<_> = layer
            .extends
            .iter()
            .map(|r| r.source().describe())
            .collect();
        assert_eq!(
            described,
            [
                "git `https://example.com/c` tag `v1` path `a.kdl`",
                "git `https://example.com/c` tag `v1` path `b.kdl`",
                "local `a.kdl`",
            ]
        );

        for (extends, expected) in [
            (
                "extends",
                "must contain at least one source reference block",
            ),
            (
                "extends {}",
                "must contain at least one source reference block",
            ),
            (
                r#"extends { local { path "a.kdl" }; local { path "b.kdl" }; local { path "a.kdl" } }"#,
                "`extends` (node #3) repeats local `a.kdl`",
            ),
            (
                r#"extends { local { path "a.kdl" } }; extends { local { path "b.kdl" } }"#,
                "`extends` is declared 2 times",
            ),
            (
                r#"extends { local { path "a.kdl" }; url "https://example.com" }"#,
                "`extends` (node #2) declares `url` outside a source reference block",
            ),
        ] {
            let found: Vec<_> = parse(extends)
                .unwrap_err()
                .into_iter()
                .map(|d| d.message)
                .collect();
            assert_eq!(found.len(), 1, "{extends}: {found:?}");
            assert!(found[0].contains(expected), "{extends}: {found:?}");
        }
    }

    /// Which layer of an `extends` chain may reference what another layer declares.
    mod layer_references {
        use super::{compose_chain, messages};
        use Layer::{Base, Middle, Root};
        use Outcome::{Accepted, Rejected};

        /// A three-layer chain: `Root` extends `Middle`, which extends `Base`.
        #[derive(Clone, Copy, Debug, PartialEq)]
        enum Layer {
            Base,
            Middle,
            Root,
        }

        impl Layer {
            /// In the order `compose_chain` takes them: the deepest base first.
            const CHAIN: [Layer; 3] = [Base, Middle, Root];

            /// How a diagnostic names the layer: its distance from the root.
            fn depth(self) -> usize {
                match self {
                    Base => 2,
                    Middle => 1,
                    Root => 0,
                }
            }
        }

        enum Outcome {
            Accepted,
            Rejected,
        }

        /// A reference is accepted in the layer that declares what it references or in any layer extending that one, never in a base of it.
        ///
        /// Three layers tell this apart from checking only the direct base (Base → Root would be rejected) and from checking against the whole composed chain (every row would be accepted).
        const PLACEMENTS: [(Layer, Layer, Outcome); 9] = [
            // (declared in, referenced in, outcome)
            (Base, Base, Accepted),
            (Base, Middle, Accepted),
            (Base, Root, Accepted),
            (Middle, Base, Rejected),
            (Middle, Middle, Accepted),
            (Middle, Root, Accepted),
            (Root, Base, Rejected),
            (Root, Middle, Rejected),
            (Root, Root, Accepted),
        ];

        /// What a reference depends on, by where a layer writes it.
        enum Declaration {
            /// An entry under `provider.skills`.
            Skill(&'static str),
            /// A block under `provider` other than `skills`.
            Provider(&'static str),
            /// A selection under `consumer.claude`.
            Selection(&'static str),
        }

        /// Every kind of reference a consumer layer can make, with the one declaration it depends on.
        const REFERENCES: [(&str, Declaration, &str); 3] = [
            (
                "use-skills",
                Declaration::Skill(r#"skill "b" { local { path "skills/b" } }"#),
                r#"use-skills "b""#,
            ),
            (
                "use-agents",
                Declaration::Provider(r#"agents { agent "x" { local { path "agents/x.md" } } }"#),
                r#"use-agents "x""#,
            ),
            (
                "override-skill",
                Declaration::Selection(r#"use-skills "a""#),
                r#"override-skill "a" { frontmatter "SKILL.md" { set "description" "d" } }"#,
            ),
        ];

        /// Skill `a`, which `override-skill` acts on, is always declared in `Base`, so a case varies only where its one declaration sits.
        const SKILL_A: &str = r#"skill "a" { local { path "skills/a" } }"#;

        /// The manifest texts of a chain with `declaration` in `declared_in` and `reference` in `referenced_in`.
        fn chain(
            declaration: &Declaration,
            reference: &'static str,
            declared_in: Layer,
            referenced_in: Layer,
        ) -> Vec<String> {
            Layer::CHAIN
                .into_iter()
                .map(|layer| {
                    let (mut skills, mut provider, mut claude) = (Vec::new(), Vec::new(), Vec::new());
                    if layer == Base {
                        skills.push(SKILL_A);
                    }
                    if layer == declared_in {
                        match *declaration {
                            Declaration::Skill(text) => skills.push(text),
                            Declaration::Provider(text) => provider.push(text),
                            Declaration::Selection(text) => claude.push(text),
                        }
                    }
                    if layer == referenced_in {
                        claude.push(reference);
                    }
                    format!(
                        "enozunu config-version=1 {{\nprovider {{\nskills {{\n{}\n}}\n{}\n}}\nconsumer {{\nclaude {{\n{}\n}}\n}}\n}}",
                        skills.join("\n"),
                        provider.join("\n"),
                        claude.join("\n"),
                    )
                })
                .collect()
        }

        #[test]
        fn a_layer_may_reference_only_what_it_or_a_base_declares() {
            for (kind, declaration, reference) in &REFERENCES {
                for (declared_in, referenced_in, outcome) in PLACEMENTS {
                    let texts = chain(declaration, reference, declared_in, referenced_in);
                    let result =
                        compose_chain(&texts.iter().map(String::as_str).collect::<Vec<_>>());

                    let case = format!(
                        "{kind} declared in {declared_in:?}, referenced in {referenced_in:?}"
                    );
                    match outcome {
                        Accepted => assert!(result.is_ok(), "{case}: {:?}", result.err()),
                        Rejected => {
                            assert!(result.is_err(), "{case}: accepted");
                            // The error names the layer that made the reference.
                            let messages = messages(result);
                            assert_eq!(messages.len(), 1, "{case}: {messages:?}");
                            let prefix = format!("in layer {}: ", referenced_in.depth());
                            assert!(messages[0].starts_with(&prefix), "{case}: {}", messages[0]);
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn when_rules_may_use_an_instruction_from_any_layer() {
        const RULE: &str = r#"
enozunu config-version=1 {
  provider { skills { skill "a" { local { path "skills/a" } } } }
  consumer { claude { use-skills "a" { when "editing" } } }
}
"#;
        const INSTRUCTION: &str = r#"
enozunu config-version=1 {
  provider { instructions { claude { local { path "CLAUDE.base.md" } } } }
}
"#;
        compose_chain(&[INSTRUCTION, RULE]).unwrap();
        compose_chain(&[RULE, INSTRUCTION]).unwrap();
        compose_chain(&[RULE, INSTRUCTION, "enozunu config-version=1 {}"]).unwrap();
    }

    #[test]
    fn when_rules_without_any_instruction_name_every_layer_that_declares_them() {
        let result = compose_chain(&[
            r#"
enozunu config-version=1 {
  provider {
    skills {
      skill "a" { local { path "skills/a" } }
      skill "b" { local { path "skills/b" } }
    }
    instructions { codex { local { path "AGENTS.base.md" } } }
  }
  consumer { claude { use-skills "a" { when "editing" } } }
}
"#,
            // The rule sits between plain selections, so finding it takes looking at all of them.
            r#"
enozunu config-version=1 {
  provider { skills { skill "c" { local { path "skills/c" } }; skill "d" { local { path "skills/d" } } } }
  consumer { claude { use-skills "c"; use-skills "b" { when "testing" }; use-skills "d" } }
}
"#,
        ]);
        assert_eq!(
            messages(result),
            [
                "in layer 1: `consumer.claude` declares `when` usage rules, but no manifest in the `extends` chain declares `provider.instructions.claude`",
                "in layer 0: `consumer.claude` declares `when` usage rules, but no manifest in the `extends` chain declares `provider.instructions.claude`",
            ]
        );
    }

    #[test]
    fn use_same_skills_resolves_within_the_declaring_layer_only() {
        // `consumer.claude` exists only in the base, so the derived `use-same-skills "claude"` has nothing to reference inside its own manifest.
        assert!(
            parse_layer(
                r#"enozunu config-version=1 { consumer { codex { use-same-skills "claude" } } }"#,
                LayerId::ROOT,
            )
            .is_err()
        );
    }

    #[test]
    fn skill_overrides_compose_additively_toward_inherited_selections() {
        let base = r#"
enozunu config-version=1 {
  provider { skills { skill "a" { local { path "skills/a" } } } }
  consumer {
    claude {
      use-skills "a"
      override-skill "a" { frontmatter "SKILL.md" { set "description" "base" } }
    }
  }
}
"#;
        let manifest = compose_chain(&[
            base,
            r#"enozunu config-version=1 { consumer { claude { override-skill "a" { frontmatter "SKILL.md" { set "model" "derived" } } } } }"#,
        ])
        .unwrap();
        assert_eq!(
            manifest.consumer.claude.unwrap().skill_overrides["a"].len(),
            2
        );

        let conflicting = compose_chain(&[
            base,
            r#"enozunu config-version=1 { consumer { claude { override-skill "a" { frontmatter "SKILL.md" { set "description" "derived" } } } } }"#,
        ]);
        assert_eq!(conflicting.unwrap_err().len(), 1);

        let reversed = compose_chain(&[
            r#"
enozunu config-version=1 {
  provider { skills { skill "a" { local { path "skills/a" } } } }
  consumer { claude { override-skill "a" { frontmatter "SKILL.md" { set "description" "base" } } } }
}
"#,
            r#"enozunu config-version=1 { consumer { claude { use-skills "a" } } }"#,
        ]);
        assert!(messages(reversed)[0].contains("is not selected by this consumer"));
    }
}
