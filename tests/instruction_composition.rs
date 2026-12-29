//! Property test for composition order across `extends` (issues #100 and #106).
//!
//! Property: for every target, the generated file holds the documents of the manifests the root reaches, each manifest once, at the position where writing out every inherited manifest in full first mentions it. Every manifest uses the same document paths in its own directory, so a source attributed to the wrong manifest reads the wrong document.
//! The model below does write them out in full, repeats included, and drops the repeats afterwards; the implementation never visits a manifest twice.
//!
//! Domain: 1 to 6 local manifests without cycles, each extending any others in any order, whose targets are declared or omitted and mix `local` sources with `use-same-instruction`. Rejected manifests, other source types, and provenance are covered by example tests.

use enozunu::LockMode;
use enozunu::git::{GitError, GitResolutionRequest, GitResolver, ResolvedSource};
use enozunu::manifest::TargetAi;
use proptest::prelude::*;

const TARGETS: [TargetAi; 2] = [TargetAi::Claude, TargetAi::Codex];
/// The generated files, indexed like `TARGETS`.
const FILES: [&str; 2] = ["CLAUDE.md", "AGENTS.md"];
const DOCUMENTS: u8 = 3;

#[derive(Debug, Clone)]
enum Item {
    Local(u8),
    /// `use-same-instruction` naming the layer's other target.
    UseSame,
}

/// One layer's declarations, indexed like `TARGETS`.
type Layer = [Option<Vec<Item>>; 2];

/// A manifest: its declarations, and the positions of the manifests it extends in declaration order. Position 0 is the root.
type Node = (Layer, Vec<usize>);

/// A document number and the position of the manifest that declared it.
type Source = (u8, usize);

fn graph() -> impl Strategy<Value = Vec<Node>> {
    let target = || {
        // Few distinct documents, so one often repeats within a layer and across layers.
        let item = prop_oneof![2 => (0..DOCUMENTS).prop_map(Item::Local), 1 => Just(Item::UseSame)];
        prop::option::weighted(0.7, prop::collection::vec(item, 1..4))
    };
    let layer = (target(), target(), 0..2usize)
        .prop_map(|(claude, codex, aliasing)| valid_layer([claude, codex], aliasing));
    prop::collection::vec(layer, 1..=6).prop_flat_map(|layers| {
        let count = layers.len();
        layers
            .into_iter()
            .enumerate()
            .map(|(position, layer)| {
                // Extending only later positions rules out cycles.
                let later: Vec<usize> = (position + 1..count).collect();
                let extends = prop::sample::subsequence(later, 0..count - position).prop_shuffle();
                (Just(layer), extends)
            })
            .collect::<Vec<_>>()
    })
}

/// Replaces the aliases that would make a layer invalid: an alias needs a declared target and must not form a cycle.
fn valid_layer(mut layer: Layer, aliasing: usize) -> Layer {
    let declared = [layer[0].is_some(), layer[1].is_some()];
    for (target, items) in layer.iter_mut().enumerate() {
        if target == aliasing && declared[1 - target] {
            continue;
        }
        for item in items.iter_mut().flatten() {
            if matches!(item, Item::UseSame) {
                *item = Item::Local(0);
            }
        }
    }
    layer
}

fn manifest_text((layer, extends): &Node) -> String {
    let mut instructions = String::new();
    for (target, items) in layer.iter().enumerate() {
        let Some(items) = items else {
            continue;
        };
        let items: Vec<String> = items
            .iter()
            .map(|item| match item {
                Item::Local(document) => format!(r#"local {{ path "{document}.md" }}"#),
                Item::UseSame => {
                    format!(r#"use-same-instruction "{}""#, TARGETS[1 - target].as_str())
                }
            })
            .collect();
        instructions.push_str(&format!(
            "{} {{ {} }}\n",
            TARGETS[target].as_str(),
            items.join("; ")
        ));
    }
    let extends = if extends.is_empty() {
        String::new()
    } else {
        let blocks: Vec<String> = extends
            .iter()
            .map(|base| format!(r#"local {{ path "../{base}/enozunu.kdl" }}"#))
            .collect();
        format!("extends {{ {} }}\n", blocks.join("; "))
    };
    format!(
        "enozunu config-version=1 {{\n{extends}provider {{ instructions {{\n{instructions}}} }}\nconsumer {{ claude {{}}; codex {{}} }}\n}}"
    )
}

/// What a declaration contributes by itself, before inheritance.
fn layer_local(layer: &Layer, target: usize) -> Vec<u8> {
    layer[target]
        .as_ref()
        .expect("target is declared")
        .iter()
        .flat_map(|item| match item {
            Item::Local(document) => vec![*document],
            Item::UseSame => layer_local(layer, 1 - target),
        })
        .collect()
}

/// The manifest at `position` after everything it extends, each written out in full.
fn written_out(graph: &[Node], position: usize) -> Vec<usize> {
    let mut order: Vec<usize> = graph[position]
        .1
        .iter()
        .flat_map(|&base| written_out(graph, base))
        .collect();
    order.push(position);
    order
}

fn expected_sources(graph: &[Node], target: usize) -> Vec<Source> {
    let mut order = Vec::new();
    for position in written_out(graph, 0) {
        if !order.contains(&position) {
            order.push(position);
        }
    }
    order
        .into_iter()
        .filter(|&position| graph[position].0[target].is_some())
        .flat_map(|position| {
            layer_local(&graph[position].0, target)
                .into_iter()
                .map(move |document| (document, position))
        })
        .collect()
}

struct NoGit;

impl GitResolver for NoGit {
    fn resolve(&self, request: &GitResolutionRequest) -> Result<ResolvedSource, GitError> {
        panic!("unexpected git resolution of {}", request.url);
    }
}

/// Summons the graph's root manifest and returns each target's documents, or `None` where no file is generated.
fn generated(graph: &[Node]) -> [Option<Vec<Source>>; 2] {
    let dir = tempfile::tempdir().unwrap();
    for (position, node) in graph.iter().enumerate() {
        let own = dir.path().join(position.to_string());
        std::fs::create_dir(&own).unwrap();
        std::fs::write(own.join("enozunu.kdl"), manifest_text(node)).unwrap();
        for document in 0..DOCUMENTS {
            let text = format!("{document} of {position}\n");
            std::fs::write(own.join(format!("{document}.md")), text).unwrap();
        }
    }
    let root = dir.path().join("0");
    enozunu::run_materialize(&root.join("enozunu.kdl"), &root, &NoGit, LockMode::Locked)
        .expect("a generated graph is valid");
    FILES.map(|file| {
        let text = std::fs::read_to_string(root.join(file)).ok()?;
        let documents = text.lines().filter_map(|line| line.split_once(" of "));
        Some(
            documents
                .map(|(document, position)| (document.parse().unwrap(), position.parse().unwrap()))
                .collect(),
        )
    })
}

proptest! {
    #[test]
    fn instruction_documents_follow_the_declared_order_and_include_each_manifest_once(graph in graph()) {
        let generated = generated(&graph);
        for (target, documents) in generated.into_iter().enumerate() {
            let expected = expected_sources(&graph, target);
            prop_assert_eq!(documents, (!expected.is_empty()).then_some(expected));
        }
    }
}
