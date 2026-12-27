package esm

import (
	"crypto/rand"
	"maps"
	"slices"
	"sort"
	"strconv"
	"strings"
)

// mount_templates.go: template registries across a §4.7 mount (esm-spec §9.6.4
// rules 1 and 7, §10.7; esm-libraries-spec §4.7.5 steps 2 and 4).
//
// A mounted leaf is lowered in its own file and keeps its references; each of
// its components keeps its match-less definitions (mountedRegistries). When the
// mounting document lowers a top-level component, the blocks its subsystems
// carry join the component's own registry by the registry merge
// (hoistMountedTemplates / mergeFlatRegistry), with their bodies unchanged: a
// body's free names are read in the scope of the subsystem that owns the
// reference. Flatten closes every carried body first (tplExplicitFree), so one
// definition can serve several subsystems.

// registryBlock is one owner's block in a registry merge: the owner path (a
// component name, or a subsystem path below the mounting component such as
// `Sub` or `Sub.Inner`) and its entries in declaration order.
type registryBlock struct {
	path  string
	block *orderedMap
}

// mergeFlatRegistry merges the owners' blocks, in the order given, into one
// registry (esm-spec §9.6.4 rule 7, §10.7; esm-libraries-spec §4.7.5 step 4).
// A name whose occurrences are all deep-equal (and reference no colliding
// name, registryCollisionNames) is kept once under its bare name. For a
// colliding name, callees first, each owner's entry with its nested references
// renamed is grouped by deep equality: a group is ONE entry named `<first
// owner's path>.<name>`, so a definition two owners carry identically (a leaf
// mounted twice) stays one definition. Returns the merged registry and each
// owner's rename map (path => old name => new name), which the caller applies
// to that owner's reference sites. Mirrors the Julia `_merge_flat_registry`.
func mergeFlatRegistry(blocks []registryBlock) (*orderedMap, map[string]map[string]string) {
	return mergeRegistry(blocks, nil, "")
}

// mergeRegistry is mergeFlatRegistry with names no merged entry may take
// (ruleNames). A nested reference names the entry of the nearest owner that has
// one: the body's own, then the subsystems around it, then `around`, the owner
// of the component all the others are subsystems of ("" when there is none).
func mergeRegistry(blocks []registryBlock, ruleNames map[string]bool, around string) (*orderedMap, map[string]map[string]string) {
	// Each name's entries by owner path, both in document order.
	byname := newOrderedMap()
	entriesOf := func(name string) *orderedMap {
		occ, _ := byname.get(name).(*orderedMap)
		return occ
	}
	for _, b := range blocks {
		if b.block == nil {
			continue
		}
		for _, name := range b.block.keys {
			if !byname.has(name) {
				byname.set(name, newOrderedMap())
			}
			entriesOf(name).set(b.path, b.block.get(name))
		}
	}
	collide := registryCollisionNames(byname, ruleNames)
	usedNames := make(map[string]bool, len(ruleNames)+byname.len())
	maps.Copy(usedNames, ruleNames)
	for _, name := range byname.keys {
		if !collide[name] {
			usedNames[name] = true
		}
	}
	ownerOf := func(path, name string) (string, bool) {
		occ := entriesOf(name)
		for at := path; at != ""; at = parentPath(at) {
			if occ.has(at) {
				return at, true
			}
		}
		return around, occ.has(around)
	}

	rename := map[string]map[string]string{}
	groups := map[string]*orderedMap{}
	started := map[[2]string]bool{}
	var settleEntry func(name, path string)
	// settle names the entries of `name`, in document order, up to that of the
	// owner upTo.
	settle := func(name, upTo string) {
		for _, path := range entriesOf(name).keys {
			if entry := [2]string{path, name}; !started[entry] {
				started[entry] = true
				settleEntry(name, path)
			}
			if path == upTo {
				return
			}
		}
	}
	settleEntry = func(name, path string) {
		decl := entriesOf(name).get(path)
		var callees []string
		collectApplyNames(&callees, decl)
		sort.Strings(callees)
		rn := map[string]string{}
		for _, c := range callees {
			if !collide[c] {
				continue
			}
			owner, ok := ownerOf(path, c)
			if !ok {
				continue
			}
			settle(c, owner)
			// An entry still being settled is one this body recurses into; its
			// first name keeps the cycle for the check of the merged block.
			rn[c] = shownOwner(owner) + "." + c
			if nn, ok := rename[owner][c]; ok {
				rn[c] = nn
			}
		}
		if len(rn) > 0 {
			decl = renameApplyRefs(decl, rn)
		}
		if groups[name] == nil {
			groups[name] = newOrderedMap()
		}
		gs := groups[name]
		idx := slices.IndexFunc(gs.keys, func(k string) bool { return jsonEqual(gs.get(k), decl) })
		if idx < 0 {
			base := shownOwner(path) + "." + name
			key := base
			for suffix := 2; usedNames[key]; suffix++ {
				key = base + "_" + strconv.Itoa(suffix)
			}
			usedNames[key] = true
			idx = gs.len()
			gs.set(key, decl)
		}
		if rename[path] == nil {
			rename[path] = map[string]string{}
		}
		rename[path][name] = gs.keys[idx]
	}
	merged := newOrderedMap()
	for _, name := range byname.keys {
		if !collide[name] {
			occ := entriesOf(name)
			merged.set(name, occ.get(occ.keys[0]))
			continue
		}
		settle(name, "")
		for _, k := range groups[name].keys {
			merged.set(k, groups[name].get(k))
		}
	}
	return merged, rename
}

