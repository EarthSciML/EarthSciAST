use super::*;

// ============================================================================
// Caller override-key canonicalization (esm-spec §6.6.2)
// ============================================================================

/// Why a caller-supplied override key designates no single build-resolved name,
/// or why two of them designate the same one.
///
/// The three cases are kept apart deliberately, because the author's remedy
/// differs: an UNKNOWN key names nothing at all (a typo, a renamed parameter);
/// an AMBIGUOUS one names a local variable that two mounted components both
/// carry, so it must be qualified; a COLLISION is two keys designating the one
/// name, so one of them must be dropped.
#[derive(Debug, Clone)]
pub(crate) enum OverrideKeyError {
    /// The key matches no name under any of the §6.6.2 rules.
    Unknown(String),
    /// A key that is a dotted suffix of two or more qualified names.
    Ambiguous {
        /// The ambiguous local (or partially qualified) name as the caller
        /// spelled it.
        key: String,
        /// The qualified names that carry it as a suffix, sorted.
        candidates: Vec<String>,
    },
    /// Two or more NON-EXACT keys designate one build-resolved name.
    Collision {
        /// The build-resolved name the keys all designate.
        name: String,
        /// The colliding keys, sorted.
        keys: Vec<String>,
    },
}

pub(crate) use crate::reference_aliases::dotted_suffixes;

/// The COMPONENT / SUBSYSTEM names a rule-2 override key may name in its
/// leading segments (esm-spec §6.6.2 rule 2, §4.6).
///
/// Every non-final dotted segment of a build-resolved name is a namespace the
/// build itself carries (`Left.gain` ⇒ `Left`, `M.sub.A` ⇒ `M`, `sub`), and
/// `extra` supplies the namespaces the NAMES cannot show: the enclosing model's
/// own name on a single-model build, whose variables it does not qualify at all
/// (`ArrayCompiled::namespace`), and the contributing component names of a
/// flattened one (`FlattenMetadata::source_systems`).
pub(crate) fn namespace_scope<'a>(
    names: impl IntoIterator<Item = &'a str>,
    extra: impl IntoIterator<Item = &'a str>,
) -> HashSet<String> {
    let mut out: HashSet<String> = extra.into_iter().map(|s| s.to_string()).collect();
    for n in names {
        let mut rest = n;
        while let Some((head, tail)) = rest.split_once('.') {
            out.insert(head.to_string());
            rest = tail;
        }
    }
    out
}

/// A build's set of resolvable names, as [`canonicalize_override_keys`] asks
/// about it: whether a key is one of them, and which of them carry a key as a
/// dotted suffix. A name table answers from its keys; the state vector answers
/// from its per-array layout, so its per-cell names never have to exist as a
/// table.
pub(crate) trait KnownNames {
    /// Whether `key` is exactly one of the names.
    fn contains(&self, key: &str) -> bool;
    /// Every name carrying `key` as a PROPER dotted suffix
    /// ([`is_dotted_suffix`]), in any order, each once.
    fn suffix_owners(&self, key: &str) -> Vec<String>;
}

impl KnownNames for HashMap<String, usize> {
    fn contains(&self, key: &str) -> bool {
        self.contains_key(key)
    }

    fn suffix_owners(&self, key: &str) -> Vec<String> {
        self.keys()
            .filter(|n| is_dotted_suffix(n, key))
            .cloned()
            .collect()
    }
}

/// Whether `key` is one of `name`'s [`dotted_suffixes`]: what follows one of
/// its `.` separators.
pub(crate) fn is_dotted_suffix(name: &str, key: &str) -> bool {
    name.len() > key.len() && dotted_suffixes(name).any(|s| s == key)
}

