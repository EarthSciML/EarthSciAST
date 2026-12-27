//! Where the arguments of a call land in the body of the called definition
//! (esm-spec §9.6.3 constraint 5, "Captured arguments").
//!
//! Substitution puts an argument where the body spells the parameter. When a
//! loop is around the parameter there, and the argument reads a name that the
//! loop binds, the expansion reads the loop index. What a definition's expansion
//! puts around each of its parameters is computed once, without expanding
//! anything.

use super::called_bodies::{as_name, bindings_of, each_child, join_names, params_of};
use super::*;
use std::collections::{BTreeMap, HashMap, HashSet};

/// The definition whose body reads a parameter inside a loop, and the parameter.
type Origin = (String, String);

/// The loops around an expression, each with the parameter that brought the
/// expression into it, or `None` for a loop of the body the expression is in.
type Around = BTreeMap<String, Option<Origin>>;

/// The name each parameter of a definition gives a loop.
type LoopNames = BTreeMap<String, String>;

/// What an expansion does with the names it is given.
#[derive(Default)]
struct Landing {
    /// For each parameter it reads, the loops around it.
    params: BTreeMap<String, BTreeMap<String, Origin>>,
    /// Loops surrounding every read of each parameter.
    always: HashMap<String, HashSet<String>>,
    /// The names it reads that are no parameter and that no loop in it binds.
    names: HashSet<String>,
    /// The names its own calls pass into a loop of that name.
    captured: BTreeMap<String, Origin>,
    /// The parameters that name a loop.
    loop_params: HashSet<String>,
}

/// A variable passed into a loop of its name.
pub(super) struct Captured {
    pub(super) name: String,
    /// The definition whose body reads `param` inside the loop.
    pub(super) definition: String,
    pub(super) param: String,
}

/// Finds the captured arguments of the calls that `named`, the registry of a
/// component, resolves.
pub(super) struct CapturedArguments<'a> {
    named: &'a Named,
    landings: HashMap<(String, LoopNames), Rc<Landing>>,
}

impl<'a> CapturedArguments<'a> {
    pub(super) fn new(named: &'a Named) -> Self {
        Self {
            named,
            landings: HashMap::new(),
        }
    }

    /// The first name of `declared` that the reference `call`, or a call in the
    /// body it names, passes into a loop of that name. `call` stands inside loops
    /// over `bound`, whose names are loop indices.
    pub(super) fn find(
        &mut self,
        call: &Sv,
        bound: &HashSet<String>,
        declared: &HashSet<String>,
    ) -> Option<Captured> {
        let SNode::Obj(fields) = &**call else {
            return None;
        };
        let first = |landing: &Landing| {
            let hit = landing.captured.iter().find(|(n, _)| declared.contains(*n));
            hit.map(|(name, (definition, param))| Captured {
                name: name.clone(),
                definition: definition.clone(),
                param: param.clone(),
            })
        };
        let callee = self.callee(fields, &LoopNames::new());
        let mut loops = callee.params.values().flat_map(BTreeMap::keys);
        if !loops.any(|name| declared.contains(name)) {
            return first(&callee);
        }
        let mut walk = LandingWalk {
            arguments: self,
            definition: "",
            params: LoopNames::new(),
            view: view_of(HashSet::new()),
            out: Landing::default(),
        };
        let bound = Scope {
            bound: Rc::new(bound.clone()),
            ..Scope::default()
        };
        walk.walk(call, &bound, &Around::new());
        first(&walk.out)
    }

    /// The [`Landing`] of what the reference `call` names. The call stands in a
    /// body whose parameters give loops the names `loop_names`.
    fn callee(&mut self, call: &[(String, Sv)], loop_names: &LoopNames) -> Rc<Landing> {
        let name = obj_get(call, "name").and_then(as_name);
        let name = name.map_or("", String::as_str);
        let generic = self.landing(name, LoopNames::new());
        if generic.loop_params.is_empty() {
            return generic;
        }
        let bindings = bindings_of(call).iter();
        let given = bindings.filter(|(p, _)| generic.loop_params.contains(p));
        let given = given.filter_map(|(p, v)| {
            let v = as_name(v)?;
            Some((p.clone(), loop_names.get(v).unwrap_or(v).clone()))
        });
        self.landing(name, given.collect())
    }

