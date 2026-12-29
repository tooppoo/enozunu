//! Property test for how instruction source lists compose along an `extends` chain (issue #100).
//!
//! Property: for every target, the effective list is the layer-local lists of the declaring layers, base first.
//! The model below expands each layer on its own and joins the results, while the implementation folds one layer at a time into the composition.
//!
//! Domain: valid chains of 1 to 5 layers whose targets are declared or omitted and mix `local` sources with `use-same-instruction`. Rejected manifests, other source types, and document rendering are covered by example tests.

use enozunu::manifest::{LayerId, Manifest, SourceReference, TargetAi, compose, parse_layer};
use proptest::prelude::*;

const TARGETS: [TargetAi; 2] = [TargetAi::Claude, TargetAi::Codex];

#[derive(Debug, Clone)]
enum Item {
    Local(u8),
    /// `use-same-instruction` naming the layer's other target.
    UseSame,
}

/// One layer's declarations, indexed like `TARGETS`.
type Layer = [Option<Vec<Item>>; 2];

/// A document number and the position, from the deepest base, of the layer that declared it.
type Source = (u8, usize);

fn chain() -> impl Strategy<Value = Vec<Layer>> {
    let target = || {
        // Few distinct documents, so one often repeats within a layer and across layers.
        let item = prop_oneof![2 => (0..3u8).prop_map(Item::Local), 1 => Just(Item::UseSame)];
        prop::option::weighted(0.7, prop::collection::vec(item, 1..4))
    };
    let layer = (target(), target(), 0..2usize)
        .prop_map(|(claude, codex, aliasing)| valid_layer([claude, codex], aliasing));
    prop::collection::vec(layer, 1..=5)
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

fn manifest_text(layer: &Layer) -> String {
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
    format!(
        "enozunu config-version=1 {{\nprovider {{ instructions {{\n{instructions}}} }}\nconsumer {{ claude {{}}; codex {{}} }}\n}}"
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

fn expected_sources(chain: &[Layer], target: usize) -> Vec<Source> {
    (0..chain.len())
        .filter(|&layer| chain[layer][target].is_some())
        .flat_map(|layer| {
            layer_local(&chain[layer], target)
                .into_iter()
                .map(move |document| (document, layer))
        })
        .collect()
}

fn composed(chain: &[Layer]) -> Manifest {
    let layers = chain
        .iter()
        .enumerate()
        .map(|(position, layer)| {
            let id = (position + 1..chain.len()).fold(LayerId::ROOT, |id, _| id.parent());
            parse_layer(&manifest_text(layer), id).expect("a generated layer is valid")
        })
        .collect();
    compose(layers, &|id| format!("layer {}", id.depth())).expect("a generated chain is valid")
}

proptest! {
    #[test]
    fn instruction_lists_append_base_first(chain in chain()) {
        let manifest = composed(&chain);
        let position = |id: LayerId| chain.len() - 1 - id.depth();

        for (target, ai) in TARGETS.into_iter().enumerate() {
            let effective = manifest.provider.instructions.get(ai);
            prop_assert_eq!(
                effective.is_some(),
                chain.iter().any(|layer| layer[target].is_some())
            );
            let Some(effective) = effective else {
                continue;
            };

            let sources: Vec<Source> = effective
                .sources
                .iter()
                .map(|source| {
                    let SourceReference::Local { path } = &source.reference else {
                        panic!("only local sources are generated");
                    };
                    let document = path.trim_end_matches(".md").parse().unwrap();
                    (document, position(source.declared_in))
                })
                .collect();
            prop_assert_eq!(sources, expected_sources(&chain, target));
        }
    }
}
