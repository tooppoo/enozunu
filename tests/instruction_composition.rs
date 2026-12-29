//! Property test for how instruction source lists compose along an `extends` chain (issue #100).
//!
//! Property: for every target, the effective list is the layer-local lists of the declaring layers from the last `override=#true` onward, base first, and the override history names the layers each replacement removed.
//! The model below states that over the whole chain at once, while the implementation folds one layer at a time.
//!
//! Domain: valid chains of 1 to 5 layers whose targets are declared or omitted, appended or replaced, and mix `local` sources with `use-same-instruction`. Rejected manifests, other source types, and document rendering are covered by example tests.

use enozunu::manifest::{LayerId, Manifest, SourceReference, TargetAi, compose, parse_layer};
use proptest::prelude::*;

const TARGETS: [TargetAi; 2] = [TargetAi::Claude, TargetAi::Codex];

#[derive(Debug, Clone)]
enum Item {
    Local(u8),
    /// `use-same-instruction` naming the layer's other target.
    UseSame,
}

#[derive(Debug, Clone)]
struct Declaration {
    replaces: bool,
    items: Vec<Item>,
}

/// One layer's declarations, indexed like `TARGETS`.
type Layer = [Option<Declaration>; 2];

/// A document number and the position, from the deepest base, of the layer that declared it.
type Source = (u8, usize);

fn declaration() -> impl Strategy<Value = Declaration> {
    // Few distinct documents, so one often repeats within a layer and across layers.
    let item = prop_oneof![2 => (0..3u8).prop_map(Item::Local), 1 => Just(Item::UseSame)];
    (any::<bool>(), prop::collection::vec(item, 1..4))
        .prop_map(|(replaces, items)| Declaration { replaces, items })
}

fn chain() -> impl Strategy<Value = Vec<Layer>> {
    let target = || prop::option::weighted(0.7, declaration());
    let layer = (target(), target(), 0..2usize);
    prop::collection::vec(layer, 1..=5).prop_map(|layers| {
        let mut inherited = [false; 2];
        layers
            .into_iter()
            .map(|(claude, codex, aliasing)| valid_layer([claude, codex], aliasing, &mut inherited))
            .collect()
    })
}

/// Turns the choices that would make a layer invalid into valid ones: an alias needs a declared target and must not form a cycle, and a replacement needs something to replace.
fn valid_layer(mut layer: Layer, aliasing: usize, inherited: &mut [bool; 2]) -> Layer {
    let declared = [layer[0].is_some(), layer[1].is_some()];
    for (target, declaration) in layer.iter_mut().enumerate() {
        let Some(declaration) = declaration else {
            continue;
        };
        declaration.replaces &= inherited[target];
        inherited[target] = true;
        if target != aliasing || !declared[1 - target] {
            for item in &mut declaration.items {
                if matches!(item, Item::UseSame) {
                    *item = Item::Local(0);
                }
            }
        }
    }
    layer
}

fn manifest_text(layer: &Layer) -> String {
    let mut instructions = String::new();
    for (target, declaration) in layer.iter().enumerate() {
        let Some(declaration) = declaration else {
            continue;
        };
        let items: Vec<String> = declaration
            .items
            .iter()
            .map(|item| match item {
                Item::Local(document) => format!(r#"local {{ path "{document}.md" }}"#),
                Item::UseSame => {
                    format!(r#"use-same-instruction "{}""#, TARGETS[1 - target].as_str())
                }
            })
            .collect();
        instructions.push_str(&format!(
            "{} override=#{} {{ {} }}\n",
            TARGETS[target].as_str(),
            declaration.replaces,
            items.join("; ")
        ));
    }
    format!(
        "enozunu config-version=1 {{\nprovider {{ instructions {{\n{instructions}}} }}\nconsumer {{ claude {{}}; codex {{}} }}\n}}"
    )
}

/// What a declaration contributes by itself, before inheritance.
fn layer_local(layer: &Layer, target: usize) -> Vec<u8> {
    let declaration = layer[target].as_ref().expect("target is declared");
    declaration
        .items
        .iter()
        .flat_map(|item| match item {
            Item::Local(document) => vec![*document],
            Item::UseSame => layer_local(layer, 1 - target),
        })
        .collect()
}

fn expected_sources(chain: &[Layer], target: usize) -> Vec<Source> {
    let replaces = |layer: &Layer| layer[target].as_ref().is_some_and(|d| d.replaces);
    let first_effective = chain.iter().rposition(replaces).unwrap_or(0);
    (first_effective..chain.len())
        .filter(|&layer| chain[layer][target].is_some())
        .flat_map(|layer| {
            layer_local(&chain[layer], target)
                .into_iter()
                .map(move |document| (document, layer))
        })
        .collect()
}

/// Each replacement as the layers it removed and the layer that made it.
fn expected_history(chain: &[Layer], target: usize) -> Vec<(Vec<usize>, usize)> {
    let replacements: Vec<usize> = (0..chain.len())
        .filter(|&layer| chain[layer][target].as_ref().is_some_and(|d| d.replaces))
        .collect();
    replacements
        .iter()
        .enumerate()
        .map(|(index, &replacement)| {
            let from = index.checked_sub(1).map_or(0, |i| replacements[i]);
            let replaced = (from..replacement)
                .filter(|&layer| chain[layer][target].is_some())
                .collect();
            (replaced, replacement)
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
    fn instruction_lists_append_base_first_and_restart_at_each_override(chain in chain()) {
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

            let history: Vec<(Vec<usize>, usize)> = effective
                .override_history
                .iter()
                .map(|step| {
                    let replaced = step.replaced.iter().map(|id| position(*id)).collect();
                    (replaced, position(step.replacement))
                })
                .collect();
            prop_assert_eq!(history, expected_history(&chain, target));
        }
    }
}