    /// The names, as `call` spells them, that it gives by other parameters to
    /// loops around `param`, and that no loop of the body itself has there. In
    /// the argument for `param` such a name is the index of that loop.
    fn loops_named_by(
        &mut self,
        call: &[(String, Sv)],
        param: &str,
        loop_names: &LoopNames,
    ) -> HashSet<String> {
        let name = obj_get(call, "name").and_then(as_name);
        let generic = self.landing(name.map_or("", String::as_str), LoopNames::new());
        let Some(loops) = generic.params.get(param) else {
            return HashSet::new();
        };
        let is_own =
            |name: &String| loops.contains_key(name) && !generic.loop_params.contains(name);
        let named = loops
            .keys()
            .filter(|name| generic.loop_params.contains(*name));
        named
            .filter_map(|p| obj_get(bindings_of(call), p).and_then(as_name))
            .filter(|v| !is_own(loop_names.get(*v).unwrap_or(v)))
            .cloned()
            .collect()
    }

    /// The [`Landing`] of the definition `name` for a call that binds
    /// `loop_names` to the parameters which name its loops. Computed once.
    fn landing(&mut self, name: &str, loop_names: LoopNames) -> Rc<Landing> {
        let key = (name.to_string(), loop_names);
        if let Some(landing) = self.landings.get(&key) {
            return landing.clone();
        }
        let mut landing = Landing::default();
        if let Some(SNode::Obj(decl)) = self.named.get(name).map(|decl| &**decl)
            && let Some(body) = obj_get(decl, "body")
        {
            let params = params_of(decl);
            let mut names: LoopNames = params.iter().map(|p| (p.clone(), p.clone())).collect();
            names.extend(key.1.clone());
            let mut walk = LandingWalk {
                arguments: self,
                definition: name,
                params: names,
                view: view_of(params),
                out: landing,
            };
            walk.walk(body, &Scope::default(), &Around::new());
            landing = walk.out;
        }
        let landing = Rc::new(landing);
        self.landings.insert(key, landing.clone());
        landing
    }
}

fn view_of(params: HashSet<String>) -> BodyView {
    BodyView {
        params,
        lit: HashMap::new(),
        kinds: HashMap::new(),
    }
}

/// The loops around an expression where it is written.
#[derive(Clone, Default)]
struct Scope {
    /// Their names.
    bound: LoopSymbols,
    /// The names that are a loop's index there: those of the parameters that name
    /// one, and those the call gives a loop.
    indices: LoopSymbols,
    always: LoopSymbols,
    mixed: LoopSymbols,
}

/// Fills `out` from the body of `definition`, whose parameters are `params`, each
/// with the name it gives a loop; or from a call in a field of a component, which
/// has no parameters.
struct LandingWalk<'w, 'a> {
    arguments: &'w mut CapturedArguments<'a>,
    definition: &'w str,
    params: LoopNames,
    view: BodyView,
    out: Landing,
}

impl LandingWalk<'_, '_> {
    /// Record what the expression `x` reads. `around` holds the loops that are
    /// around it in the expansion: those of `scope`, and those of the definitions
    /// it is passed to.
    fn walk(&mut self, x: &Sv, scope: &Scope, around: &Around) {
        let fields = match &**x {
            SNode::Str(name) => return self.leaf(name, scope, around),
            SNode::Obj(fields) => fields,
            _ => return,
        };
        match obj_op(fields) {
            Some(APPLY_OP) => return self.call(fields, scope, around),
            // The `args` of an `enum` name it and a member.
            None | Some("enum") => return,
            Some(_) => {}
        }
        let (loops, own) = self.loops(fields);
        let entered = (!loops.is_empty()).then(|| {
            self.out.loop_params.extend(own.iter().cloned());
            let mut around = around.clone();
            around.extend(loops.iter().map(|name| (name.clone(), None)));
            let scope = Scope {
                always: Rc::new(scope.always.union(&loops).cloned().collect()),
                mixed: scope.mixed.clone(),
                bound: Rc::new(scope.bound.union(&loops).cloned().collect()),
                indices: Rc::new(scope.indices.union(&own).cloned().collect()),
            };
            (scope, around)
        });
        let (scope, around) = match &entered {
            Some((scope, around)) => (scope, around),
            None => (scope, around),
        };
        for name in join_names(fields) {
            self.leaf(name, scope, around);
        }
        each_child(fields, &mut |child| self.walk(child, scope, around));
    }

