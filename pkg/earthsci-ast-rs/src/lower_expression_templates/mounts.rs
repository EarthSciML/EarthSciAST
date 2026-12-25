use super::*;

use std::collections::{BTreeMap, HashMap};

// ===========================================================================
// Template definitions across a §4.7 mount edge (esm-spec §9.6.4 rule 1)
// ===========================================================================
//
// A mounted leaf keeps its references: it is lowered in its own file, and
// each of its components keeps the match-less template definitions its
// references read ([`mounted_registries`]). At a top-level mount that block is
// the mounted component's registry; at a subsystem mount the mounting
// component's lowering merges it into its own registry
// ([`hoist_mounted_templates`]) by flatten's registry-merge rule
// ([`merge_flat_registry`]). Nothing here expands a reference.

/// The lowered leaf `doc` with each component's `expression_templates` block
/// kept for the mounting document: the match-less entries (the `match` rules
/// have fired in the leaf, and a rule a firing referenced is materialized
/// match-less) that a reference reaches, one of the component's own or one in
/// `received`, the coupling transforms the mounted component receives (esm-spec
/// §10.4). `keep_all` keeps every match-less entry. Mirrors the Julia reference
/// `_mounted_registries!`.
pub(crate) fn mounted_registries<'a>(
    doc: &mut Value,
    received: impl Iterator<Item = &'a Value>,
    keep_all: bool,
) {
    let mut asked = Vec::new();
    received.for_each(|transform| collect_apply_names(transform, &mut asked));
    let Some(root) = doc.as_object_mut() else {
        return;
    };
    for compkind in ["models", "reaction_systems"] {
        let Some(Value::Object(comps)) = root.get_mut(compkind) else {
            continue;
        };
        for comp in comps.values_mut() {
            let Value::Object(comp) = comp else {
                continue;
            };
            let Some(Value::Object(block)) = comp.get("operators") else {
                continue;
            };
            let reached = (!keep_all).then(|| {
                let mut names = asked.clone();
                for (k, v) in comp.iter() {
                    if k != "operators" {
                        collect_apply_names(v, &mut names);
                    }
                }
                super::emit::ref_closure(&names.into_iter().collect(), &build_named(block))
            });
            let keep: Map<String, Value> = block
                .iter()
                .filter(|(n, d)| {
                    d.get("match").is_none() && reached.as_ref().is_none_or(|r| r.contains(*n))
                })
                .map(|(n, d)| (n.clone(), d.clone()))
                .collect();
            if keep.is_empty() {
                comp.shift_remove("operators");
            } else {
                comp.insert("operators".to_string(), Value::Object(keep));
                comp.insert(MOUNTED_KEY.to_string(), mounted_mark());
            }
        }
    }
}

/// The subsystems below `node` that carry a template block — a mount point,
/// or an authored subsystem with its own block — at any depth, as key paths,
/// each before those below it. Mirrors the Julia reference
/// `_collect_mounted_blocks!`.
fn collect_mounted_blocks(
    node: &Map<String, Value>,
    prefix: &[String],
    out: &mut Vec<Vec<String>>,
) {
    let Some(Value::Object(subs)) = node.get("subsystems") else {
        return;
    };
    for (k, sub) in subs {
        let Value::Object(sub) = sub else {
            continue;
        };
        let mut path = prefix.to_vec();
        path.push(k.clone());
        if sub.get("operators").is_some_and(Value::is_object) {
            out.push(path.clone());
        }
        collect_mounted_blocks(sub, &path, out);
    }
}

/// The subsystem of `comp` at the key path `path`.
pub(super) fn subsystem_at_mut<'a>(
    comp: &'a mut Map<String, Value>,
    path: &[String],
) -> Option<&'a mut Map<String, Value>> {
    let mut node = comp;
    for k in path {
        node = node
            .get_mut("subsystems")?
            .as_object_mut()?
            .get_mut(k)?
            .as_object_mut()?;
    }
    Some(node)
}

