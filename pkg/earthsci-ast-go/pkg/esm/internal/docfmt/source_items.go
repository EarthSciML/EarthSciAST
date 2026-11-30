package docfmt

// The skeleton as a sequence of constructs. Port of
// formal/Esm/Document/Source/Items.lean (Rust: document/source/items.rs);
// prefix `items`.
//
// itemsItems lists the constructs of a skeleton in the printer's order;
// itemsUnitems reads a construct sequence back. Math entries are held as the
// container's math text at this layer; itemsRawDoc prints them under each
// component's symbol table and itemsCookDoc reads them back. itemsMathifyDoc
// prints the expressions of the path blocks as math leaves and
// itemsCookDocBlocks reads every math leaf of a path block back.

// RItemKind says which variant an RItem is.
type RItemKind uint8

// The construct variants.
const (
	RIDesc RItemKind = iota
	RIBlock
	RIComp
	RIDecl
	RIEqn
	RIEqx
	RIRxn
	RIPlot
	RITm
)

// RItem is `Source.RItem`: one construct of a document. An equation is its
// math text, uninterpreted; so is a reaction's rate.
type RItem struct {
	K    RItemKind
	S    string      // RIDesc text, RIBlock key, RIComp name, RIEqn/RIEqx math text
	V    Json        // RIBlock value
	Kind Kind        // RIComp
	Decl Decl        // RIDecl
	Role Role        // RIEqx
	Rxn  Rxn[string] // RIRxn
	Plot Obj         // RIPlot
	Tm   Tm[string]  // RITm
}

// itemsMItem is `Source.mItem`: the construct of a math entry.
func itemsMItem(m *MR) RItem {
	switch m.K {
	case MxRxn:
		return RItem{K: RIRxn, Rxn: m.Rxn}
	case MxPlot:
		return RItem{K: RIPlot, Plot: m.Plot}
	case MxTm:
		return RItem{K: RITm, Tm: m.Tm}
	}
	if m.Role == RoleEqn {
		return RItem{K: RIEqn, S: m.Eq}
	}
	return RItem{K: RIEqx, Role: m.Role, S: m.Eq}
}

// itemsCompItems is `Source.compItems`: the constructs of a component section.
func itemsCompItems(c *Comp[MR], out []RItem) []RItem {
	out = append(out, RItem{K: RIComp, Kind: c.Kind, S: c.Name})
	if c.HasDesc {
		out = append(out, RItem{K: RIDesc, S: c.Desc})
	}
	for _, d := range c.Decls {
		out = append(out, RItem{K: RIDecl, Decl: d})
	}
	for i := range c.Math {
		out = append(out, itemsMItem(&c.Math[i]))
	}
	for _, kv := range c.MathBlocks {
		out = append(out, RItem{K: RIBlock, S: kv.K, V: kv.V})
	}
	for _, kv := range c.Blocks {
		out = append(out, RItem{K: RIBlock, S: kv.K, V: kv.V})
	}
	return out
}

// itemsItems is `Source.items`: the constructs of a skeleton, in the printer's
// order.
func itemsItems(d *Doc[MR]) []RItem {
	var out []RItem
	if d.HasDesc {
		out = append(out, RItem{K: RIDesc, S: d.Desc})
	}
	for _, kv := range d.Blocks {
		out = append(out, RItem{K: RIBlock, S: kv.K, V: kv.V})
	}
	for i := range d.Math {
		out = append(out, itemsMItem(&d.Math[i]))
	}
	for i := range d.Comps {
		out = itemsCompItems(&d.Comps[i], out)
	}
	return out
}

