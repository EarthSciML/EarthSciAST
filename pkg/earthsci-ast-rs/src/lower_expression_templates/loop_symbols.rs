//! The loop symbols in scope at each node of an expression tree (esm-spec
//! §4.3, "Shadowing").

use super::*;
use std::collections::HashSet;

/// The loop symbols in scope at one node.
pub(super) type LoopSymbols = Rc<HashSet<String>>;

/// `bound` with the loop symbols the object node `fields` binds for its
/// children. A `ranges` key is no substitution site (§9.6.1), so in the body
/// `bv` views one spelled as a parameter does not bind that parameter.
pub(super) fn names_bound_in(
    fields: &[(String, Sv)],
    bound: &LoopSymbols,
    bv: Option<&BodyView>,
) -> LoopSymbols {
    let mut names: Vec<&String> = Vec::new();
    if let Some(SNode::Obj(ranges)) = obj_get(fields, "ranges").map(|v| &**v) {
        let is_param = |k: &String| bv.is_some_and(|view| view.params.contains(k));
        names.extend(ranges.iter().map(|(k, _)| k).filter(|k| !is_param(k)));
    }
    if let Some(SNode::Arr(items)) = obj_get(fields, "output_idx").map(|v| &**v) {
        names.extend(items.iter().filter_map(|v| match &**v {
            SNode::Str(s) => Some(s),
            _ => None,
        }));
    }
    if obj_op(fields) == Some("integral")
        && let Some(SNode::Str(s)) = obj_get(fields, "var").map(|v| &**v)
    {
        names.push(s);
    }
    if names.is_empty() {
        return bound.clone();
    }
    Rc::new(bound.iter().chain(names).cloned().collect())
}

/// The loop symbols in scope at each object of a tree.
#[derive(Default)]
pub(super) struct LoopScopes {
    /// The objects below a binder. A document tree holds each object once.
    below: PtrMemo<LoopSymbols>,
    none: LoopSymbols,
}

impl LoopScopes {
    pub(super) fn of(tree: &Sv, bv: Option<&BodyView>) -> Self {
        let mut scopes = Self::default();
        let none = scopes.none.clone();
        scopes.walk(tree, &none, bv);
        scopes
    }

    pub(super) fn at(&self, node: &Sv) -> &LoopSymbols {
        self.below.get(node).unwrap_or(&self.none)
    }

    fn walk(&mut self, node: &Sv, bound: &LoopSymbols, bv: Option<&BodyView>) {
        match &**node {
            SNode::Arr(items) => items.iter().for_each(|v| self.walk(v, bound, bv)),
            SNode::Obj(fields) => {
                if !bound.is_empty() {
                    self.below.insert(node, bound.clone());
                }
                let inner = names_bound_in(fields, bound, bv);
                for (k, v) in fields {
                    match obj_get(fields, "lhs").map(|lhs| &**lhs) {
                        // A `faq` on the left-hand side of an equation binds its
                        // symbols over the right-hand side too (esm-spec §4.3).
                        Some(SNode::Obj(lhs)) if k == "rhs" => {
                            self.walk(v, &names_bound_in(lhs, &inner, bv), bv);
                        }
                        _ => self.walk(v, &inner, bv),
                    }
                }
            }
            _ => {}
        }
    }
}