/// The names a registry merge renamed, per owner path (`""`: the component
/// itself): old name to merged name.
pub(super) type Renames = HashMap<String, HashMap<String, String>>;

/// Rename the references in `node`'s subsystems. A reference in a subsystem
/// names the entry of the innermost subsystem around it that owns the name,
/// else the component's, so each follows its own owner's `renames` over those
/// of the owners around it (`inherited`). `in_force` receives the result for
/// each path. Mirrors the Julia reference `_rename_subsystem_refs!`.
fn rename_subsystem_refs(
    node: &mut Map<String, Value>,
    renames: &Renames,
    inherited: &HashMap<String, String>,
    prefix: &str,
    in_force: &mut Renames,
) {
    let Some(Value::Object(subs)) = node.get_mut("subsystems") else {
        return;
    };
    for (name, sub) in subs.iter_mut() {
        let Value::Object(sub) = sub else {
            continue;
        };
        let path = join_path(prefix, name);
        let mut rn = inherited.clone();
        rn.extend(
            renames
                .get(&path)
                .into_iter()
                .flatten()
                .map(|(k, v)| (k.clone(), v.clone())),
        );
        if !rn.is_empty() {
            for (k, v) in sub.iter_mut() {
                if k != "operators" && k != "subsystems" {
                    rename_apply_refs(v, &rn);
                }
            }
        }
        rename_subsystem_refs(sub, renames, &rn, &path, in_force);
        in_force.insert(path, rn);
    }
}

/// `decl` carrying its `defines`, inferred under `name` when absent (esm-spec
/// §9.6.12). Mirrors the Julia reference `_with_defines`.
pub(crate) fn with_defines(name: &str, decl: &Value) -> Value {
    match decl {
        Value::Object(obj) if !obj.contains_key("defines") => {
            let mut nd = obj.clone();
            nd.insert(
                "defines".to_string(),
                Value::String(definition_defines(name, decl)),
            );
            Value::Object(nd)
        }
        _ => decl.clone(),
    }
}

/// The dotted subsystem path `name` below `prefix` (`""`: the component).
pub(super) fn join_path(prefix: &str, name: &str) -> String {
    if prefix.is_empty() {
        name.to_string()
    } else {
        format!("{prefix}.{name}")
    }
}

/// Who owns the registry entries a merge brought from subsystems.
#[derive(Default)]
pub(super) struct Owners {
    /// Per merged registry entry, the owner paths that carry it, `""` for the
    /// mounting component itself, `Sub` or `Sub.Inner` for a subsystem below it,
    /// each with the entry's place in that owner's block, its declaration order
    /// there. An entry with no record (no subsystem block was merged) is the
    /// component's own.
    pub(super) paths: HashMap<String, BTreeMap<String, usize>>,
    /// The owner paths a mount left. That component's own file has applied its
    /// definitions already (esm-spec §4.7).
    pub(super) mounted: Vec<String>,
}

impl Owners {
    /// Record the entries `names` of the owner `path`, in declaration order, each
    /// under the name the merge gave it (`renames`).
    fn add<'a>(
        &mut self,
        path: &str,
        names: impl Iterator<Item = &'a String>,
        renames: Option<&HashMap<String, String>>,
    ) {
        for (place, name) in names.enumerate() {
            let merged = renames.and_then(|m| m.get(name)).unwrap_or(name);
            let owners = self.paths.entry(merged.clone()).or_default();
            owners.insert(path.to_string(), place);
        }
    }
}