// shownOwner is an owner path as a name shows it (mergeMountedBlocks marks the
// component's own with a NUL).
func shownOwner(path string) string {
	return strings.TrimPrefix(path, "\x00")
}

// matchlessBlock is a raw `operators` block's match-less entries, in
// declaration order `order` (names absent from it follow, sorted).
func matchlessBlock(tpl map[string]any, order []string) *orderedMap {
	return definedBlock(tpl, order, false)
}

// definedBlock is a raw `operators` block's entries in declaration order
// `order` (names absent from it follow, sorted), its `match` rules only when
// rules is set.
func definedBlock(tpl map[string]any, order []string, rules bool) *orderedMap {
	out := newOrderedMap()
	for _, n := range orderedTemplateNames(tpl, order) {
		if d, ok := tpl[n].(map[string]any); ok && !rules && declHasMatch(d) {
			continue
		}
		// Each entry records the defined operator it defines under the key it
		// was declared with, before a collision rename (esm-spec §9.6.12
		// "Provenance").
		out.set(n, withDefines(n, tpl[n]))
	}
	return out
}

// mountedRegistries keeps, on each component of a lowered mounted leaf, the
// `operators` block the mounting document merges: the match-less entries (the
// `match` rules have fired in the leaf) that a reference reaches, one of the
// component's own or one in a coupling transform it receives (esm-spec §10.4).
// A component a `coupling_import` binds keeps every match-less entry. Mutates
// view. Mirrors the Julia `_mounted_registries!`.
func mountedRegistries(view map[string]any, received *receivedTransforms) {
	asked := map[string]bool{}
	ask := func(into map[string]bool, node any) {
		var names []string
		collectApplyNames(&names, node)
		for _, n := range names {
			into[n] = true
		}
	}
	for _, transform := range received.expressions() {
		ask(asked, transform)
	}
	for _, kind := range templateComponentKinds {
		comps, _ := view[kind].(map[string]any)
		for _, cname := range sortedKeys(comps) {
			comp, ok := comps[cname].(map[string]any)
			if !ok {
				continue
			}
			tpl, ok := comp["operators"].(map[string]any)
			if !ok {
				continue
			}
			names := maps.Clone(asked)
			for k, v := range comp {
				if k != "operators" {
					ask(names, v)
				}
			}
			reached := refClosure(names, tpl)
			keep := map[string]any{}
			for n, d := range tpl {
				if dm, ok := d.(map[string]any); ok && declHasMatch(dm) {
					continue
				}
				if reached[n] || (received != nil && received.library) {
					keep[n] = d
				}
			}
			if len(keep) == 0 {
				delete(comp, "operators")
			} else {
				comp["operators"] = keep
				comp[mountedKey] = mountedMark
			}
		}
	}
}