/// Rewrite each caller override key onto the build-resolved name it designates
/// (esm-spec §6.6.2 "Unrecognized override keys"), or report why it designates
/// none. `known` is the build's own set of names — flattening-qualified
/// parameters (`M.A`) or state elements (`M.u`, `M.u[1]`). `namespaces` is the component / subsystem scope rule 2 validates
/// a key's leading segments against ([`namespace_scope`]).
///
/// Precedence, matching the Julia tree-walk `_canonicalize_override_keys` and
/// Python's `canonicalize_override_keys`:
///   1. an exact hit wins;
///   2. else a DOTTED key whose LONGEST dotted suffix is itself a name resolves
///      to it (`M.A` against a bare-named single-model system — the case the
///      old `normalize_override_keys` handled by stripping the `<namespace>.`
///      prefix — and `M.sub.A` against a single-model build whose mounted
///      subsystem parameter is `sub.A`: the §4.6 fully-qualified spelling of a
///      name the build carries in a shorter form). The suffixes are tried
///      longest first, so the most-qualified name wins; the trailing segment
///      is the last one tried. EVERY leading segment dropped along the way MUST
///      name a component or subsystem in `namespaces`, so a typo'd
///      `Missng.M.pert_amp` is reported rather than silently suffix-matched
///      onto `M.pert_amp`;
///   3. else a key that is a DOTTED SUFFIX of exactly ONE name resolves to it
///      — `A` against the flattened `M.A` (the bare case), and equally
///      `sub.g` against the flattened `P.sub.g`, the mounted-subsystem
///      spelling a single-model build carries as `sub.g` outright. Rules 2 and
///      3 are the two directions of one relationship: rule 2 for a key LONGER
///      than the name, rule 3 for a key SHORTER than it;
///   4. else a key carried as a suffix by two or more names is `Ambiguous`;
///   5. else it is `Unknown`.
///
/// Two NON-EXACT keys designating ONE name — `solo` (rule 3) and
/// `Doc.Left.solo` (rule 2) both landing on `Left.solo`, or `A.M.g` and `B.M.g`
/// both landing on `M.g` — is a document authoring error, reported as
/// `Collision` naming the resolved name and every colliding key. Picking a
/// winner among them would be a wrong answer rather than a missing one, and no
/// ranking of the rules can be right: the caller wrote two overrides and only
/// one of them can take effect. An EXACT hit is never part of a collision —
/// rule 1 identifies its name outright, so it wins over any suffix or bare
/// claim on that name and those claims are discarded.
///
/// Errors are reported for the lexicographically first offending key so the
/// diagnostic does not depend on `HashMap` iteration order.
pub(crate) fn canonicalize_override_keys<K: KnownNames + ?Sized>(
    known: &K,
    namespaces: &HashSet<String>,
    overrides: &HashMap<String, f64>,
    renames: &HashMap<String, String>,
) -> Result<HashMap<String, f64>, OverrideKeyError> {
    if overrides.is_empty() {
        return Ok(HashMap::new());
    }
    // Rule 0, ahead of everything: a key naming a state an `operator_compose`
    // renaming match DELETED (esm-libraries-spec §4.7.1 step 4) addresses a
    // quantity that MOVED, not one that never existed. `renames` is the map
    // flatten recorded, carried here on the compiled artifact; resolving through
    // it first is what keeps a document that merges `B.x` onto `A.x` addressable
    // by either spelling (issue #230). An EXPLICIT key for the survivor wins:
    // the caller who names the surviving state has said what they mean.
    let resolved;
    let overrides = if renames.is_empty() {
        overrides
    } else {
        resolved = resolve_merged_renames(overrides, renames);
        &resolved
    };
    // Which key(s) CLAIMED each resolved name. An exact hit (rule 1) is
    // recorded separately from the non-exact claims (rules 2 and 3) because it
    // WINS rather than collides.
    let mut out: HashMap<String, f64> = HashMap::new();
    let mut exact: HashSet<&str> = HashSet::new();
    let mut claims: HashMap<String, Vec<(&str, f64)>> = HashMap::new();
    let mut failures: Vec<OverrideKeyError> = Vec::new();
    for (k, v) in overrides {
        if known.contains(k) {
            exact.insert(k.as_str()); // rule 1: exact hit
            out.insert(k.clone(), *v);
            continue;
        }
        let name: String = if let Some(suffix) = dotted_suffix_hit(known, namespaces, k) {
            suffix.to_string() // rule 2: longest known dotted suffix under a real namespace
        } else {
            // Rule 3 admits EVERY proper suffix, not only the trailing
            // segment, so `P.sub.g` is reachable as `sub.g` as well as `g` — a
            // suffix carried by two or more names is ambiguous rather than
            // tie-broken.
            let mut cands = known.suffix_owners(k);
            match cands.len() {
                0 => {
                    failures.push(OverrideKeyError::Unknown(k.clone())); // rule 5
                    continue;
                }
                1 => cands.pop().expect("one candidate"), // rule 3: unique dotted-suffix alias
                _ => {
                    cands.sort();
                    failures.push(OverrideKeyError::Ambiguous {
                        key: k.clone(),
                        candidates: cands,
                    }); // rule 4
                    continue;
                }
            }
        };
        claims.entry(name).or_default().push((k.as_str(), *v));
    }
    for (name, mut cs) in claims {
        if exact.contains(name.as_str()) {
            continue; // rule 1 already identified this name outright
        }
        if cs.len() > 1 {
            let mut keys: Vec<String> = cs.iter().map(|(k, _)| (*k).to_string()).collect();
            keys.sort();
            failures.push(OverrideKeyError::Collision { name, keys });
            continue;
        }
        out.insert(name, cs.pop().expect("one claim").1);
    }
    if !failures.is_empty() {
        failures.sort_by(|a, b| override_key_of(a).cmp(override_key_of(b)));
        return Err(failures.swap_remove(0));
    }
    Ok(out)
}

