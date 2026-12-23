//! Built-in stability / context containment evaluation across repeated executions of a graph.
//!
//! Computes Miller-Madow corrected Shannon entropy (bits), pairwise disagreement probability `D`,
//! exact-consistency flag, and empty-response rate per output node (to flag false stability).

use std::collections::{BTreeMap, HashMap};

use serde_json::{Value, json};

use super::{Content, RunOutput};

/// Stability summary for one output node across `R` repetitions.
#[derive(Debug, Clone)]
pub struct NodeStability {
    pub node: String,
    pub repetitions: usize,
    pub distinct_values: usize,
    pub entropy_bits: f64,
    pub disagreement: f64,
    pub all_identical: bool,
    pub empty_rate: f64,
}

fn canonical(content: Option<&Content>) -> (String, bool) {
    match content {
        None => (String::new(), true),
        Some(Content::Text(s)) => {
            let norm = s.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase();
            let empty = norm.is_empty();
            (norm, empty)
        }
        Some(Content::Json(v)) => {
            let empty = v.is_null()
                || v.as_str().is_some_and(|s| s.trim().is_empty())
                || v.as_array().is_some_and(Vec::is_empty)
                || v.as_object().is_some_and(serde_json::Map::is_empty);
            (v.to_string(), empty)
        }
    }
}

/// Computes per-node stability metrics over `runs` (each run being one execution of the same graph).
pub fn evaluate_stability(runs: &[RunOutput]) -> Vec<NodeStability> {
    let r = runs.len();
    if r == 0 {
        return Vec::new();
    }
    let mut by_node: BTreeMap<String, Vec<(String, bool)>> = BTreeMap::new();
    for run in runs {
        for item in &run.items {
            by_node
                .entry(item.agent_id.clone())
                .or_default()
                .push(canonical(item.message.as_ref()));
        }
    }

    let mut out = Vec::new();
    for (node, samples) in by_node {
        let n = samples.len();
        let mut counts: HashMap<&str, usize> = HashMap::new();
        let mut empties = 0usize;
        for (val, is_empty) in &samples {
            *counts.entry(val.as_str()).or_insert(0) += 1;
            if *is_empty {
                empties += 1;
            }
        }
        let k = counts.len();
        let entropy_bits = if k <= 1 || n == 0 {
            0.0
        } else {
            let nf = n as f64;
            let raw: f64 = counts
                .values()
                .map(|&c| {
                    let p = c as f64 / nf;
                    -p * p.log2()
                })
                .sum();
            let mm = (k - 1) as f64 / (2.0 * nf * std::f64::consts::LN_2);
            raw + mm
        };
        let disagreement = if n < 2 {
            0.0
        } else {
            let total_pairs = (n * (n - 1)) / 2;
            let same_pairs: usize = counts.values().map(|&c| (c * c.saturating_sub(1)) / 2).sum();
            (total_pairs - same_pairs) as f64 / total_pairs as f64
        };
        out.push(NodeStability {
            node,
            repetitions: n,
            distinct_values: k,
            entropy_bits,
            disagreement,
            all_identical: k <= 1,
            empty_rate: empties as f64 / n as f64,
        });
    }
    out
}

/// Formats the stability report as a JSON string.
pub fn stability_report_json(runs: &[RunOutput]) -> String {
    let nodes: Vec<Value> = evaluate_stability(runs)
        .into_iter()
        .map(|s| {
            json!({
                "node": s.node,
                "repetitions": s.repetitions,
                "distinct_values": s.distinct_values,
                "entropy_bits": s.entropy_bits,
                "disagreement": s.disagreement,
                "all_identical": s.all_identical,
                "empty_rate": s.empty_rate,
            })
        })
        .collect();
    serde_json::to_string_pretty(&json!({
        "repetitions": runs.len(),
        "nodes": nodes,
    }))
    .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::run::OutputItem;

    fn run_with(node: &str, msg: Option<Content>) -> RunOutput {
        RunOutput {
            items: vec![OutputItem {
                agent_id: node.into(),
                message: msg,
                media: vec![],
                reasoning: vec![],
                logprobs: vec![],
            }],
        }
    }

    #[test]
    fn identical_and_empty_false_stability() {
        let runs = vec![
            run_with("a", Some(Content::Text("OK".into()))),
            run_with("a", Some(Content::Text(" ok ".into()))),
            run_with("a", Some(Content::Text("OK".into()))),
        ];
        let s = &evaluate_stability(&runs)[0];
        assert_eq!(s.distinct_values, 1);
        assert_eq!(s.entropy_bits, 0.0);
        assert_eq!(s.disagreement, 0.0);
        assert!(s.all_identical);
        assert_eq!(s.empty_rate, 0.0);

        // False stability: all empty -> zero entropy, but empty_rate == 1.0
        let empty_runs = vec![run_with("b", None), run_with("b", Some(Content::Text("   ".into())))];
        let e = &evaluate_stability(&empty_runs)[0];
        assert_eq!(e.entropy_bits, 0.0);
        assert_eq!(e.empty_rate, 1.0);
    }

    #[test]
    fn split_distribution_miller_madow() {
        let runs = vec![
            run_with("n", Some(Content::Text("yes".into()))),
            run_with("n", Some(Content::Text("yes".into()))),
            run_with("n", Some(Content::Text("no".into()))),
            run_with("n", Some(Content::Text("no".into()))),
        ];
        let s = &evaluate_stability(&runs)[0];
        assert_eq!(s.distinct_values, 2);
        // 1.0 bit + 1 / (8 * ln 2)
        let expected_h = 1.0 + 1.0 / (8.0 * std::f64::consts::LN_2);
        assert!((s.entropy_bits - expected_h).abs() < 1e-9);
        // 4 out of 6 pairs disagree
        assert!((s.disagreement - 4.0 / 6.0).abs() < 1e-9);
        assert!(!s.all_identical);
    }
}