// mountedKey is the private key a component mounted from a file carries, beside
// the `operators` block its registry left there, until the component that mounts
// it is lowered.
const mountedKey = "__esm_mounted"

// mountedMark is the value of a mountedKey this process wrote, so that an
// authored key fails the schema check as any unknown one does.
var mountedMark = rand.Text()

// withoutMountedKeys is JSON text without the marks this process wrote, for the
// schema check. encoding/json writes a component's keys sorted, so `operators`
// always follows the mark.
func withoutMountedKeys(jsonStr string) string {
	return strings.ReplaceAll(jsonStr, `"`+mountedKey+`":"`+mountedMark+`",`, "")
}

// mountedBlock is a subsystem below a top-level component that carries its own
// `operators` block, with its path below the component and the JSON
// pointer it sits at (for its declaration order).
type mountedBlock struct {
	path string
	ptr  string
	sub  map[string]any
}

// collectMountedBlocks lists the subsystems below node that carry a block, at
// any depth, in declaration order, each before those below it. Mirrors the
// Julia `_collect_mounted_blocks!`.
func collectMountedBlocks(out []mountedBlock, node map[string]any, prefix, ptr string, orders map[string][]string) []mountedBlock {
	subs, ok := node["subsystems"].(map[string]any)
	if !ok {
		return out
	}
	for _, k := range orderedKeysOf(subs, orders[ptr+"/subsystems"]) {
		sub, ok := subs[k].(map[string]any)
		if !ok {
			continue
		}
		path := k
		if prefix != "" {
			path = prefix + "." + k
		}
		subPtr := ptr + "/subsystems/" + k
		if _, ok := sub["operators"].(map[string]any); ok {
			out = append(out, mountedBlock{path: path, ptr: subPtr, sub: sub})
		}
		out = collectMountedBlocks(out, sub, path, subPtr, orders)
	}
	return out
}

// registryRenames maps an owner path ("" for the component, else a subsystem
// path below it) to its renames, old name to merged name.
type registryRenames map[string]map[string]string

// renameSubsystemRefs renames the references in node's subsystems, in place. A
// reference in a subsystem names the entry of the innermost subsystem around it
// that owns the name, else the component's, so each follows its own owner's
// renames over those of the owners around it (inherited). inForce receives the
// renames that apply at each subsystem path. Mirrors the Julia
// `_rename_subsystem_refs!`.
func renameSubsystemRefs(node map[string]any, renames, inForce registryRenames, inherited map[string]string, prefix string) {
	subs, _ := node["subsystems"].(map[string]any)
	for _, k := range sortedKeys(subs) {
		sub, ok := subs[k].(map[string]any)
		if !ok {
			continue
		}
		path := k
		if prefix != "" {
			path = prefix + "." + k
		}
		rn := inherited
		if own := renames[path]; len(own) > 0 {
			rn = maps.Clone(inherited)
			if rn == nil {
				rn = map[string]string{}
			}
			maps.Copy(rn, own)
		}
		if len(rn) > 0 {
			for _, f := range sortedKeys(sub) {
				if f != "operators" && f != "subsystems" {
					sub[f] = renameApplyRefs(sub[f], rn)
				}
			}
		}
		inForce[path] = rn
		renameSubsystemRefs(sub, renames, inForce, rn, path)
	}
}