    /// The names of the loops the node `fields` binds, and the parameters that
    /// name one.
    fn loops(&self, fields: &[(String, Sv)]) -> (HashSet<String>, HashSet<String>) {
        let symbols = names_bound_in(fields, &LoopSymbols::default(), Some(&self.view));
        let named = |s: &String| self.params.get(s).unwrap_or(s).clone();
        let mut loops: HashSet<String> = symbols.iter().map(named).collect();
        // A `ranges` key is no substitution site (esm-spec §9.6.1).
        if let Some(SNode::Obj(ranges)) = obj_get(fields, "ranges").map(|v| &**v) {
            loops.extend(ranges.iter().map(|(key, _)| key.clone()));
        }
        let own = symbols.iter().filter(|s| self.params.contains_key(*s));
        (loops, own.cloned().collect())
    }

    fn leaf(&mut self, name: &String, scope: &Scope, around: &Around) {
        if scope.indices.contains(name) {
            return;
        }
        if !self.params.contains_key(name) {
            if scope.mixed.contains(name) {
                self.name(name, scope, &Around::new());
            } else {
                self.name(name, scope, around);
            }
        } else {
            self.out
                .always
                .entry(name.clone())
                .and_modify(|common| common.retain(|n| scope.always.contains(n)))
                .or_insert_with(|| (*scope.always).clone());
            let lands = self.out.params.entry(name.clone()).or_default();
            for (loop_name, origin) in around {
                if scope.mixed.contains(name) && self.params.get(name) == Some(loop_name) {
                    continue;
                }
                lands.entry(loop_name.clone()).or_insert_with(|| {
                    let here = || (self.definition.to_string(), name.clone());
                    origin.clone().unwrap_or_else(here)
                });
            }
        }
    }

    /// Record a read of `name`, which is no parameter of the body.
    fn name(&mut self, name: &String, scope: &Scope, around: &Around) {
        if scope.bound.contains(name) {
            return;
        }
        self.out.names.insert(name.clone());
        if let Some(Some(origin)) = around.get(name) {
            self.capture(name, origin);
        }
    }

    fn capture(&mut self, name: &str, origin: &Origin) {
        let captured = self.out.captured.entry(name.to_owned());
        captured.or_insert_with(|| origin.clone());
    }

    fn call(&mut self, call: &[(String, Sv)], scope: &Scope, around: &Around) {
        let callee = self.arguments.callee(call, &self.params);
        for name in &callee.names {
            self.name(name, scope, around);
        }
        for (name, origin) in &callee.captured {
            self.capture(name, origin);
        }
        for (param, given) in bindings_of(call) {
            if let Some(given) = as_name(given)
                && callee.loop_params.contains(param)
                && self.params.contains_key(given)
            {
                self.out.loop_params.insert(given.clone());
            }
            // The expansion does not hold an argument the called body does not read.
            if let Some(lands) = callee.params.get(param) {
                let named = self.arguments.loops_named_by(call, param, &self.params);
                let certain = &callee.always[param];
                let mut indices = (*scope.indices).clone();
                // Mixed reads survive outside the named loop, exempt from that loop alone.
                let mut mixed = (*scope.mixed).clone();
                mixed.retain(|v| !lands.contains_key(self.params.get(v).unwrap_or(v)));
                for v in named {
                    let resolved = self.params.get(&v).unwrap_or(&v);
                    if certain.contains(resolved) {
                        indices.insert(v);
                    } else if !around.contains_key(resolved) || scope.mixed.contains(&v) {
                        mixed.insert(v);
                    }
                }
                let lands = lands.iter().map(|(n, at)| (n.clone(), Some(at.clone())));
                let mut inside: Around = lands.collect();
                inside.extend(around.clone());
                let scope = Scope {
                    bound: scope.bound.clone(),
                    indices: Rc::new(indices),
                    mixed: Rc::new(mixed),
                    always: Rc::new(scope.always.union(certain).cloned().collect()),
                };
                self.walk(given, &scope, &inside);
            }
        }
    }
}
