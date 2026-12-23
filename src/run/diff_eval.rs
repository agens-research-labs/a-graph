//! Statistical A/B comparison of two JSONL observability logs (`--diff-eval`).
//!
//! Decomposes output variability per node into total Shannon entropy `H(Y)`,
//! fixed-context conditional entropy `H(Y|X)` (grouping by identical `prompt`),
//! and context-induced mutual information `I(Y;X) = H(Y) - H(Y|X)`.
//! Reports paired differences, a deterministic 95% bootstrap confidence interval,
//! an exact two-sided sign test p-value, and `empty_rate` to flag false stability.

use std::collections::{BTreeMap, HashMap};

use serde::Serialize;
use serde_json::Value;

const BOOTSTRAP_RESAMPLES: usize = 4_000;
const BOOTSTRAP_SEED: u64 = 0x9e37_79b9_7f4a_7c15;

#[derive(Debug, Clone)]
pub struct Observation {
    pub node: String,
    pub prompt: String,
    pub answer: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct NodeStats {
    pub node: String,
    pub n: usize,
    pub h_y: f64,
    pub h_y_given_x: f64,
    pub i_y_x: f64,
    pub empty_rate: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct NodeDiff {
    pub node: String,
    pub a: NodeStats,
    pub b: NodeStats,
    pub delta_h_y: f64,
    pub delta_h_y_given_x: f64,
    pub delta_i_y_x: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct DiffReport {
    pub paired_nodes: usize,
    pub mean_delta_h_y: f64,
    pub bootstrap_ci_95: [f64; 2],
    pub sign_test_p_value: f64,
    pub nodes: Vec<NodeDiff>,
}

impl DiffReport {
    pub fn to_json(&self) -> String {
        serde_json::to_string_pretty(self).unwrap_or_else(|_| "{}".into())
    }
}

/// Extracts `model.call` observations from a JSONL observability log.
pub fn parse_jsonl_log(text: &str) -> Vec<Observation> {
    let mut out = Vec::new();
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(v) = serde_json::from_str::<Value>(trimmed) else {
            continue;
        };
        if v.get("code").and_then(Value::as_str) != Some("model.call") {
            continue;
        }
        let Some(node) = v.get("node").and_then(Value::as_str) else {
            continue;
        };
        let prompt = v.get("prompt").and_then(Value::as_str).unwrap_or_default().to_string();
        let answer = v.get("answer").and_then(Value::as_str).unwrap_or_default().to_string();
        out.push(Observation {
            node: node.to_string(),
            prompt,
            answer,
        });
    }
    out
}

/// Shannon entropy in bits for a discrete count distribution.
fn shannon_entropy(counts: &HashMap<&str, usize>, total: usize) -> f64 {
    if total == 0 {
        return 0.0;
    }
    let n = total as f64;
    let mut h = 0.0;
    for &c in counts.values() {
        if c > 0 {
            let p = (c as f64) / n;
            h -= p * p.log2();
        }
    }
    h
}

/// Computes `H(Y)`, `H(Y|X)`, `I(Y;X)`, and `empty_rate` per node.
pub fn summarize_nodes(obs: &[Observation]) -> BTreeMap<String, NodeStats> {
    let mut by_node: BTreeMap<&str, Vec<&Observation>> = BTreeMap::new();
    for o in obs {
        by_node.entry(o.node.as_str()).or_default().push(o);
    }
    let mut stats = BTreeMap::new();
    for (node, items) in by_node {
        let n = items.len();
        let mut y_counts: HashMap<&str, usize> = HashMap::new();
        let mut by_x: HashMap<&str, HashMap<&str, usize>> = HashMap::new();
        let mut empty = 0usize;
        for item in &items {
            if item.answer.trim().is_empty() {
                empty += 1;
            }
            *y_counts.entry(item.answer.as_str()).or_insert(0) += 1;
            *by_x
                .entry(item.prompt.as_str())
                .or_default()
                .entry(item.answer.as_str())
                .or_insert(0) += 1;
        }
        let h_y = shannon_entropy(&y_counts, n);
        let mut h_y_given_x = 0.0;
        for group in by_x.values() {
            let gn: usize = group.values().sum();
            let weight = (gn as f64) / (n as f64);
            h_y_given_x += weight * shannon_entropy(group, gn);
        }
        let i_y_x = (h_y - h_y_given_x).max(0.0);
        stats.insert(
            node.to_string(),
            NodeStats {
                node: node.to_string(),
                n,
                h_y,
                h_y_given_x,
                i_y_x,
                empty_rate: (empty as f64) / (n as f64),
            },
        );
    }
    stats
}

/// Deterministic xorshift64 PRNG for reproducible bootstrap resampling.
fn next_u64(state: &mut u64) -> u64 {
    let mut x = *state;
    x ^= x << 13;
    x ^= x >> 7;
    x ^= x << 17;
    *state = x;
    x
}

fn bootstrap_mean_ci_95(deltas: &[f64]) -> [f64; 2] {
    if deltas.is_empty() {
        return [0.0, 0.0];
    }
    let n = deltas.len();
    let mut rng = BOOTSTRAP_SEED;
    let mut means = Vec::with_capacity(BOOTSTRAP_RESAMPLES);
    for _ in 0..BOOTSTRAP_RESAMPLES {
        let mut sum = 0.0;
        for _ in 0..n {
            let idx = (next_u64(&mut rng) as usize) % n;
            sum += deltas[idx];
        }
        means.push(sum / (n as f64));
    }
    means.sort_by(|a, b| a.total_cmp(b));
    let lo = means[(0.025 * (BOOTSTRAP_RESAMPLES as f64)) as usize];
    let hi = means[((0.975 * (BOOTSTRAP_RESAMPLES as f64)) as usize).min(BOOTSTRAP_RESAMPLES - 1)];
    [lo, hi]
}

/// Exact two-sided binomial sign test p-value over non-zero paired differences.
fn sign_test_two_sided(deltas: &[f64]) -> f64 {
    let pos = deltas.iter().filter(|&&d| d > 1e-12).count();
    let neg = deltas.iter().filter(|&&d| d < -1e-12).count();
    let m = pos + neg;
    if m == 0 {
        return 1.0;
    }
    let k = pos.min(neg);
    // Compute sum_{i=0..=k} C(m, i) * 2^{-m} in log-free incremental form
    let mut binom = 1.0_f64;
    let mut tail = 1.0_f64;
    for i in 1..=k {
        binom = binom * ((m - i + 1) as f64) / (i as f64);
        tail += binom;
    }
    let p = 2.0 * tail * 0.5_f64.powi(m as i32);
    p.min(1.0)
}

/// Compares two JSONL observability logs across all shared nodes.
pub fn compare_jsonl(a_text: &str, b_text: &str) -> DiffReport {
    let a_map = summarize_nodes(&parse_jsonl_log(a_text));
    let b_map = summarize_nodes(&parse_jsonl_log(b_text));

    let mut nodes = Vec::new();
    let mut deltas = Vec::new();
    for (name, a) in &a_map {
        if let Some(b) = b_map.get(name) {
            let delta_h_y = b.h_y - a.h_y;
            let delta_h_y_given_x = b.h_y_given_x - a.h_y_given_x;
            let delta_i_y_x = b.i_y_x - a.i_y_x;
            deltas.push(delta_h_y);
            nodes.push(NodeDiff {
                node: name.clone(),
                a: a.clone(),
                b: b.clone(),
                delta_h_y,
                delta_h_y_given_x,
                delta_i_y_x,
            });
        }
    }
    let paired_nodes = deltas.len();
    let mean_delta_h_y = if paired_nodes == 0 {
        0.0
    } else {
        deltas.iter().sum::<f64>() / (paired_nodes as f64)
    };
    DiffReport {
        paired_nodes,
        mean_delta_h_y,
        bootstrap_ci_95: bootstrap_mean_ci_95(&deltas),
        sign_test_p_value: sign_test_two_sided(&deltas),
        nodes,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn entropy_decomposition_and_ab_diff() {
        // Log A: node "n1" varies across two different prompts (pure context-induced I(Y;X) = 1.0 bit)
        //        node "n2" produces empty answers (false stability: H(Y) = 0, empty_rate = 1.0)
        let log_a = [
            r#"{"code":"model.call","node":"n1","prompt":"ctx1","answer":"A"}"#,
            r#"{"code":"model.call","node":"n1","prompt":"ctx1","answer":"A"}"#,
            r#"{"code":"model.call","node":"n1","prompt":"ctx2","answer":"B"}"#,
            r#"{"code":"model.call","node":"n1","prompt":"ctx2","answer":"B"}"#,
            r#"{"code":"model.call","node":"n2","prompt":"p","answer":""}"#,
            r#"{"code":"model.call","node":"n2","prompt":"p","answer":"   "}"#,
        ]
        .join("\n");

        // Log B: node "n1" is contained (always "A"), H(Y) drops from 1.0 to 0.0
        //        node "n2" still stable with non-empty "ok"
        let log_b = [
            r#"{"code":"model.call","node":"n1","prompt":"ctx1","answer":"A"}"#,
            r#"{"code":"model.call","node":"n1","prompt":"ctx1","answer":"A"}"#,
            r#"{"code":"model.call","node":"n1","prompt":"ctx2","answer":"A"}"#,
            r#"{"code":"model.call","node":"n1","prompt":"ctx2","answer":"A"}"#,
            r#"{"code":"model.call","node":"n2","prompt":"p","answer":"ok"}"#,
            r#"{"code":"model.call","node":"n2","prompt":"p","answer":"ok"}"#,
        ]
        .join("\n");

        let report = compare_jsonl(&log_a, &log_b);
        assert_eq!(report.paired_nodes, 2);

        let n1 = report.nodes.iter().find(|n| n.node == "n1").unwrap();
        assert!((n1.a.h_y - 1.0).abs() < 1e-9);
        assert!(n1.a.h_y_given_x.abs() < 1e-9);
        assert!((n1.a.i_y_x - 1.0).abs() < 1e-9);
        assert!(n1.b.h_y.abs() < 1e-9);
        assert!((n1.delta_h_y - (-1.0)).abs() < 1e-9);

        let n2 = report.nodes.iter().find(|n| n.node == "n2").unwrap();
        assert!((n2.a.empty_rate - 1.0).abs() < 1e-9);
        assert!(n2.b.empty_rate.abs() < 1e-9);

        assert!(report.bootstrap_ci_95[0] <= report.mean_delta_h_y + 1e-9);
        assert!(report.mean_delta_h_y <= report.bootstrap_ci_95[1] + 1e-9);
        assert!((0.0..=1.0).contains(&report.sign_test_p_value));
    }
}