// mergeMountedBlocks merges the component cname's block `own` (raw, or nil;
// declaration order ownOrder) with each mounted block, by mergeFlatRegistry.
// own's `match` rules are kept, ahead of the merged entries. Also returns the
// renames per owner path, which the caller applies to the references
// (renameSubsystemRefs), and who owns each entry of the new block. Mirrors the
// Julia
// `_merge_mounted_blocks`.
func mergeMountedBlocks(own map[string]any, ownOrder []string, cname string, mounts []mountedBlock, orders map[string][]string) (*orderedMap, registryRenames, definitionOwners) {
	// A subsystem can have the component's name. NUL distinguishes their
	// rename maps and is forbidden in ESM names.
	ownPath := "\x00" + cname
	blocks := []registryBlock{{path: ownPath, block: matchlessBlock(own, ownOrder)}}
	for _, m := range mounts {
		tpl, _ := m.sub["operators"].(map[string]any)
		blocks = append(blocks, registryBlock{path: m.path, block: definedBlock(tpl, orders[m.ptr+"/operators"], true)})
	}
	ruleNames := map[string]bool{}
	for n, d := range own {
		if obj, ok := d.(map[string]any); ok && declHasMatch(obj) {
			ruleNames[n] = true
		}
	}
	merged, rename := mergeRegistry(blocks, ruleNames, ownPath)
	owners := definitionOwners{}
	owners.add("", orderedTemplateNames(own, ownOrder), rename[ownPath])
	for _, b := range blocks[1:] {
		owners.add(b.path, b.block.keys, rename[b.path])
	}
	rn := rename[ownPath]
	newblock := newOrderedMap()
	for _, n := range orderedTemplateNames(own, ownOrder) {
		d, ok := own[n].(map[string]any)
		if !ok || !declHasMatch(d) {
			continue
		}
		if rn != nil {
			newblock.set(n, renameApplyRefs(d, rn))
		} else {
			newblock.set(n, d)
		}
	}
	for _, n := range merged.keys {
		newblock.set(n, merged.get(n))
	}
	renames := registryRenames(rename)
	renames[""] = rn
	delete(renames, ownPath)
	return newblock, renames, owners
}

// hoistMountedTemplates merges into the top-level component comp's
// `operators` block the blocks its subsystems carry (a mounted
// leaf's, or an authored subsystem's own, `match` rules included), esm-spec
// §9.6.4 rule 1. Owner paths: comp's own match-less entries under cname, each
// subsystem block under its subsystem path below comp. Bodies are taken
// unchanged. References follow the renames of the owner they name. The
// subsystem blocks are deleted. `ptr` is comp's JSON pointer; `orders` (may be
// nil) supplies declaration order and receives the merged block's. Mirrors the
// Julia `_hoist_mounted_templates!`.
//
// Returns who owns each entry of the new block (nil when nothing is mounted);
// the renames in force at each subsystem path; and the
// subsystem paths whose block a mount left.
// Definitions are component-local (esm-spec §9.6.3 constraint 4): a call
// resolves to, a `match` rule fires on, and an arity counts, only what comp owns
// or a subsystem on the path to the site owns (lowering.scopeAt), so a subsystem's
// definitions serve its own subtree, never comp's calls.
func hoistMountedTemplates(comp map[string]any, cname, ptr string, orders map[string][]string) (definitionOwners, registryRenames, map[string]bool) {
	delete(comp, mountedKey)
	mounts := collectMountedBlocks(nil, comp, "", ptr, orders)
	if len(mounts) == 0 {
		return nil, nil, nil
	}
	own, _ := comp["operators"].(map[string]any)
	ownOrder := orders[ptr+"/operators"]
	newblock, renames, owners := mergeMountedBlocks(own, ownOrder, cname, mounts, orders)
	rn := renames[""]
	if rn != nil {
		for _, k := range sortedKeys(comp) {
			if k == "operators" || k == "subsystems" {
				continue
			}
			comp[k] = renameApplyRefs(comp[k], rn)
		}
	}
	inForce := registryRenames{"": rn}
	renameSubsystemRefs(comp, renames, inForce, rn, "")
	mounted := map[string]bool{}
	for _, m := range mounts {
		if m.sub[mountedKey] == mountedMark {
			mounted[m.path] = true
		}
		delete(m.sub, mountedKey)
		delete(m.sub, "operators")
	}
	block := make(map[string]any, newblock.len())
	for _, n := range newblock.keys {
		block[n] = newblock.get(n)
	}
	comp["operators"] = block
	if orders != nil {
		orders[ptr+"/operators"] = append([]string(nil), newblock.keys...)
	}
	return owners, inForce, mounted
}