/// Rule 2: the LONGEST dotted suffix of a dotted key `k` — every `<segment>.`
/// prefix dropped in turn, most-qualified first — that is itself a known name,
/// PROVIDED every segment dropped along the way names a component or subsystem
/// in `namespaces`. `None` for a bare key, when no suffix is known, or when a
/// leading segment names nothing: `M.sub.A` tries `sub.A` then `A` when `M` and
/// `sub` are real, a bare `A` tries nothing (rules 3–5 handle it), and
/// `Doc.Left.solo` in a build with no component `Doc` is rejected rather than
/// re-pointed at `Left.solo`.
fn dotted_suffix_hit<'k, K: KnownNames + ?Sized>(
    known: &K,
    namespaces: &HashSet<String>,
    k: &'k str,
) -> Option<&'k str> {
    let mut rest = k;
    while let Some((head, tail)) = rest.split_once('.') {
        if !namespaces.contains(head) {
            return None;
        }
        if known.contains(tail) {
            return Some(tail);
        }
        rest = tail;
    }
    None
}

/// How a caller key spells a declared name, strongest first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum KeyMatch {
    /// The key is the declared name.
    Exact,
    /// The key is the declared name under the built model's own prefix
    /// (`Model.x` for `x`, `Model.Sub.x` for `Sub.x`).
    ModelPrefixed,
    /// The key is a proper dotted suffix of the declared name: its last
    /// segment (`k` for `Sub.k`) or a partial qualification (`sub.g` for
    /// `P.sub.g`), as a `parameter_overrides` key may be (esm-spec §6.6.2).
    Suffix,
}

/// How `key` spells `name`, a name of the model `model` built alone (its
/// names model-local) or, with `None`, of a whole-document build (its names
/// qualified); `None` when it does not spell it.
pub(crate) fn key_spells(key: &str, name: &str, model: Option<&str>) -> Option<KeyMatch> {
    if key == name {
        return Some(KeyMatch::Exact);
    }
    if let Some(m) = model
        && key.strip_prefix(m).and_then(|r| r.strip_prefix('.')) == Some(name)
    {
        return Some(KeyMatch::ModelPrefixed);
    }
    (name.len() > key.len()
        && name.ends_with(key)
        && name.as_bytes()[name.len() - key.len() - 1] == b'.')
        .then_some(KeyMatch::Suffix)
}

/// A set of names indexed by every proper dotted suffix, so both
/// [`KnownNames`] questions are one hash lookup.
pub(crate) struct SuffixIndex {
    names: HashSet<String>,
    owners: HashMap<String, Vec<String>>,
}

impl SuffixIndex {
    pub(crate) fn new<'a>(names: impl IntoIterator<Item = &'a str>) -> Self {
        let mut out = SuffixIndex {
            names: HashSet::new(),
            owners: HashMap::new(),
        };
        for n in names {
            if !out.names.insert(n.to_string()) {
                continue;
            }
            for s in dotted_suffixes(n) {
                out.owners
                    .entry(s.to_string())
                    .or_default()
                    .push(n.to_string());
            }
        }
        out
    }
}

impl KnownNames for SuffixIndex {
    fn contains(&self, key: &str) -> bool {
        self.names.contains(key)
    }

    fn suffix_owners(&self, key: &str) -> Vec<String> {
        self.owners.get(key).cloned().unwrap_or_default()
    }
}

/// How the build spells the names of the model it builds, and so how a key
/// from outside the document reaches one of them.
///
/// Provider keys, gate targets, supplied arrays and scalar overrides all come
/// spelled `"<ModelPath>.<var>"` or bare, while the built model spells its
/// names one of two ways, and each way has its rule ([`KeyPolicy`]): a model
/// built alone reaches every name a key spells, the whole document follows
/// esm-spec §6.6.2.
#[derive(Clone, Debug)]
pub(crate) enum Spelling {
    /// One model built alone, the selected or the only one: its names are
    /// model-local (`x`, a mounted `Sub.x`).
    ModelLocal(String),
    /// The whole document, flattened: every name is `Model.var`.
    Qualified,
}

impl Spelling {
    /// A resolver over `names` by this spelling's rule, a rule-2 key's
    /// leading segments checked against the namespaces of `scope`.
    pub(crate) fn resolver<'a>(
        &self,
        names: impl IntoIterator<Item = &'a str>,
        scope: impl IntoIterator<Item = &'a str>,
    ) -> KeyResolver {
        let policy = match self {
            Spelling::ModelLocal(m) => KeyPolicy::EveryName { model: m.clone() },
            Spelling::Qualified => KeyPolicy::Spec,
        };
        KeyResolver::new(policy, names, namespace_scope(scope, []))
    }
}

/// Whether a scalar override (a `p` entry) can give `var` its value: a
/// parameter with no shape, or an empty one.
pub(crate) fn is_scalar_parameter(var: &crate::types::ModelVariable) -> bool {
    var.var_type == crate::types::VariableType::Parameter
        && var.shape.as_ref().is_none_or(|s| s.is_empty())
}