// itemsAddTo is `Source.addTo`: add a construct to a component section; a
// second description is refused.
func itemsAddTo(c *Comp[MR], it RItem) bool {
	switch it.K {
	case RIDesc:
		if c.HasDesc {
			return false
		}
		c.HasDesc, c.Desc = true, it.S
	case RIBlock:
		if skIsMathField(it.S) {
			c.MathBlocks = append(c.MathBlocks, KV{it.S, it.V})
		} else {
			c.Blocks = append(c.Blocks, KV{it.S, it.V})
		}
	case RIDecl:
		c.Decls = append(c.Decls, it.Decl)
	case RIEqn:
		c.Math = append(c.Math, MR{K: MxEq, Role: RoleEqn, Eq: it.S})
	case RIEqx:
		c.Math = append(c.Math, MR{K: MxEq, Role: it.Role, Eq: it.S})
	case RIRxn:
		c.Math = append(c.Math, MR{K: MxRxn, Rxn: it.Rxn})
	case RIPlot:
		c.Math = append(c.Math, MR{K: MxPlot, Plot: it.Plot})
	case RITm:
		c.Math = append(c.Math, MR{K: MxTm, Tm: it.Tm})
	default:
		return false
	}
	return true
}

// itemsSt is `Source.St`: the reader's state.
type itemsSt struct {
	hasDesc bool
	desc    string
	blocks  Obj
	math    []MR
	comps   []Comp[MR]
	hasCur  bool
	cur     Comp[MR]
}

// itemsStep is `Source.step`: read one construct. Before the first directive
// only a description, blocks and templates are allowed.
func itemsStep(st *itemsSt, it RItem) bool {
	if it.K == RIComp {
		if st.hasCur {
			st.comps = append(st.comps, st.cur)
		}
		st.hasCur, st.cur = true, Comp[MR]{Kind: it.Kind, Name: it.S}
		return true
	}
	if st.hasCur {
		return itemsAddTo(&st.cur, it)
	}
	switch it.K {
	case RIDesc:
		if st.hasDesc {
			return false
		}
		st.hasDesc, st.desc = true, it.S
	case RIBlock:
		st.blocks = append(st.blocks, KV{it.S, it.V})
	case RITm:
		st.math = append(st.math, MR{K: MxTm, Tm: it.Tm})
	default:
		return false
	}
	return true
}

// itemsUnitems is `Source.unitems`: read a construct sequence (with the front
// matter) into a skeleton.
func itemsUnitems(front Obj, its []RItem) (Doc[MR], bool) {
	var st itemsSt
	for _, it := range its {
		if !itemsStep(&st, it) {
			return Doc[MR]{}, false
		}
	}
	comps := st.comps
	if st.hasCur {
		comps = append(comps, st.cur)
	}
	return Doc[MR]{Front: front, HasDesc: st.hasDesc, Desc: st.desc, Blocks: st.blocks, Math: st.math, Comps: comps}, true
}

// itemsRawDoc is `Source.rawDoc`: every math entry printed under its symbol
// table.
func itemsRawDoc(pr func(*Sym, *MC) MR, d *Doc[MC]) Doc[MR] {
	ts := skTopSym(d)
	math := make([]MR, len(d.Math))
	for i := range d.Math {
		math[i] = pr(ts, &d.Math[i])
	}
	comps := make([]Comp[MR], len(d.Comps))
	for i := range d.Comps {
		c := &d.Comps[i]
		s := skSymFor(d, c)
		comps[i] = skMapMath(c, func(_ *Comp[MC], m *MC) MR { return pr(s, m) })
	}
	return Doc[MR]{Front: d.Front, HasDesc: d.HasDesc, Desc: d.Desc, Blocks: d.Blocks, Math: math, Comps: comps}
}

// itemsCookComp is `Source.cookComp`: read a component's math entries under
// its symbol table; one math text may hold several equations.
func itemsCookComp(lim *Lim, ck func(*Lim, *Sym, *MR) ([]MC, bool), d *Doc[MR], c *Comp[MR]) (Comp[MC], bool) {
	s := skSymFor(d, c)
	var math []MC
	for i := range c.Math {
		ms, ok := ck(lim, s, &c.Math[i])
		if !ok {
			return Comp[MC]{}, false
		}
		math = append(math, ms...)
	}
	return Comp[MC]{
		Kind: c.Kind, Name: c.Name, HasDesc: c.HasDesc, Desc: c.Desc, Decls: c.Decls,
		Math: math, MathBlocks: c.MathBlocks, Blocks: c.Blocks,
	}, true
}