// definitionOwners maps a merged registry entry to the owner paths that
// contributed it, "" for the mounting component, else a subsystem path below it
// (`Sub`, `Sub.Inner`), each with the entry's place in that owner's block, its
// declaration order there. An entry absent from it is the component's own.
type definitionOwners map[string]map[string]int

// add records the entries `names` of the owner `path`, in declaration order,
// each under the name the merge gave it (renames).
func (o definitionOwners) add(path string, names []string, renames map[string]string) {
	for place, n := range names {
		if nn, ok := renames[n]; ok {
			n = nn
		}
		if o[n] == nil {
			o[n] = map[string]int{}
		}
		o[n][path] = place
	}
}

// has reports whether the owner `path` contributed the entry `name`.
func (o definitionOwners) has(name, path string) bool {
	_, ok := o[name][path]
	return ok
}

// markSubsystemOwned writes every merged entry of comp's block that only
// subsystems own (no "" owner) with `reference_only: true`: such an entry is
// no definition in scope at comp's own sites (esm-spec §9.6.3 constraint 4),
// and once written it must stay that way through emit → load (a fixed point).
// A subsystem's `match` rule that no reference names has fired wherever it
// fires, and is dropped: on the component it would be a rule of the component.
// Mirrors the Julia `_mark_subsystem_owned!`.
func markSubsystemOwned(comp map[string]any, L *lowering) {
	if len(L.owners) == 0 {
		return
	}
	block, ok := comp["operators"].(map[string]any)
	if !ok {
		return
	}
	for _, n := range sortedKeys(L.owners) {
		if L.owners.has(n, "") {
			continue
		}
		d, ok := block[n].(map[string]any)
		if !ok || isReferenceOnly(d) {
			continue
		}
		if declHasMatch(d) {
			delete(block, n)
			continue
		}
		nd := cloneMapAny(d)
		nd["reference_only"] = true
		block[n] = nd
		if _, has := L.named[n]; has {
			L.named[n] = nd
		}
	}
}

// ownerOf is the innermost owner of the entry `name` around the site at
// subsystem path `path`; false when only subsystems elsewhere own it.
func (o definitionOwners) ownerOf(name, path string) (string, bool) {
	if _, merged := o[name]; !merged {
		return "", true
	}
	for p := path; ; p = parentPath(p) {
		if o.has(name, p) || p == "" {
			return p, o.has(name, p)
		}
	}
}

// innermost is the innermost subsystem on `path` that owns definitions, or "".
func (o definitionOwners) innermost(path string) string {
	for p := path; p != ""; p = parentPath(p) {
		for name := range o {
			if o.has(name, p) {
				return p
			}
		}
	}
	return ""
}

// ---------------------------------------------------------------------------
// Closing a block's bodies (esm-spec §10.7; esm-libraries-spec §4.7.5 step 2)
// ---------------------------------------------------------------------------

