//! Post-construction dependency graph validation for [`crate::Pipeline`].
//!
//! Checks duplicate step keys, dangling `depends_on` references (respecting an optional list of
//! external keys), and dependency cycles without wrapping or cloning the pipeline schema.

use std::collections::{HashMap, HashSet};
use std::fmt;

use crate::Pipeline;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GraphError {
    DuplicateKey(String),
    UnknownDependency { step: String, depends_on: String },
    Cycle(Vec<String>),
}

impl fmt::Display for GraphError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::DuplicateKey(k) => write!(f, "duplicate step key: '{k}'"),
            Self::UnknownDependency { step, depends_on } => {
                write!(f, "step '{step}' depends on unknown key '{depends_on}'")
            }
            Self::Cycle(path) => write!(f, "dependency cycle: {}", path.join(" -> ")),
        }
    }
}

impl std::error::Error for GraphError {}

fn pipeline_to_value(pipeline: &Pipeline) -> serde_json::Value {
    serde_json::to_value(pipeline).expect("pipeline serializes to JSON")
}

/// Validates step keys and `depends_on` edges of a constructed [`Pipeline`].
///
/// `external_keys` lists keys that are expected to exist in the Buildkite build outside this
/// pipeline upload (for example, steps created before a dynamic `buildkite-agent pipeline upload`).
pub fn validate_graph(pipeline: &Pipeline, external_keys: &[&str]) -> Result<(), Vec<GraphError>> {
    validate_graph_value(&pipeline_to_value(pipeline), external_keys)
}

/// Validates structural graph invariants that are always illegal in Buildkite — duplicate step
/// keys and dependency cycles — without flagging references to externally uploaded step keys.
pub fn validate_graph_structure(pipeline: &Pipeline) -> Result<(), Vec<GraphError>> {
    validate_graph_value_inner(&pipeline_to_value(pipeline), &[], false)
}

/// Same as [`validate_graph`], operating on a serialized pipeline `serde_json::Value`.
pub fn validate_graph_value(
    pipeline: &serde_json::Value,
    external_keys: &[&str],
) -> Result<(), Vec<GraphError>> {
    validate_graph_value_inner(pipeline, external_keys, true)
}

fn validate_graph_value_inner(
    pipeline: &serde_json::Value,
    external_keys: &[&str],
    check_unknown_deps: bool,
) -> Result<(), Vec<GraphError>> {
    let mut errors = Vec::new();
    let mut keys = HashSet::new();
    let mut edges: HashMap<String, Vec<String>> = HashMap::new();
    let mut anon_deps: Vec<(String, Vec<String>)> = Vec::new();

    if let Some(steps) = pipeline.get("steps").and_then(|s| s.as_array()) {
        collect_steps(steps, &mut keys, &mut edges, &mut anon_deps, &mut errors);
    }

    if check_unknown_deps {
        let external: HashSet<&str> = external_keys.iter().copied().collect();

        for (step, deps) in edges.iter().chain(anon_deps.iter().map(|(k, v)| (k, v))) {
            for dep in deps {
                if !keys.contains(dep) && !external.contains(dep.as_str()) {
                    errors.push(GraphError::UnknownDependency {
                        step: step.clone(),
                        depends_on: dep.clone(),
                    });
                }
            }
        }
    }

    // Cycle detection (0 = unvisited, 1 = visiting, 2 = done)
    let mut state: HashMap<&str, u8> = HashMap::new();
    let mut stack: Vec<&str> = Vec::new();
    let mut sorted_keys: Vec<&str> = edges.keys().map(String::as_str).collect();
    sorted_keys.sort_unstable();
    for key in sorted_keys {
        if state.get(key).copied().unwrap_or(0) == 0 {
            dfs(key, &edges, &mut state, &mut stack, &mut errors);
        }
    }

    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors)
    }
}

fn unwrap_nested_step(step: &serde_json::Value) -> &serde_json::Value {
    const WRAPPER_KEYS: &[&str] = &[
        "command", "commands", "script", "block", "wait", "waiter", "input", "trigger",
    ];
    for &key in WRAPPER_KEYS {
        if let Some(inner) = step.get(key)
            && inner.is_object()
        {
            return inner;
        }
    }
    step
}

fn collect_steps(
    steps: &[serde_json::Value],
    keys: &mut HashSet<String>,
    edges: &mut HashMap<String, Vec<String>>,
    anon_deps: &mut Vec<(String, Vec<String>)>,
    errors: &mut Vec<GraphError>,
) {
    for (idx, raw_step) in steps.iter().enumerate() {
        let step = unwrap_nested_step(raw_step);
        let key = step
            .get("key")
            .or_else(|| step.get("id"))
            .or_else(|| step.get("identifier"))
            .and_then(|v| v.as_str())
            .map(ToOwned::to_owned);

        let deps = extract_depends_on(step);

        if let Some(ref k) = key {
            if !keys.insert(k.clone()) {
                errors.push(GraphError::DuplicateKey(k.clone()));
            }
            edges.entry(k.clone()).or_default().extend(deps);
        } else if !deps.is_empty() {
            let label = step
                .get("label")
                .or_else(|| step.get("group"))
                .and_then(|v| v.as_str())
                .map(ToOwned::to_owned)
                .unwrap_or_else(|| format!("step[{idx}]"));
            anon_deps.push((label, deps));
        }

        if let Some(children) = step.get("steps").and_then(|s| s.as_array()) {
            collect_steps(children, keys, edges, anon_deps, errors);
        }
    }
}

