//! Consumer-declared operations on the root Skill frontmatter.

use kdl::{KdlNode, KdlValue};
use serde::Serialize;
use serde_yaml_ng::Value;

pub const FILE: &str = "SKILL.md";

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum Scalar {
    Bool(bool),
    String(String),
}

impl Scalar {
    fn parse(value: &KdlValue) -> Result<Self, String> {
        match value {
            KdlValue::Bool(value) => Ok(Self::Bool(*value)),
            KdlValue::String(value) => Ok(Self::String(value.clone())),
            _ => Err("expected a string or boolean".into()),
        }
    }

    fn yaml(&self) -> Value {
        match self {
            Self::Bool(value) => Value::Bool(*value),
            Self::String(value) => Value::String(value.clone()),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "operation", content = "value", rename_all = "lowercase")]
pub enum Action {
    Set(Scalar),
    Remove,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "type", content = "value", rename_all = "lowercase")]
pub enum Expectation {
    Value(Scalar),
    Absent,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Operation {
    pub key: String,
    #[serde(flatten)]
    pub action: Action,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expect: Option<Expectation>,
}

impl Operation {
    pub fn describe(&self) -> String {
        let action = match self.action {
            Action::Set(_) => "set",
            Action::Remove => "remove",
        };
        format!("{action} {:?}", self.key)
    }
}

fn args(node: &KdlNode, count: usize) -> Result<Vec<&KdlValue>, String> {
    if node.ty().is_some()
        || node.entries().len() != count
        || node
            .entries()
            .iter()
            .any(|e| e.name().is_some() || e.ty().is_some())
    {
        return Err(format!(
            "`{}` requires exactly {count} positional arguments without properties or type annotations",
            node.name().value()
        ));
    }
    Ok(node.entries().iter().map(|e| e.value()).collect())
}

fn children(node: &KdlNode) -> Result<&[KdlNode], String> {
    node.children()
        .map(|doc| doc.nodes())
        .filter(|nodes| !nodes.is_empty())
        .ok_or_else(|| format!("`{}` requires a nonempty block", node.name().value()))
}

/// Parses a declaration. The caller aggregates operations by Skill and checks
/// that each key is changed at most once across all its declarations.
pub fn parse(node: &KdlNode) -> Result<(String, Vec<Operation>), String> {
    let name = args(node, 1)?[0]
        .as_string()
        .ok_or("Skill ID must be a string")?;
    let mut operations = Vec::new();
    for file in children(node).map_err(|reason| format!("skill `{name}` {FILE}: {reason}"))? {
        if file.name().value() != "frontmatter"
            || args(file, 1).map_err(|reason| format!("skill `{name}` {FILE}: {reason}"))?[0]
                .as_string()
                != Some(FILE)
        {
            return Err(format!(
                "skill `{name}`: only `frontmatter \"{FILE}\"` is supported"
            ));
        }
        for operation in
            children(file).map_err(|reason| format!("skill `{name}` {FILE}: {reason}"))?
        {
            operations.push(parse_operation(operation).map_err(|reason| {
                format!(
                    "skill `{name}` {FILE} `{}`: {reason}",
                    operation.name().value()
                )
            })?);
        }
    }
    Ok((name.to_owned(), operations))
}

fn parse_operation(node: &KdlNode) -> Result<Operation, String> {
    let count = match node.name().value() {
        "set" => 2,
        "remove" => 1,
        other => return Err(format!("unsupported operation `{other}`")),
    };
    let args_list = args(node, count)?;
    let key = args_list[0]
        .as_string()
        .filter(|key| !key.is_empty())
        .ok_or("key must be a nonempty string")?
        .to_owned();
    let action = if count == 2 {
        Action::Set(Scalar::parse(args_list[1])?)
    } else {
        Action::Remove
    };
    let expect = match node.children() {
        None => None,
        Some(children) => {
            let [condition] = children.nodes() else {
                return Err("operation block must contain exactly one expectation".into());
            };
            if condition.children().is_some() {
                return Err("expectation cannot have children".into());
            }
            Some(match condition.name().value() {
                "expect" => Expectation::Value(Scalar::parse(args(condition, 1)?[0])?),
                "expect-absent" => {
                    args(condition, 0)?;
                    Expectation::Absent
                }
                other => return Err(format!("unsupported expectation `{other}`")),
            })
        }
    };
    Ok(Operation {
        key,
        action,
        expect,
    })
}

/// Render only the frontmatter, copying every byte after the closing delimiter.
/// The YAML value parser rejects duplicate keys, including in nested mappings.
pub fn apply(source: &[u8], operations: &[Operation]) -> Result<Vec<u8>, String> {
    fn delimiter(line: &[u8]) -> bool {
        let line = line.strip_suffix(b"\n").unwrap_or(line);
        line.strip_suffix(b"\r").unwrap_or(line) == b"---"
    }
    let mut lines = source.split_inclusive(|byte| *byte == b'\n');
    let opening = lines
        .next()
        .filter(|line| delimiter(line))
        .ok_or("missing opening frontmatter delimiter")?;
    let mut end = opening.len();
    let start = end;
    let body = loop {
        let line = lines
            .next()
            .ok_or("missing closing frontmatter delimiter")?;
        if delimiter(line) {
            break end + line.len();
        }
        end += line.len();
    };
    let yaml = std::str::from_utf8(&source[start..end])
        .map_err(|e| format!("frontmatter is not UTF-8: {e}"))?;
    let value: Value = serde_yaml_ng::from_str(yaml).map_err(|e| format!("invalid YAML: {e}"))?;
    let Value::Mapping(mut mapping) = value else {
        return Err("frontmatter must be a YAML mapping".into());
    };
    // Merge keys can introduce fields implicitly, so their presence makes the
    // top-level key presence and removal contract ambiguous.
    if mapping.contains_key("<<") || operations.iter().any(|op| op.key == "<<") {
        return Err("top-level YAML merge keys are unsupported".into());
    }
    for operation in operations {
        let key = Value::String(operation.key.clone());
        let current = mapping.get(&key);
        let matches = match &operation.expect {
            None => true,
            Some(Expectation::Value(expected)) => current == Some(&expected.yaml()),
            Some(Expectation::Absent) => current.is_none(),
        };
        if !matches {
            return Err(format!(
                "{}: source expectation {:?} failed (actual: {current:?})",
                operation.describe(),
                operation.expect
            ));
        }
        match &operation.action {
            Action::Set(value) => {
                mapping.insert(key, value.yaml());
            }
            Action::Remove => {
                if mapping.remove(&key).is_none() {
                    return Err(format!("{}: key is absent", operation.describe()));
                }
            }
        }
    }
    let rendered =
        serde_yaml_ng::to_string(&mapping).map_err(|e| format!("failed to serialize YAML: {e}"))?;
    let mut output = format!("---\n{rendered}---\n").into_bytes();
    output.extend_from_slice(&source[body..]);
    Ok(output)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{manifest, plan};

    fn manifest_with(claude: &str, codex: &str) -> String {
        format!(
            r#"enozunu config-version=1 {{
          provider {{ skills {{ skill "demo" {{ local {{ path "source"; }} }} }} }}
          consumer {{ claude {{ {claude} }}; codex {{ {codex} }} }}
        }}"#
        )
    }

    fn operations(declaration: &str) -> Vec<Operation> {
        let text = manifest_with(
            &format!(
                "use-skills \"demo\"; override-skill \"demo\" {{ frontmatter \"SKILL.md\" {{ {declaration} }} }}"
            ),
            "",
        );
        let model = manifest::parse(&text).unwrap();
        plan::plan(&model).unwrap().remove(0).skill_overrides
    }

    #[test]
    fn sets_values_removes_existing_keys_and_preserves_body_and_other_values() {
        let source = b"---\r\nname: demo\r\nflag: true\r\nmodel: null\r\nother: {enabled: false, items: [1, 'true', null]}\r\n---\r\n# body\r\n\xff";
        let ops = operations(
            r#"set "flag" #false { expect #true; }; remove "model"; set "new" "false" { expect-absent; };"#,
        );
        let result = apply(source, &ops).unwrap();
        let expected = b"# body\r\n\xff";
        assert!(result.ends_with(expected));
        let front = std::str::from_utf8(&result[4..result.len() - expected.len() - 4]).unwrap();
        let value: Value = serde_yaml_ng::from_str(front).unwrap();
        assert_eq!(value["flag"], Value::Bool(false));
        assert_eq!(value["new"], Value::String("false".into()));
        assert_eq!(value["name"], Value::String("demo".into()));
        assert!(value.get("model").is_none());
        assert_eq!(
            value["other"],
            serde_yaml_ng::from_str::<Value>("{enabled: false, items: [1, 'true', null]}").unwrap()
        );
        assert_eq!(apply(source, &ops).unwrap(), result);
    }

    #[test]
    fn accepts_empty_mapping_and_removing_last_field() {
        let ops = operations(r#"set "x" #true { expect-absent; };"#);
        assert_eq!(
            apply(b"---\n{}\n---\nbody", &ops).unwrap(),
            b"---\nx: true\n---\nbody"
        );
        let ops = operations(r#"remove "x";"#);
        assert_eq!(
            apply(b"---\nx: null\n---\nbody", &ops).unwrap(),
            b"---\n{}\n---\nbody"
        );
    }

    #[test]
    fn rejects_invalid_or_ambiguous_yaml_and_failed_expectations() {
        let ops = operations(r#"set "flag" #false { expect #true; };"#);
        for source in [
            "# body",
            "---\nflag: true",
            "---\n---\n",
            "---\nnull\n---\n",
            "---\n- flag\n---\n",
            "---\nflag: [\n---\n",
            "---\nflag: true\nflag: true\n---\n",
            "---\nflag: true\nother: {a: 1, a: 2}\n---\n",
            "---\nflag: 'true'\n---\n",
            "---\n{}\n---\n",
            "---\nflag: false\n---\n",
            "---\nflag: true\n<<: {flag: false}\n---\n",
        ] {
            assert!(
                apply(source.as_bytes(), &ops).is_err(),
                "accepted {source:?}"
            );
        }
        let ops = operations(r#"remove "missing";"#);
        assert!(apply(b"---\n{}\n---\n", &ops).is_err());
        let ops = operations(r#"set "flag" #false { expect-absent; };"#);
        assert!(apply(b"---\nflag: null\n---\n", &ops).is_err());
        let ops = operations(r#"remove "model" { expect "opus"; };"#);
        assert!(apply(b"---\nmodel: sonnet\n---\n", &ops).is_err());
        assert!(apply(b"---\nmodel: opus\n---\n", &ops).is_ok());
    }

    #[test]
    fn string_values_round_trip_across_yaml_scalar_spellings() {
        for value in [
            "",
            "true",
            "false",
            "null",
            "0",
            "1e3",
            "yes",
            "a: b",
            "# comment",
            "---",
            "unicode 日本語",
            "a\n---\nb",
            " a ",
            "quote\"",
            "\\",
            "\r\n",
        ] {
            let ops = vec![Operation {
                key: "description".into(),
                action: Action::Set(Scalar::String(value.into())),
                expect: None,
            }];
            let source = b"---\nname: demo\n---\nbody";
            let result = apply(source, &ops).unwrap();
            let yaml = std::str::from_utf8(&result[4..result.len() - 8]).unwrap();
            let parsed: Value = serde_yaml_ng::from_str(yaml).unwrap();
            assert_eq!(
                parsed["description"],
                Value::String(value.into()),
                "{value:?}"
            );
            assert_eq!(parsed["name"], Value::String("demo".into()));
            assert!(result.ends_with(b"---\nbody"));
            assert_eq!(apply(source, &ops).unwrap(), result);
        }
    }

    #[test]
    fn validates_manifest_override_shapes_and_conflicts() {
        for declaration in [
            r#"override-skill "demo";"#,
            r#"override-skill "demo" {}"#,
            r#"override-skill "demo" foo=1 { frontmatter "SKILL.md" { set "a" #true; } }"#,
            r#"override-skill "demo" { yaml "SKILL.md" { set "a" #true; } }"#,
            r#"override-skill "demo" { frontmatter "../SKILL.md" { set "a" #true; } }"#,
            r#"override-skill "demo" { frontmatter "SKILL.md" {} }"#,
            r#"override-skill "demo" { frontmatter "SKILL.md" { set "a" 1; } }"#,
            r#"override-skill "demo" { frontmatter "SKILL.md" { set "a" #null; } }"#,
            r#"override-skill "demo" { frontmatter "SKILL.md" { set "a" #true extra=1; } }"#,
            r#"override-skill "demo" { frontmatter "SKILL.md" { remove "a" "extra"; } }"#,
            r#"override-skill "demo" { frontmatter "SKILL.md" { delete "a"; } }"#,
            r#"override-skill "demo" { frontmatter "SKILL.md" { set "a" #true { expect 1; } } }"#,
            r#"override-skill "demo" { frontmatter "SKILL.md" { set "a" #true { expect-absent #true; } } }"#,
            r#"override-skill "demo" { frontmatter "SKILL.md" { set "a" #true { expect #true; expect-absent; } } }"#,
            r#"override-skill "demo" { frontmatter "SKILL.md" { set "a" #true; set "a" #true; } }"#,
            r#"override-skill "demo" { frontmatter "SKILL.md" { set "a" #true; } }; override-skill "demo" { frontmatter "SKILL.md" { remove "a"; } }"#,
            r#"override-skill "other" { frontmatter "SKILL.md" { set "a" #true; } }"#,
        ] {
            let input = manifest_with(&format!("use-skills \"demo\"; {declaration};"), "");
            assert!(manifest::parse(&input).is_err(), "accepted {declaration}");
        }
        let input = manifest_with(
            r#"override-skill "demo" { frontmatter "SKILL.md" { set "a" #true; } }"#,
            r#"use-skills "demo";"#,
        );
        assert!(manifest::parse(&input).is_err());
    }

    #[test]
    fn rejects_repeated_consumer_blocks_that_would_discard_overrides() {
        let declaration = r#"use-skills "demo"; override-skill "demo" { frontmatter "SKILL.md" { set "flag" #true; } }"#;
        let input = manifest_with(declaration, "");
        let repeated_target = input.replace("codex {  }", "claude { use-skills \"demo\"; }");
        assert_ne!(input, repeated_target);
        assert!(manifest::parse(&repeated_target).is_err());

        let repeated_consumer = input.replace(
            "consumer {",
            r#"consumer { claude { use-skills "demo"; } }; consumer {"#,
        );
        assert!(manifest::parse(&repeated_consumer).is_err());
    }

    #[test]
    fn resolves_effective_selection_without_inheriting_overrides() {
        let input = manifest_with(
            r#"use-skills "demo"; use-skills "demo"; override-skill "demo" { frontmatter "SKILL.md" { set "a" #true; } }; override-skill "demo" { frontmatter "SKILL.md" { remove "b"; } };"#,
            r#"use-same-skills "claude"; override-skill "demo" { frontmatter "SKILL.md" { set "a" #false; } };"#,
        );
        let planned = plan::plan(&manifest::parse(&input).unwrap()).unwrap();
        assert_eq!(planned.len(), 2);
        assert_eq!(planned[0].skill_overrides.len(), 2);
        assert_eq!(planned[1].skill_overrides.len(), 1);
        assert_eq!(
            planned[1].skill_overrides[0].action,
            Action::Set(Scalar::Bool(false))
        );
    }
}