// tplExplicitFree returns block with every match-less body's free names made
// explicit parameters: a name a body reads from its caller (a variable leaf,
// or a `join` key column or overlap envelope factor, that it does not bind and
// that is not one of its parameters, read directly or through a nested
// reference) is appended, sorted, to its `params`, and every
// nested reference in a body binds its callee's added parameters to the same
// names (tplBindExplicit). `added` maps each changed template to the
// parameters it gained. Entries are visited in block order, callees first.
// The input is not mutated. Mirrors the Julia `_tpl_explicit_free`.
func tplExplicitFree(block *orderedMap) (*orderedMap, map[string][]string) {
	added := map[string][]string{}
	if block == nil {
		return block, added
	}
	newdecl := map[string]any{}
	visiting := map[string]bool{}
	var visit func(name string)
	visit = func(name string) {
		if _, done := newdecl[name]; done || visiting[name] {
			return
		}
		visiting[name] = true
		decl := block.get(name)
		dm, ok := decl.(map[string]any)
		body, hasBody := dm["body"]
		if !ok || !hasBody || body == nil || declHasMatch(dm) {
			newdecl[name] = decl
			return
		}
		var callees []string
		collectApplyNames(&callees, body)
		for _, c := range callees {
			if block.has(c) {
				visit(c)
			}
		}
		bound, changed := tplBindExplicit(body, added)
		params := templateParams(dm)
		pset := map[string]bool{}
		for _, p := range params {
			pset[p] = true
		}
		leaves := map[string]bool{}
		tplFreeLeaves(bound, map[string]bool{}, leaves)
		var free []string
		for n := range leaves {
			if !pset[n] {
				free = append(free, n)
			}
		}
		sort.Strings(free)
		if !changed && len(free) == 0 {
			newdecl[name] = decl
			return
		}
		nd := cloneMapAny(dm)
		if changed {
			nd["body"] = bound
		}
		if len(free) > 0 {
			ps := make([]any, 0, len(params)+len(free))
			for _, p := range params {
				ps = append(ps, p)
			}
			for _, f := range free {
				ps = append(ps, f)
			}
			nd["params"] = ps
			added[name] = free
		}
		newdecl[name] = nd
	}
	for _, n := range block.keys {
		visit(n)
	}
	out := newOrderedMap()
	for _, n := range block.keys {
		out.set(n, newdecl[n])
	}
	return out, added
}

// tplBindExplicit returns node with every reference to a template of `added`
// binding each added parameter to the same name, `n => n`; a binding the
// reference already has is kept. Copy-on-write: unchanged subtrees are
// returned as they are, and `changed` reports whether anything changed.
// Mirrors the Julia `_tpl_bind_explicit`.
func tplBindExplicit(node any, added map[string][]string) (any, bool) {
	if len(added) == 0 {
		return node, false
	}
	switch n := node.(type) {
	case []any:
		var out []any
		for i, v := range n {
			nv, ch := tplBindExplicit(v, added)
			if ch && out == nil {
				out = make([]any, len(n))
				copy(out, n)
			}
			if out != nil {
				out[i] = nv
			}
		}
		if out == nil {
			return n, false
		}
		return out, true
	case map[string]any:
		var out map[string]any
		for _, k := range sortedKeys(n) {
			nv, ch := tplBindExplicit(n[k], added)
			if ch {
				if out == nil {
					out = cloneMapAny(n)
				}
				out[k] = nv
			}
		}
		if op, _ := n["op"].(string); op == applyExpressionTemplateOp {
			if name, ok := n["name"].(string); ok {
				if names := added[name]; len(names) > 0 {
					cur := n
					if out != nil {
						cur = out
					}
					b, _ := cur["bindings"].(map[string]any)
					var nb map[string]any
					for _, a := range names {
						if _, has := b[a]; has {
							continue
						}
						if nb == nil {
							nb = make(map[string]any, len(b)+len(names))
							for k, v := range b {
								nb[k] = v
							}
						}
						nb[a] = a
					}
					if nb != nil {
						if out == nil {
							out = cloneMapAny(n)
						}
						out["bindings"] = nb
					}
				}
			}
		}
		if out == nil {
			return n, false
		}
		return out, true
	}
	return node, false
}