// itemsCookDoc is `Source.cookDoc`: read every math entry of a skeleton.
func itemsCookDoc(lim *Lim, ck func(*Lim, *Sym, *MR) ([]MC, bool), d *Doc[MR]) (Doc[MC], bool) {
	ts := skTopSym(d)
	var rm []MC
	for i := range d.Math {
		ms, ok := ck(lim, ts, &d.Math[i])
		if !ok {
			return Doc[MC]{}, false
		}
		rm = append(rm, ms...)
	}
	cs := make([]Comp[MC], len(d.Comps))
	for i := range d.Comps {
		c, ok := itemsCookComp(lim, ck, d, &d.Comps[i])
		if !ok {
			return Doc[MC]{}, false
		}
		cs[i] = c
	}
	return Doc[MC]{Front: d.Front, HasDesc: d.HasDesc, Desc: d.Desc, Blocks: d.Blocks, Math: rm, Comps: cs}, true
}

// ## Expressions inside path blocks

// itemsStepKey is `Source.stepKey`: the rests of the paths that continue
// through an object entry with key k (hasK) or an array element (!hasK, which
// Any and Elem match).
func itemsStepKey(k string, hasK bool, ps [][]PathSeg) [][]PathSeg {
	var out [][]PathSeg
	for _, p := range ps {
		if len(p) == 0 {
			continue
		}
		h := p[0]
		if h.Any || (!hasK && h.Elem) || (hasK && !h.Elem && h.Key == k) {
			out = append(out, p[1:])
		}
	}
	return out
}

// itemsAtPaths is `Source.atPaths`: leaf applied to every value of v at one of
// the paths ps (the shortest first: a value at a path is not looked into);
// every other value as it is.
func itemsAtPaths(leaf func(Json) Json, ps [][]PathSeg, v Json) Json {
	if len(ps) == 0 {
		return v // `atPaths_nil`
	}
	for _, p := range ps {
		if len(p) == 0 {
			return leaf(v)
		}
	}
	switch x := v.(type) {
	case []Json:
		q := itemsStepKey("", false, ps)
		out := make([]Json, len(x))
		for i, e := range x {
			out[i] = itemsAtPaths(leaf, q, e)
		}
		return out
	case Obj:
		out := make(Obj, len(x))
		for i, kv := range x {
			out[i] = KV{kv.K, itemsAtPaths(leaf, itemsStepKey(kv.K, true, ps), kv.V)}
		}
		return out
	}
	return v
}

// itemsMathify is `Source.mathify`: in a section's path blocks, every value at
// one of the paths ps (keyed by the block's key) that is a well-formed
// expression whose math text (prR under s) the container can delimit
// (jsonMathOK and mok) becomes that math leaf (`Source.mathLeaf`); every other
// value stays as it is.
func itemsMathify(prR func(*Sym, Json) string, mok func(string) bool, s *Sym, ps [][]PathSeg, bs Obj) Obj {
	leaf := func(v Json) Json {
		if !exprIsE(v) {
			return v
		}
		if t := prR(s, v); jsonMathOK(t) && mok(t) {
			return Math{t}
		}
		return v
	}
	if bs == nil {
		return nil
	}
	out := make(Obj, len(bs))
	for i, kv := range bs {
		out[i] = KV{kv.K, itemsAtPaths(leaf, itemsStepKey(kv.K, true, ps), kv.V)}
	}
	return out
}

// itemsCookV is `Source.cookV`: every math leaf of a value read back with ck.
// The bool result says whether every leaf read; changed says whether the value
// held a math leaf (when it did not, the value is returned as it is, not
// copied).
func itemsCookV(ck func(string) (Json, bool), v Json) (out Json, ok, changed bool) {
	switch x := v.(type) {
	case Math:
		y, ok := ck(x.Text)
		return y, ok, true
	case []Json:
		var xs []Json
		for i, e := range x {
			y, ok, ch := itemsCookV(ck, e)
			if !ok {
				return nil, false, false
			}
			if xs == nil {
				if !ch {
					continue
				}
				xs = make([]Json, len(x))
				copy(xs, x[:i])
			}
			xs[i] = y
		}
		if xs == nil {
			return v, true, false
		}
		return xs, true, true
	case Obj:
		return itemsCookO(ck, x)
	}
	return v, true, false
}