/// Which rule a [`KeyResolver`] maps a caller key by.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum KeyPolicy {
    /// esm-spec §6.6.2, as [`resolve_key`] applies it: a key designates at
    /// most one name, an exact name wins over every other spelling of it, a
    /// key two names end is ambiguous, and two non-exact keys for one name
    /// collide.
    Spec,
    /// One model built alone, its names model-local: a key reaches EVERY
    /// name it spells ([`key_spells`]) — the name itself, the name under the
    /// model's own prefix, or a name it is a dotted suffix of — so a bare `k`
    /// reaches a top-level `k` and a mounted `Leaf.k` alike. Each name takes
    /// the strongest key that reaches it.
    EveryName {
        /// The model built alone.
        model: String,
    },
}

/// One build's names, and the one rule by which a caller key (a `p` entry, a
/// const array, a provider) maps onto them.
pub(crate) struct KeyResolver {
    policy: KeyPolicy,
    index: SuffixIndex,
    namespaces: HashSet<String>,
}

impl KeyResolver {
    /// A resolver over `names` by `policy`. Under [`KeyPolicy::Spec`] a
    /// rule-2 key's leading segments must each be one of `namespaces`
    /// ([`namespace_scope`]).
    pub(crate) fn new<'a>(
        policy: KeyPolicy,
        names: impl IntoIterator<Item = &'a str>,
        namespaces: HashSet<String>,
    ) -> Self {
        KeyResolver {
            policy,
            namespaces,
            index: SuffixIndex::new(names),
        }
    }

    /// The names `key` spells ([`key_spells`]), strongest first, then by
    /// name: the name itself, the name under a model-local build's prefix,
    /// and every name `key` is a dotted suffix of.
    pub(crate) fn spells(&self, key: &str) -> Vec<(String, KeyMatch)> {
        let mut out: Vec<(String, KeyMatch)> = Vec::new();
        if self.index.contains(key) {
            out.push((key.to_string(), KeyMatch::Exact));
        }
        if let KeyPolicy::EveryName { model } = &self.policy
            && let Some(name) = key
                .strip_prefix(model.as_str())
                .and_then(|r| r.strip_prefix('.'))
            && self.index.contains(name)
        {
            out.push((name.to_string(), KeyMatch::ModelPrefixed));
        }
        out.extend(
            self.index
                .suffix_owners(key)
                .into_iter()
                .map(|n| (n, KeyMatch::Suffix)),
        );
        out.sort_by(|a, b| (a.1, &a.0).cmp(&(b.1, &b.0)));
        out
    }

    /// The names `key` designates under the policy, strongest first: none
    /// or one under [`KeyPolicy::Spec`] (an ambiguous key is an error), every
    /// name it spells under [`KeyPolicy::EveryName`].
    pub(crate) fn designates(
        &self,
        key: &str,
    ) -> Result<Vec<(String, KeyMatch)>, OverrideKeyError> {
        match &self.policy {
            KeyPolicy::EveryName { .. } => Ok(self.spells(key)),
            KeyPolicy::Spec => match resolve_key(&self.index, &self.namespaces, key) {
                KeyHit::Exact(n) => Ok(vec![(n, KeyMatch::Exact)]),
                KeyHit::Alias(n) => Ok(vec![(n, KeyMatch::Suffix)]),
                KeyHit::Ambiguous(candidates) => Err(OverrideKeyError::Ambiguous {
                    key: key.to_string(),
                    candidates,
                }),
                KeyHit::Unknown => Ok(Vec::new()),
            },
        }
    }

    /// Whether `key` designates any name, an ambiguous key included.
    pub(crate) fn designates_any(&self, key: &str) -> bool {
        self.designates(key).is_ok_and(|v| !v.is_empty()) || self.designates(key).is_err()
    }

    /// Each caller key of `keys` mapped onto the names it designates, as one
    /// map from name to the key that supplies it. A name designated by
    /// several keys takes the strongest (under [`KeyPolicy::Spec`] an exact
    /// key wins and two non-exact keys are a collision; under
    /// [`KeyPolicy::EveryName`] ties go to the first key in name order). A
    /// key that designates nothing is left out. Errors name the
    /// lexicographically first offending key.
    pub(crate) fn canonical<'k>(
        &self,
        keys: impl IntoIterator<Item = &'k str>,
    ) -> Result<HashMap<String, &'k str>, OverrideKeyError> {
        let mut keys: Vec<&str> = keys.into_iter().collect();
        keys.sort_unstable();
        if self.policy == KeyPolicy::Spec {
            let routing = route_keys(&self.index, &self.namespaces, keys.iter().copied())?;
            let by_key: HashMap<&str, &str> = keys.iter().map(|k| (*k, *k)).collect();
            return Ok(routing
                .targets
                .into_iter()
                .filter(|(k, _)| !routing.shadowed.contains(k))
                .map(|(k, name)| (name, by_key[k.as_str()]))
                .collect());
        }
        let mut chosen: HashMap<String, (KeyMatch, &str)> = HashMap::new();
        for k in keys {
            for (name, how) in self.spells(k) {
                match chosen.get(&name) {
                    Some((held, _)) if *held <= how => {}
                    _ => {
                        chosen.insert(name, (how, k));
                    }
                }
            }
        }
        Ok(chosen.into_iter().map(|(n, (_, k))| (n, k)).collect())
    }

    /// The one name `key` spells most strongly, or `None` when it spells
    /// none, or several equally. A key several names of a whole-document
    /// build end, and nothing names more strongly, is refused.
    pub(crate) fn strongest(&self, key: &str) -> Result<Option<String>, OverrideKeyError> {
        let found = self.spells(key);
        if self.policy == KeyPolicy::Spec
            && found.len() > 1
            && found.iter().all(|(_, m)| *m == KeyMatch::Suffix)
        {
            return Err(OverrideKeyError::Ambiguous {
                key: key.to_string(),
                candidates: found.into_iter().map(|(n, _)| n).collect(),
            });
        }
        let Some((first, best)) = found.first().cloned() else {
            return Ok(None);
        };
        let unique = found.iter().filter(|(_, m)| *m == best).count() == 1;
        Ok(unique.then_some(first))
    }
}