// tplExprChildKeys are the expression-bearing fields of a raw operator node
// (the Julia OPEXPR_FIELD_TABLE rows of kind expr, expr_vec, expr_map and
// ranges). Scalar fields (`wrt`, `dim`, `var`, `output_idx`, `name`, `fn`,
// `value`, `units`, `join`, `regions`, `shape`, `attrs`, ...) are not
// expression children; `join` names are read by tplJoinNames.
var tplExprChildKeys = map[string]bool{
	"args": true, "lower": true, "upper": true, "expr": true, "values": true,
	"filter": true, "key": true, "bindings": true, "ranges": true,
}

// tplJoinNames returns the plain-string names a raw node's `join` clauses
// carry: each `on` clause's key columns and each `overlap` clause's
// `src_env` / `tgt_env` envelope factors. They name variables exactly as a
// leaf does (the names component namespacing scopes); a clause's `syms` are
// binders, not reads. Mirrors the Julia `_tpl_free_join_names`.
func tplJoinNames(n map[string]any) []string {
	var out []string
	strs := func(v any) {
		if items, ok := v.([]any); ok {
			for _, it := range items {
				if s, ok := it.(string); ok {
					out = append(out, s)
				}
			}
		}
	}
	clauses, ok := n["join"].([]any)
	if !ok {
		return nil
	}
	for _, c := range clauses {
		cm, ok := c.(map[string]any)
		if !ok {
			continue
		}
		if on, ok := cm["on"].([]any); ok {
			for _, pair := range on {
				strs(pair)
			}
		}
		if ov, ok := cm["overlap"].(map[string]any); ok {
			strs(ov["src_env"])
			strs(ov["tgt_env"])
		}
	}
	return out
}

// tplFreeLeaves adds to out the names a raw expression reads and does not
// bind itself: its variable leaves, and the `join` key columns and overlap
// envelope factors it names (tplJoinNames). A node's binders (`output_idx`
// strings, `ranges` keys, the integral variable `var`) bind all of its
// children and its own `join`; binding values of nested references are reads.
// Mirrors the Julia `_tpl_free_leaves` and `_tpl_free_join_names`.
func tplFreeLeaves(node any, bound map[string]bool, out map[string]bool) {
	switch n := node.(type) {
	case string:
		if !bound[n] && !strings.HasPrefix(n, "\x00") {
			out[n] = true
		}
	case map[string]any:
		if _, isOp := n["op"].(string); !isOp {
			return
		}
		inner := bound
		var binders []string
		if v, ok := n["var"].(string); ok {
			binders = append(binders, v)
		}
		binders = append(binders, exprBinderNames(n)...)
		if len(binders) > 0 {
			inner = make(map[string]bool, len(bound)+len(binders))
			for k := range bound {
				inner[k] = true
			}
			for _, b := range binders {
				inner[b] = true
			}
		}
		for _, j := range tplJoinNames(n) {
			if !inner[j] && !strings.HasPrefix(j, "\x00") {
				out[j] = true
			}
		}
		tplEachChild(n, func(c any) { tplFreeLeaves(c, inner, out) })
	}
}

// tplEachChild calls fn on each expression child of the raw operator node n
// (tplExprChildKeys).
func tplEachChild(n map[string]any, fn func(any)) {
	each := func(v any) {
		if items, ok := v.([]any); ok {
			for _, it := range items {
				fn(it)
			}
		}
	}
	for k, v := range n {
		if !tplExprChildKeys[k] {
			continue
		}
		switch k {
		case "args", "values":
			each(v)
		case "bindings":
			if m, ok := v.(map[string]any); ok {
				for _, it := range m {
					fn(it)
				}
			}
		case "ranges":
			// An entry is an index-set name (no reads) or a dense bound
			// vector whose entries may be expressions.
			if m, ok := v.(map[string]any); ok {
				for _, r := range m {
					each(r)
				}
			}
		default:
			fn(v)
		}
	}
}

// ---------------------------------------------------------------------------
// The typed mount path (ResolveSubsystemRefs on a loaded file)
// ---------------------------------------------------------------------------