// itemsCookO is `Source.cookO`: kvs itself when no value holds a math leaf.
func itemsCookO(ck func(string) (Json, bool), kvs Obj) (out Obj, ok, changed bool) {
	for i, kv := range kvs {
		y, ok, ch := itemsCookV(ck, kv.V)
		if !ok {
			return nil, false, false
		}
		if out == nil {
			if !ch {
				continue
			}
			out = make(Obj, len(kvs))
			copy(out, kvs[:i])
		}
		out[i] = KV{kv.K, y}
	}
	if out == nil {
		return kvs, true, false
	}
	return out, true, true
}

// itemsCookBlocks is `Source.cookBlocks`: every math leaf of a section's path
// blocks read back as an expression under s, wherever it is.
func itemsCookBlocks(lim *Lim, ckR func(*Lim, *Sym, string) (Json, bool), s *Sym, bs Obj) (Obj, bool) {
	out, ok, _ := itemsCookO(func(t string) (Json, bool) { return ckR(lim, s, t) }, bs)
	return out, ok
}

// itemsMathifyDoc is `Source.mathifyDoc`: print the path blocks of a skeleton,
// each section's under its symbol table (a component's, or the document's for
// the top-level blocks); mok is the container's test of math text.
func itemsMathifyDoc(prR func(*Sym, Json) string, mok func(string) bool, d *Doc[MR]) Doc[MR] {
	out := *d
	out.Blocks = itemsMathify(prR, mok, skTopSym(d), skTopExprPaths, d.Blocks)
	out.Comps = make([]Comp[MR], len(d.Comps))
	for i := range d.Comps {
		c := d.Comps[i]
		c.Blocks = itemsMathify(prR, mok, skSymFor(d, &d.Comps[i]), skCompExprPaths, d.Comps[i].Blocks)
		out.Comps[i] = c
	}
	return out
}

// itemsCookDocBlocks is `Source.cookDocBlocks`: read the path blocks of a
// skeleton, every math leaf of a section's blocks under the section's symbol
// table.
func itemsCookDocBlocks(lim *Lim, ckR func(*Lim, *Sym, string) (Json, bool), d *Doc[MR]) (Doc[MR], bool) {
	out := *d
	bs, ok := itemsCookBlocks(lim, ckR, skTopSym(d), d.Blocks)
	if !ok {
		return Doc[MR]{}, false
	}
	out.Blocks = bs
	out.Comps = make([]Comp[MR], len(d.Comps))
	for i := range d.Comps {
		c := d.Comps[i]
		b, ok := itemsCookBlocks(lim, ckR, skSymFor(d, &d.Comps[i]), d.Comps[i].Blocks)
		if !ok {
			return Doc[MR]{}, false
		}
		c.Blocks = b
		out.Comps[i] = c
	}
	return out, true
}

// bodyKey identifies a template body for bodyMemo. A non-empty array or
// object is keyed by its backing array and length: the document being printed
// holds it, unchanged, for the whole print, so two bodies sharing them are the
// same value. Any other value is keyed by its type and contents.
type bodyKey struct {
	obj *KV
	arr *Json
	n   int
	tag byte
	val string
}

func bodyKeyOf(b Json) bodyKey {
	switch x := b.(type) {
	case Obj:
		if len(x) > 0 {
			return bodyKey{obj: &x[0], n: len(x)}
		}
		return bodyKey{tag: 'o'}
	case []Json:
		if len(x) > 0 {
			return bodyKey{arr: &x[0], n: len(x)}
		}
		return bodyKey{tag: 'a'}
	case nil:
		return bodyKey{tag: 'z'}
	case bool:
		return bodyKey{tag: 'b', val: Render(x)}
	case JNum:
		return bodyKey{tag: 'n', val: Render(x)}
	case string:
		return bodyKey{tag: 's', val: x}
	case Math:
		return bodyKey{tag: 'm', val: x.Text}
	}
	return bodyKey{tag: '?', val: Render(b)}
}

type bodyMemoEntry struct {
	s *Sym
	t string
}

// bodyMemo is a template body's printed text, computed once per print: the
// container's capability check (`Caps.tm`) and its printer (`prMx`) both need
// it, and a body in the defining form is printed and read back to be chosen.
// An entry is reused only under an equal symbol table.
type bodyMemo struct {
	pr   func(*Sym, Json) string
	memo map[bodyKey]bodyMemoEntry
}