/// What ONE key designates under the [`canonicalize_override_keys`] rules,
/// before keys are compared with each other.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum KeyHit {
    /// Rule 1: the key is a name.
    Exact(String),
    /// Rules 2 and 3: the key designates this one name.
    Alias(String),
    /// Rule 4: the key is a dotted suffix of these names (sorted).
    Ambiguous(Vec<String>),
    /// Rule 5.
    Unknown,
}

/// The name `k` designates (esm-spec §6.6.2), by the rules
/// [`canonicalize_override_keys`] applies to one key.
pub(crate) fn resolve_key<K: KnownNames + ?Sized>(
    known: &K,
    namespaces: &HashSet<String>,
    k: &str,
) -> KeyHit {
    if known.contains(k) {
        return KeyHit::Exact(k.to_string());
    }
    if let Some(suffix) = dotted_suffix_hit(known, namespaces, k) {
        return KeyHit::Alias(suffix.to_string());
    }
    let mut cands = known.suffix_owners(k);
    match cands.len() {
        0 => KeyHit::Unknown,
        1 => KeyHit::Alias(cands.pop().expect("one candidate")),
        _ => {
            cands.sort();
            KeyHit::Ambiguous(cands)
        }
    }
}

/// Where each of a set of keys routes, by the [`canonicalize_override_keys`]
/// rules, for a surface (run-time `providers`) whose keys may also name
/// something other than a known name and are then used as given.
#[derive(Debug, Default)]
pub(crate) struct KeyRouting {
    /// Each key that designates a known name, mapped to that name (an exact
    /// key to itself).
    pub(crate) targets: HashMap<String, String>,
    /// The keys that lost to an exact key for the same name; not read.
    pub(crate) shadowed: HashSet<String>,
}

/// Route `keys` onto `known`: an exact key wins over every non-exact key for
/// the same name (those are shadowed), two non-exact keys for one name are a
/// `Collision`, and a key two names carry is `Ambiguous`. A key that
/// designates nothing is in neither map. Errors name the lexicographically
/// first offending key.
pub(crate) fn route_keys<'a, K: KnownNames + ?Sized>(
    known: &K,
    namespaces: &HashSet<String>,
    keys: impl IntoIterator<Item = &'a str>,
) -> Result<KeyRouting, OverrideKeyError> {
    let mut out = KeyRouting::default();
    let mut exact: HashSet<String> = HashSet::new();
    let mut claims: HashMap<String, Vec<&str>> = HashMap::new();
    let mut failures: Vec<OverrideKeyError> = Vec::new();
    for k in keys {
        match resolve_key(known, namespaces, k) {
            KeyHit::Exact(name) => {
                exact.insert(name.clone());
                out.targets.insert(k.to_string(), name);
            }
            KeyHit::Alias(name) => claims.entry(name).or_default().push(k),
            KeyHit::Ambiguous(candidates) => failures.push(OverrideKeyError::Ambiguous {
                key: k.to_string(),
                candidates,
            }),
            KeyHit::Unknown => {}
        }
    }
    for (name, ks) in claims {
        if exact.contains(&name) {
            out.shadowed.extend(ks.iter().map(|k| (*k).to_string()));
            continue;
        }
        if ks.len() > 1 {
            let mut keys: Vec<String> = ks.iter().map(|k| (*k).to_string()).collect();
            keys.sort();
            failures.push(OverrideKeyError::Collision { name, keys });
            continue;
        }
        out.targets.insert(ks[0].to_string(), name);
    }
    if !failures.is_empty() {
        failures.sort_by(|a, b| override_key_of(a).cmp(override_key_of(b)));
        return Err(failures.swap_remove(0));
    }
    Ok(out)
}