// mergeTypedMountedTemplates is the typed mount path's twin of
// hoistMountedTemplates: the blocks the freshly mounted subsystems of the
// top-level component `kind.name` carry join that component's registry in
// esm.componentTemplates by the same merge (mergeMountedBlocks). The typed
// file is this binding's expanded image (the load expands every reference,
// Expand-at-build), so the component's own fields hold no reference, and each
// mounted subtree's references, renamed to the merged registry, are expanded
// against it here, as the load would have expanded them. The transforms the
// component receives follow the same renames. Mirrors the Julia
// `_merge_typed_mounted_templates!`.
func (esm *ESMFile) mergeTypedMountedTemplates(kind, name string, subsystems map[string]any, received *receivedTransforms) error {
	ptr := "/" + kind + "/" + name
	mounts := collectMountedBlocks(nil, map[string]any{"subsystems": subsystems}, "", ptr, esm.keyOrders)
	if len(mounts) == 0 {
		return nil
	}
	key := kind + "." + name
	var own map[string]any
	var ownOrder []string
	if blk := esm.componentTemplates[key]; blk != nil {
		own = make(map[string]any, blk.len())
		for _, n := range blk.keys {
			own[n] = blk.get(n)
		}
		ownOrder = blk.keys
	}
	block, renames, byOwner := mergeMountedBlocks(own, ownOrder, name, mounts, esm.keyOrders)
	renameSubsystemRefs(map[string]any{"subsystems": subsystems}, renames, registryRenames{}, renames[""], "")
	received.rename(renames)
	esm.renameDefinitions(key, renames[""])
	named := make(map[string]any, block.len())
	for _, n := range block.keys {
		named[n] = block.get(n)
	}
	for _, m := range mounts {
		delete(m.sub, "operators")
		delete(m.sub, mountedKey)
		shapeEnv := componentShapeEnv(m.sub)
		for _, k := range sortedKeys(m.sub) {
			res, err := expandAllMarked(m.sub[k], named, key+"."+m.path+"."+k, shapeEnv)
			if err != nil {
				return err
			}
			m.sub[k] = res
		}
	}
	// An entry only subsystems own is reference-only on the component's block
	// (markSubsystemOwned), as the load writes it.
	for _, n := range block.keys {
		if byOwner.has(n, "") {
			continue
		}
		if d, ok := block.get(n).(map[string]any); ok && !isReferenceOnly(d) {
			nd := cloneMapAny(d)
			nd["reference_only"] = true
			block.set(n, nd)
		}
	}
	if esm.componentTemplates == nil {
		esm.componentTemplates = map[string]*orderedMap{}
	}
	esm.componentTemplates[key] = block
	return nil
}

// landTypedTopLevelTemplates prepares a component a typed top-level mount
// lands (resolved raw, still carrying the leaf's references and its
// match-less block): its block becomes the component's registry in
// esm.componentTemplates (flatten's registry merge takes it from there), and
// its references are expanded against it, as the load expands a top-level
// component's (Expand-at-build). `order` is the block's declaration order.
func (esm *ESMFile) landTypedTopLevelTemplates(section, name string, comp map[string]any, order []string) error {
	tpl, ok := comp["operators"].(map[string]any)
	if !ok {
		return nil
	}
	delete(comp, "operators")
	delete(comp, mountedKey)
	key := section + "." + name
	shapeEnv := componentShapeEnv(comp)
	for _, k := range sortedKeys(comp) {
		res, err := expandAllMarked(comp[k], tpl, key+"."+k, shapeEnv)
		if err != nil {
			return err
		}
		comp[k] = res
	}
	if esm.leafCalls == nil {
		esm.leafCalls = map[string]map[string]leafCalls{}
	}
	esm.leafCalls[key] = takeLeafCalls(comp)
	block := matchlessBlock(tpl, order)
	if block.len() == 0 {
		return nil
	}
	if esm.componentTemplates == nil {
		esm.componentTemplates = map[string]*orderedMap{}
	}
	esm.componentTemplates[key] = block
	return nil
}