fn extract_depends_on(step: &serde_json::Value) -> Vec<String> {
    match step.get("depends_on") {
        Some(serde_json::Value::String(s)) => vec![s.clone()],
        Some(serde_json::Value::Array(items)) => items
            .iter()
            .filter_map(|item| match item {
                serde_json::Value::String(s) => Some(s.clone()),
                serde_json::Value::Object(obj) => obj
                    .get("step")
                    .and_then(|v| v.as_str())
                    .map(ToOwned::to_owned),
                serde_json::Value::Null
                | serde_json::Value::Bool(_)
                | serde_json::Value::Number(_)
                | serde_json::Value::Array(_) => None,
            })
            .collect(),
        None
        | Some(
            serde_json::Value::Null
            | serde_json::Value::Bool(_)
            | serde_json::Value::Number(_)
            | serde_json::Value::Object(_),
        ) => Vec::new(),
    }
}

fn dfs<'a>(
    node: &'a str,
    edges: &'a HashMap<String, Vec<String>>,
    state: &mut HashMap<&'a str, u8>,
    stack: &mut Vec<&'a str>,
    errors: &mut Vec<GraphError>,
) {
    state.insert(node, 1);
    stack.push(node);

    if let Some(deps) = edges.get(node) {
        for dep in deps {
            let dep_str = dep.as_str();
            if !edges.contains_key(dep_str) {
                continue;
            }
            match state.get(dep_str).copied().unwrap_or(0) {
                0 => dfs(dep_str, edges, state, stack, errors),
                1 => {
                    if let Some(pos) = stack.iter().position(|&k| k == dep_str)
                        && let Some(slice) = stack.get(pos..)
                    {
                        let mut cycle: Vec<String> =
                            slice.iter().map(|s| (*s).to_string()).collect();
                        cycle.push(dep_str.to_string());
                        errors.push(GraphError::Cycle(cycle));
                    }
                }
                _ => {}
            }
        }
    }

    stack.pop();
    state.insert(node, 2);
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn valid_graph_and_external_keys_pass() {
        let p = json!({
            "steps": [
                { "key": "a", "command": "echo a", "depends_on": ["pre_existing"] },
                { "group": "G", "key": "g", "steps": [
                    { "key": "b", "command": "echo b", "depends_on": ["a"] }
                ]}
            ]
        });
        assert!(validate_graph_value(&p, &["pre_existing"]).is_ok());
    }

    #[test]
    fn detects_duplicate_key_unknown_dep_and_cycle() {
        let dup = json!({ "steps": [{ "key": "a" }, { "key": "a" }] });
        assert_eq!(
            validate_graph_value(&dup, &[]),
            Err(vec![GraphError::DuplicateKey("a".into())])
        );

        let missing = json!({ "steps": [{ "key": "a", "depends_on": ["nope"] }] });
        assert_eq!(
            validate_graph_value(&missing, &[]),
            Err(vec![GraphError::UnknownDependency {
                step: "a".into(),
                depends_on: "nope".into(),
            }])
        );

        let cyc = json!({
            "steps": [
                { "key": "a", "depends_on": ["b"] },
                { "key": "b", "depends_on": ["a"] }
            ]
        });
        assert_eq!(
            validate_graph_value(&cyc, &[]),
            Err(vec![GraphError::Cycle(vec![
                "a".into(),
                "b".into(),
                "a".into()
            ])])
        );
    }

    #[test]
    fn validates_nested_step_wrappers() {
        let self_cycle = json!({
            "steps": [
                { "command": { "key": "a", "command": "echo a", "depends_on": ["a"] } }
            ]
        });
        assert_eq!(
            validate_graph_value(&self_cycle, &[]),
            Err(vec![GraphError::Cycle(vec!["a".into(), "a".into()])])
        );

        let dup_nested = json!({
            "steps": [
                { "block": { "key": "gate", "block": "Approve" } },
                { "commands": { "key": "gate", "commands": ["echo hi"] } }
            ]
        });
        assert_eq!(
            validate_graph_value(&dup_nested, &[]),
            Err(vec![GraphError::DuplicateKey("gate".into())])
        );

        let valid_nested = json!({
            "steps": [
                { "block": { "key": "gate", "block": "Approve" } },
                { "script": { "key": "run", "command": "echo hi", "depends_on": ["gate"] } }
            ]
        });
        assert!(validate_graph_value(&valid_nested, &[]).is_ok());
    }
}