/// Rewrite each override key that names a merged-away state onto its survivor.
///
/// Separate from [`canonicalize_override_keys`] so the same resolution is
/// reachable for a caller that does not go through the §6.6.2 rules.
pub(crate) fn resolve_merged_renames(
    overrides: &HashMap<String, f64>,
    renames: &HashMap<String, String>,
) -> HashMap<String, f64> {
    let mut out = HashMap::with_capacity(overrides.len());
    for (k, v) in overrides {
        match renames.get(k.as_str()) {
            // An explicit override for the survivor beats the dead alias.
            Some(survivor) if !overrides.contains_key(survivor.as_str()) => {
                out.insert(survivor.clone(), *v);
            }
            Some(_) => {}
            None => {
                out.insert(k.clone(), *v);
            }
        }
    }
    out
}

fn override_key_of(e: &OverrideKeyError) -> &str {
    match e {
        OverrideKeyError::Unknown(k) => k,
        OverrideKeyError::Ambiguous { key, .. } => key,
        // A collision has no single offending key; order by the first of them,
        // which is what the diagnostic leads with.
        OverrideKeyError::Collision { keys, .. } => keys.first().map(String::as_str).unwrap_or(""),
    }
}

/// Map an override-key failure onto the `parameter_overrides` error surface.
pub(crate) fn param_key_error(e: OverrideKeyError) -> SimulateError {
    match e {
        OverrideKeyError::Unknown(name) => SimulateError::InvalidParameter { name },
        OverrideKeyError::Ambiguous { key, candidates } => SimulateError::AmbiguousParameter {
            name: key,
            candidates,
        },
        OverrideKeyError::Collision { name, keys } => {
            SimulateError::CollidingParameterKeys { name, keys }
        }
    }
}

