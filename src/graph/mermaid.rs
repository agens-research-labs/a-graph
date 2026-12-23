//! Renders a validated graph (`Nodes` + `Edges`) as a Mermaid `flowchart TD` diagram.

use std::fmt::Write;

use super::edges::{Edges, Group, Pattern, React, Step};
use super::nodes::{Entity, Nodes};

/// Renders `nodes` and `edges` as a Mermaid `flowchart TD` diagram.
pub fn to_mermaid(nodes: &Nodes, edges: &Edges) -> String {
    let mut r = Renderer {
        nodes,
        out: String::from("flowchart TD\n"),
        next_id: 0,
        next_sub: 0,
    };
    let mut prev: Vec<String> = Vec::new();
    if let Some(s) = edges.start() {
        let id = r.emit_entity(s, 1);
        prev = vec![id];
    }
    for step in edges.steps() {
        let (entries, exits) = r.emit_step(step, 1);
        for p in &prev {
            for e in &entries {
                let _ = writeln!(r.out, "    {p} --> {e}");
            }
        }
        prev = exits;
    }
    if let Some(e) = edges.end() {
        let id = r.emit_entity(e, 1);
        for p in &prev {
            let _ = writeln!(r.out, "    {p} --> {id}");
        }
    }
    r.out
}

struct Renderer<'a> {
    nodes: &'a Nodes,
    out: String,
    next_id: usize,
    next_sub: usize,
}

impl<'a> Renderer<'a> {
    fn fresh_node(&mut self) -> String {
        let id = format!("n{}", self.next_id);
        self.next_id += 1;
        id
    }

    fn fresh_sub(&mut self) -> String {
        let id = format!("g{}", self.next_sub);
        self.next_sub += 1;
        id
    }

    fn label(&self, entity: Entity) -> String {
        let raw = self.nodes.id(entity).unwrap_or("node");
        raw.replace('"', "\\\"")
    }

    fn emit_entity(&mut self, entity: Entity, depth: usize) -> String {
        let indent = "    ".repeat(depth);
        let id = self.fresh_node();
        let label = self.label(entity);
        let is_judge = self.nodes.validation().get(entity).is_some();
        if is_judge {
            let _ = writeln!(self.out, "{indent}{id}{{\"{label} (judge)\"}}");
        } else {
            let _ = writeln!(self.out, "{indent}{id}[\"{label}\"]");
        }
        id
    }

    /// Emits a `Step` and returns `(entry_ids, exit_ids)`.
    fn emit_step(&mut self, step: &Step, depth: usize) -> (Vec<String>, Vec<String>) {
        match step {
            Step::Node(entity) => {
                let id = self.emit_entity(*entity, depth);
                (vec![id.clone()], vec![id])
            }
            Step::Group(group) => self.emit_group(group, depth),
            Step::React(react) => self.emit_react(react, depth),
        }
    }

    fn emit_group(&mut self, group: &Group, depth: usize) -> (Vec<String>, Vec<String>) {
        let indent = "    ".repeat(depth);
        let inner = "    ".repeat(depth + 1);
        let sub = self.fresh_sub();
        let title = match group.pattern {
            Pattern::Linear => "linear".to_string(),
            Pattern::Parallel => "parallel".to_string(),
            Pattern::Concurrent => match group.limit {
                Some(n) => format!("concurrent (limit {n})"),
                None => "concurrent".to_string(),
            },
            Pattern::Batch => "batch".to_string(),
        };
        let _ = writeln!(self.out, "{indent}subgraph {sub}[\"{title}\"]");
        let in_id = self.emit_entity(group.r#in, depth + 1);
        let mut branch_exits = Vec::new();
        for branch in &group.fan {
            let (entries, exits) = self.emit_step(branch, depth + 1);
            for e in &entries {
                let _ = writeln!(self.out, "{inner}{in_id} --> {e}");
            }
            branch_exits.extend(exits);
        }
        let exits = match group.out {
            Some(out_entity) => {
                let out_id = self.emit_entity(out_entity, depth + 1);
                for bx in &branch_exits {
                    let _ = writeln!(self.out, "{inner}{bx} --> {out_id}");
                }
                vec![out_id]
            }
            None => branch_exits,
        };
        let _ = writeln!(self.out, "{indent}end");
        (vec![in_id], exits)
    }

    fn emit_react(&mut self, react: &React, depth: usize) -> (Vec<String>, Vec<String>) {
        let indent = "    ".repeat(depth);
        let inner = "    ".repeat(depth + 1);
        let sub = self.fresh_sub();
        let _ = writeln!(
            self.out,
            "{indent}subgraph {sub}[\"react (max {})\" ]",
            react.max_iterations
        );
        let ctrl_id = self.emit_entity(react.controller, depth + 1);
        for worker in &react.workers {
            let (entries, _) = self.emit_step(worker, depth + 1);
            for e in &entries {
                let _ = writeln!(self.out, "{inner}{ctrl_id} <--> {e}");
            }
        }
        let _ = writeln!(self.out, "{indent}end");
        (vec![ctrl_id.clone()], vec![ctrl_id])
    }
}
