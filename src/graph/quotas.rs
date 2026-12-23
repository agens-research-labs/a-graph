//! `graph.max_total_tokens` and `graph.max_model_calls`: run-level resource quotas.

use std::sync::atomic::{AtomicU64, Ordering};

use serde_norway::Value;

use crate::error::{Error, Errors, Path, Phase, Rule};
use crate::schema::key;

/// Manager for run-level resource quotas (`graph.max_total_tokens`, `graph.max_model_calls`).
#[derive(Debug)]
pub struct Quotas {
    max_total_tokens: Option<u64>,
    max_model_calls: Option<u64>,
    used_tokens: AtomicU64,
    used_calls: AtomicU64,
}

impl Quotas {
    /// Builds from `graph.max_total_tokens` and `graph.max_model_calls`.
    pub fn build(max_total_tokens: Option<Value>, max_model_calls: Option<Value>) -> Result<Self, Errors> {
        let mut errs = Vec::new();
        let tokens = read_positive(max_total_tokens, key::MAX_TOTAL_TOKENS, &mut errs);
        let calls = read_positive(max_model_calls, key::MAX_MODEL_CALLS, &mut errs);
        if errs.is_empty() {
            Ok(Self {
                max_total_tokens: tokens,
                max_model_calls: calls,
                used_tokens: AtomicU64::new(0),
                used_calls: AtomicU64::new(0),
            })
        } else {
            Err(Errors(errs))
        }
    }

    pub fn reset(&self) {
        self.used_tokens.store(0, Ordering::SeqCst);
        self.used_calls.store(0, Ordering::SeqCst);
    }

    /// Checks quotas before making one model call and reserves one call slot.
    pub fn before_call(&self) -> Result<(), String> {
        self.before_batch_calls(1)
    }

    /// Checks quotas before submitting `count` model calls (single call or batch chunk).
    pub fn before_batch_calls(&self, count: u64) -> Result<(), String> {
        if let Some(limit) = self.max_total_tokens {
            let used = self.used_tokens.load(Ordering::SeqCst);
            if used >= limit {
                return Err(format!("graph quota reached: `max_total_tokens` ({used} >= {limit})"));
            }
        }
        if let Some(limit) = self.max_model_calls {
            let prev = self.used_calls.fetch_add(count, Ordering::SeqCst);
            let next = prev.saturating_add(count);
            if next > limit {
                self.used_calls.fetch_sub(count, Ordering::SeqCst);
                return Err(format!("graph quota reached: `max_model_calls` ({next} > {limit})"));
            }
        }
        Ok(())
    }

    /// Records tokens consumed by a completed call (single or batch).
    /// Already-paid answers are never discarded; subsequent calls see the updated total.
    pub fn record_tokens(&self, tokens: u64) {
        self.used_tokens.fetch_add(tokens, Ordering::SeqCst);
    }
}

fn read_positive(val: Option<Value>, field: &str, errs: &mut Vec<Error>) -> Option<u64> {
    let v = val?;
    let at = Path::root().key(key::GRAPH).key(field);
    match serde_norway::from_value::<u64>(v) {
        Ok(0) => {
            errs.push(Error::new(Phase::Interpretation, at, Rule::BadValue, "at least 1"));
            None
        }
        Ok(n) => Some(n),
        Err(e) => {
            errs.push(Error::new(Phase::Interpretation, at, Rule::BadValue, e.to_string()));
            None
        }
    }
}