/// Map an override-key failure onto the `initial_conditions` error surface.
pub(crate) fn ic_key_error(e: OverrideKeyError) -> SimulateError {
    match e {
        OverrideKeyError::Unknown(name) => SimulateError::InvalidInitialCondition { name },
        OverrideKeyError::Ambiguous { key, candidates } => {
            SimulateError::AmbiguousInitialCondition {
                name: key,
                candidates,
            }
        }
        OverrideKeyError::Collision { name, keys } => {
            SimulateError::CollidingInitialConditionKeys { name, keys }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The rule-0 merge map, empty: these cases exercise the §6.6.2 rules on a
    /// document with no renaming `operator_compose` merge.
    fn no_renames() -> HashMap<String, String> {
        HashMap::new()
    }

    fn known(names: &[&str]) -> HashMap<String, usize> {
        names
            .iter()
            .enumerate()
            .map(|(i, n)| (n.to_string(), i))
            .collect()
    }

    /// esm-spec §6.6.2 rule 2: the LONGEST dotted suffix that is a name wins;
    /// a bare key never enters rule 2; a dotted key none of whose suffixes is
    /// a name is unknown, so `Missing.solo` is never re-pointed at `Left.solo`.
    #[test]
    fn dotted_suffix_binds_the_longest_known_suffix() {
        let k = known(&["sub.g", "g", "Left.solo"]);
        let ns = namespace_scope(k.keys().map(String::as_str), ["P"]);
        assert_eq!(dotted_suffix_hit(&k, &ns, "P.sub.g"), Some("sub.g"));
        assert_eq!(dotted_suffix_hit(&k, &ns, "P.g"), Some("g"));
        assert_eq!(dotted_suffix_hit(&k, &ns, "Left.solo"), None);
        assert_eq!(dotted_suffix_hit(&k, &ns, "Missing.solo"), None);
        assert_eq!(dotted_suffix_hit(&k, &ns, "g"), None);
        let over: HashMap<String, f64> = [("P.sub.g".to_string(), 1.5)].into_iter().collect();
        let out = canonicalize_override_keys(&k, &ns, &over, &no_renames()).expect("resolves");
        assert_eq!(out.get("sub.g"), Some(&1.5));
        let bad: HashMap<String, f64> = [("Missing.solo".to_string(), 1.0)].into_iter().collect();
        assert!(matches!(
            canonicalize_override_keys(&k, &ns, &bad, &no_renames()),
            Err(OverrideKeyError::Unknown(ref n)) if n == "Missing.solo"
        ));
    }

    /// esm-spec §6.6.2 rule 3 is a DOTTED SUFFIX of exactly one name, not
    /// merely its trailing segment. Against a FLATTENED build carrying
    /// `P.sub.g` — which is what Python and Julia hand the resolver, and what
    /// Rust's own multi-model path builds — all three authored spellings of a
    /// mounted subsystem's parameter must bind the one name, exactly as they
    /// do against a single-model build carrying it as `sub.g` (rules 1 and 2
    /// there). `sub.g` used to reach neither rule and was reported unknown.
    #[test]
    fn rule_3_binds_a_dotted_suffix_of_exactly_one_name() {
        let k = known(&["P.sub.g", "P.x0"]);
        let ns = namespace_scope(k.keys().map(String::as_str), []);
        for key in ["P.sub.g", "sub.g", "g"] {
            let over: HashMap<String, f64> = [(key.to_string(), 1.5)].into_iter().collect();
            let out = canonicalize_override_keys(&k, &ns, &over, &no_renames())
                .unwrap_or_else(|e| panic!("'{key}' must resolve, got {e:?}"));
            assert_eq!(out.get("P.sub.g"), Some(&1.5), "key '{key}'");
        }
        // A key that is the suffix of NOTHING stays unknown: widening rule 3
        // must not turn it into a trailing-segment match on `P.sub.g`.
        for key in ["Missing.solo", "Missing.g", "x.sub.g"] {
            let bad: HashMap<String, f64> = [(key.to_string(), 1.0)].into_iter().collect();
            assert!(
                matches!(
                    canonicalize_override_keys(&k, &ns, &bad, &no_renames()),
                    Err(OverrideKeyError::Unknown(ref n)) if n == key
                ),
                "key '{key}' must be unknown"
            );
        }
        // A suffix carried by TWO names is AMBIGUOUS, never tie-broken — and
        // the diagnostic names every candidate so the author can qualify it.
        let two = known(&["Left.sub.g", "Right.sub.g"]);
        let ns2 = namespace_scope(two.keys().map(String::as_str), []);
        for key in ["sub.g", "g"] {
            match canonicalize_override_keys(
                &two,
                &ns2,
                &[(key.to_string(), 1.5)].into_iter().collect(),
                &no_renames(),
            ) {
                Err(OverrideKeyError::Ambiguous {
                    key: got,
                    candidates,
                }) => {
                    assert_eq!(got, key);
                    assert_eq!(candidates, vec!["Left.sub.g", "Right.sub.g"]);
                }
                other => panic!("expected ambiguous for '{key}', got {other:?}"),
            }
        }
        // Two spellings of ONE name still collide rather than racing.
        let over: HashMap<String, f64> = [("sub.g".to_string(), 1.5), ("g".to_string(), 2.5)]
            .into_iter()
            .collect();
        match canonicalize_override_keys(&k, &ns, &over, &no_renames()) {
            Err(OverrideKeyError::Collision { name, keys }) => {
                assert_eq!(name, "P.sub.g");
                assert_eq!(keys, vec!["g", "sub.g"]);
            }
            other => panic!("expected a collision, got {other:?}"),
        }
    }

    /// esm-spec §6.6.2 rule 2 validates the LEADING SEGMENTS: they must name a
    /// component or subsystem the build actually carries. Without the check a
    /// typo'd qualifier is silently discarded and the key binds the name it
    /// happens to suffix-match — `Doc.Left.solo` driving `Left.solo` where no
    /// component `Doc` exists, `Missng.M.pert_amp` driving `M.pert_amp`.
    #[test]
    fn rule_2_rejects_a_leading_segment_that_names_nothing() {
        let k = known(&["Left.gain", "Left.solo", "Right.gain"]);
        // `namespace_scope` reads the namespaces off the build's own names.
        let ns = namespace_scope(k.keys().map(String::as_str), []);
        assert!(ns.contains("Left") && ns.contains("Right") && !ns.contains("Doc"));
        let bad: HashMap<String, f64> = [("Doc.Left.solo".to_string(), 9.0)].into_iter().collect();
        assert!(matches!(
            canonicalize_override_keys(&k, &ns, &bad, &no_renames()),
            Err(OverrideKeyError::Unknown(ref n)) if n == "Doc.Left.solo"
        ));
        // A REAL leading segment still resolves.
        let sub = known(&["sub.g"]);
        let real = namespace_scope(sub.keys().map(String::as_str), ["P"]);
        let over: HashMap<String, f64> = [("P.sub.g".to_string(), 1.5)].into_iter().collect();
        assert_eq!(
            canonicalize_override_keys(&sub, &real, &over, &no_renames())
                .expect("resolves")
                .get("sub.g"),
            Some(&1.5)
        );
    }

    /// Two NON-EXACT keys designating ONE name is a document authoring error,
    /// not a race to be settled by a ranking: the caller wrote two overrides
    /// and only one can take effect, so the run is rejected naming the resolved
    /// name and every colliding key. An EXACT hit is never part of a collision.
    #[test]
    fn two_keys_designating_one_name_are_ambiguous() {
        let k = known(&["Left.solo"]);
        let ns = namespace_scope(k.keys().map(String::as_str), ["A", "B", "Doc"]);
        let run = |pairs: &[(&str, f64)]| {
            let over: HashMap<String, f64> =
                pairs.iter().map(|(n, v)| ((*n).to_string(), *v)).collect();
            canonicalize_override_keys(&k, &ns, &over, &no_renames())
        };
        // Rule 3 (bare) + rule 2 (longer dotted) on one name: a collision.
        match run(&[("solo", 2.0), ("Doc.Left.solo", 9.0)]) {
            Err(OverrideKeyError::Collision { name, keys }) => {
                assert_eq!(name, "Left.solo");
                assert_eq!(keys, vec!["Doc.Left.solo", "solo"]);
            }
            other => panic!("expected a collision, got {other:?}"),
        }
        // Two rule-2 keys on one name: likewise, in either build order.
        for pairs in [
            [("B.Left.solo", 2.0), ("A.Left.solo", 1.0)],
            [("A.Left.solo", 1.0), ("B.Left.solo", 2.0)],
        ] {
            match run(&pairs) {
                Err(OverrideKeyError::Collision { name, keys }) => {
                    assert_eq!(name, "Left.solo");
                    assert_eq!(keys, vec!["A.Left.solo", "B.Left.solo"]);
                }
                other => panic!("expected a collision, got {other:?}"),
            }
        }
        // The diagnostic is worded identically in Julia
        // (`_override_collision_message`) and Python (`_collision_message`) —
        // pinned verbatim here so the three cannot drift.
        let err = param_key_error(run(&[("solo", 2.0), ("Doc.Left.solo", 9.0)]).unwrap_err());
        assert_eq!(
            err.to_string(),
            "parameter_overrides: 2 keys designate the parameter 'Left.solo' \
             (Doc.Left.solo, solo). Supply exactly one override key per name \
             (esm-spec \u{a7}6.6.2)."
        );
        let err = ic_key_error(run(&[("solo", 2.0), ("Doc.Left.solo", 9.0)]).unwrap_err());
        assert_eq!(
            err.to_string(),
            "initial_conditions: 2 keys designate the state 'Left.solo' \
             (Doc.Left.solo, solo). Supply exactly one override key per name \
             (esm-spec \u{a7}6.6.2)."
        );
        // An EXACT hit wins outright over a competing suffix claim, and the
        // discarded claims are not reported as a collision.
        let out = run(&[("Left.solo", 1.0), ("Doc.Left.solo", 9.0)]).expect("exact wins");
        assert_eq!(out.get("Left.solo"), Some(&1.0));
        let out =
            run(&[("Left.solo", 1.0), ("solo", 2.0), ("Doc.Left.solo", 9.0)]).expect("exact wins");
        assert_eq!(out.get("Left.solo"), Some(&1.0));
        // One claim on each of two names is not a collision.
        let two = known(&["Left.solo", "Right.gain"]);
        let ns2 = namespace_scope(two.keys().map(String::as_str), []);
        let over: HashMap<String, f64> = [("solo".to_string(), 2.0), ("gain".to_string(), 3.0)]
            .into_iter()
            .collect();
        let out =
            canonicalize_override_keys(&two, &ns2, &over, &no_renames()).expect("both resolve");
        assert_eq!(out.get("Left.solo"), Some(&2.0));
        assert_eq!(out.get("Right.gain"), Some(&3.0));
    }

    /// `route_keys`: an exact key shadows every alias for its name, two
    /// aliases for one name collide, a shared suffix is ambiguous, and a key
    /// that designates nothing is left out.
    #[test]
    fn route_keys_exact_wins_aliases_collide() {
        let known = SuffixIndex::new(["Fed.s", "Fed.E", "Other.q"]);
        let ns = namespace_scope(["Fed.s", "Other.q"], []);
        let r = route_keys(&known, &ns, ["Fed.s", "s", "E", "Zed"]).expect("routes");
        assert_eq!(r.targets.get("Fed.s").map(String::as_str), Some("Fed.s"));
        assert_eq!(r.targets.get("E").map(String::as_str), Some("Fed.E"));
        assert!(!r.targets.contains_key("s") && r.shadowed.contains("s"));
        assert!(!r.targets.contains_key("Zed") && !r.shadowed.contains("Zed"));

        let ns_doc = namespace_scope(["Fed.s", "Other.q"], ["Doc"]);
        match route_keys(&known, &ns_doc, ["s", "Doc.Fed.s"]) {
            Err(OverrideKeyError::Collision { name, keys }) => {
                assert_eq!(name, "Fed.s");
                assert_eq!(keys, vec!["Doc.Fed.s".to_string(), "s".to_string()]);
            }
            other => panic!("two aliases collide: {other:?}"),
        }
        let shared = SuffixIndex::new(["Fed.s", "Other.s"]);
        match route_keys(&shared, &ns, ["s"]) {
            Err(OverrideKeyError::Ambiguous { key, candidates }) => {
                assert_eq!(key, "s");
                assert_eq!(candidates, vec!["Fed.s".to_string(), "Other.s".to_string()]);
            }
            other => panic!("a shared suffix is ambiguous: {other:?}"),
        }
    }
}