func newBodyMemo(pr func(*Sym, Json) string) *bodyMemo {
	return &bodyMemo{pr: pr, memo: map[bodyKey]bodyMemoEntry{}}
}

// print is the body printer, through the memo.
func (m *bodyMemo) print(s *Sym, b Json) string {
	k := bodyKeyOf(b)
	if e, ok := m.memo[k]; ok && symEqual(e.s, s) {
		return e.t
	}
	t := m.pr(s, b)
	m.memo[k] = bodyMemoEntry{s, t}
	return t
}

// symEqual is equality of two symbol tables.
func symEqual(a, b *Sym) bool {
	if a == b {
		return true
	}
	if !stringsEqual(a.Names, b.Names) || len(a.Templates) != len(b.Templates) {
		return false
	}
	for i := range a.Templates {
		x, y := &a.Templates[i], &b.Templates[i]
		if x.Name != y.Name || !stringsEqual(x.Params, y.Params) {
			return false
		}
	}
	return true
}

// itemsPrMx is `Source.prMx`: a math entry's text, from the equation,
// expression and template-body printers (a template's body, not a rule's,
// uses prD).
func itemsPrMx(prE func(*Sym, *Eqn) string, prR, prD func(*Sym, Json) string, s *Sym, m *MC) MR {
	switch m.K {
	case MxRxn:
		x := &m.Rxn
		return MR{K: MxRxn, Rxn: Rxn[string]{
			ID: x.ID, HasSubs: x.HasSubs, Subs: x.Subs, HasProds: x.HasProds, Prods: x.Prods,
			Rate: prR(s, x.Rate), Attrs: x.Attrs,
		}}
	case MxPlot:
		return MR{K: MxPlot, Plot: m.Plot}
	case MxTm:
		t := &m.Tm
		sc := t.scope(s)
		out := Tm[string]{Name: t.Name, Params: t.Params, HasLhs: t.HasLhs, Attrs: t.Attrs}
		if t.HasLhs {
			out.Lhs = prR(t.mscope(s), t.Lhs)
			out.Body = prR(sc, t.Body)
		} else {
			out.Body = prD(sc, t.Body)
		}
		return MR{K: MxTm, Tm: out}
	}
	return MR{K: MxEq, Role: m.Role, Eq: prE(s, &m.Eq)}
}

// itemsCkMx is `Source.ckMx`: read a math entry's text back (a template's
// body, not a rule's, with ckD).
func itemsCkMx(lim *Lim, ckE func(*Lim, *Sym, string) ([]Eqn, bool), ckR, ckD func(*Lim, *Sym, string) (Json, bool), s *Sym, m *MR) ([]MC, bool) {
	switch m.K {
	case MxRxn:
		x := &m.Rxn
		j, ok := ckR(lim, s, x.Rate)
		if !ok {
			return nil, false
		}
		return []MC{{K: MxRxn, Rxn: Rxn[Json]{
			ID: x.ID, HasSubs: x.HasSubs, Subs: x.Subs, HasProds: x.HasProds, Prods: x.Prods,
			Rate: j, Attrs: x.Attrs,
		}}}, true
	case MxPlot:
		return []MC{{K: MxPlot, Plot: m.Plot}}, true
	case MxTm:
		t := &m.Tm
		sc := t.scope(s)
		out := Tm[Json]{Name: t.Name, Params: t.Params, HasLhs: t.HasLhs, Attrs: t.Attrs}
		if t.HasLhs {
			l, ok := ckR(lim, t.mscope(s), t.Lhs)
			if !ok {
				return nil, false
			}
			out.Lhs = l
		}
		ckB := ckD
		if t.HasLhs {
			ckB = ckR
		}
		b, ok := ckB(lim, sc, t.Body)
		if !ok {
			return nil, false
		}
		out.Body = b
		return []MC{{K: MxTm, Tm: out}}, true
	}
	es, ok := ckE(lim, s, m.Eq)
	if !ok {
		return nil, false
	}
	out := make([]MC, len(es))
	for i, e := range es {
		out[i] = MC{K: MxEq, Role: m.Role, Eq: e}
	}
	return out, true
}