/// Merge into the component `comp`'s `operators` block the definitions its
/// subsystems carry (esm-spec §9.6.4 rule 1): those a model mounted as a
/// subsystem (esm-spec §4.7) brought with it, and those an authored subsystem
/// declares or imports, `match` rules included. Each such block joins `comp`'s by
/// flatten's registry-merge rule ([`merge_flat_registry`]): deep-equal entries
/// are kept once, and a name two non-equal entries share is renamed to
/// `<owner path>.<name>`, one entry per distinct definition (named after its
/// first owner), with each owner's references renamed in lockstep. The owner
/// path of `comp`'s own entries is `cname`, of a mounted block its subsystem
/// path below `comp` (`Sub` or `Sub.Inner`).
///
/// A mounted body keeps the mounted model's own names: its free names are read
/// in the scope of the subsystem that owns the reference, as an authored
/// body's are at its call site, so a leaf mounted twice brings two identical
/// blocks, which keep one definition. References follow the renames of the owner
/// they name ([`rename_subsystem_refs`]). `comp`'s `match` rules stay, ahead of
/// the merged entries. Mirrors the Julia reference `_hoist_mounted_templates!`.
///
/// Returns the owners of each merged entry ([`Owners`]), and the renames in force
/// at each subsystem path. A definition a subsystem brought is local to that
/// subsystem (esm-spec §4.7, §9.6.12): it resolves a call, fires as a `match`
/// rule, and counts for an arity, only at a position inside that subsystem;
/// references reach it from anywhere.
pub(super) fn hoist_mounted_templates(
    comp: &mut Map<String, Value>,
    cname: &str,
) -> (Owners, Renames) {
    comp.shift_remove(MOUNTED_KEY);
    let mut mounts: Vec<Vec<String>> = Vec::new();
    collect_mounted_blocks(comp, &[], &mut mounts);
    if mounts.is_empty() {
        return Default::default();
    }
    let own: Map<String, Value> = comp
        .get("operators")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    // Each entry records the defined operator it defines under the key it was
    // declared with, before a collision rename (esm-spec §9.6.12
    // "Provenance").
    // A subsystem can have the same spelling as the component. The NUL
    // distinguishes the component's rename map and never appears in an ESM name.
    let own_path = format!("\0{cname}");
    let mut blocks: Vec<(String, Map<String, Value>)> = vec![(
        own_path.clone(),
        own.iter()
            .filter(|(_, d)| d.get("match").is_none())
            .map(|(n, d)| (n.clone(), with_defines(n, d)))
            .collect(),
    )];
    for path in &mounts {
        let p = path.join(".");
        let sub = subsystem_at_mut(comp, path).expect("collected mount point");
        let block: Map<String, Value> = sub
            .get("operators")
            .and_then(Value::as_object)
            .map(|b| {
                b.iter()
                    .map(|(n, d)| (n.clone(), with_defines(n, d)))
                    .collect()
            })
            .unwrap_or_default();
        blocks.push((p, block));
    }
    let rule_names = own
        .iter()
        .filter(|(_, d)| d.get("match").is_some())
        .map(|(name, _)| name.clone())
        .collect();
    let (merged, rename) = merge_registry(&blocks, &rule_names, Some(&own_path));
    let mut owners = Owners::default();
    owners.add("", own.keys(), rename.get(&own_path));
    for (path, block) in &blocks[1..] {
        owners.add(path, block.keys(), rename.get(path));
    }
    let rn = rename.get(&own_path);
    let mut newblock = Map::new();
    for (n, d) in &own {
        if d.get("match").is_none() {
            continue;
        }
        let mut d = d.clone();
        if let Some(rn) = rn {
            rename_apply_refs(&mut d, rn);
        }
        newblock.insert(n.clone(), d);
    }
    newblock.extend(merged);
    if let Some(rn) = rn {
        for (k, v) in comp.iter_mut() {
            if k != "operators" && k != "subsystems" {
                rename_apply_refs(v, rn);
            }
        }
    }
    let own_renames = rn.cloned().unwrap_or_default();
    let mut in_force = Renames::new();
    rename_subsystem_refs(comp, &rename, &own_renames, "", &mut in_force);
    in_force.insert(String::new(), own_renames);
    for path in &mounts {
        let sub = subsystem_at_mut(comp, path).expect("collected mount point");
        sub.shift_remove("operators");
        if sub
            .shift_remove(MOUNTED_KEY)
            .is_some_and(|v| is_mounted_mark(&v))
        {
            owners.mounted.push(path.join("."));
        }
    }
    comp.insert("operators".to_string(), Value::Object(newblock));
    (owners, in_force)
}
