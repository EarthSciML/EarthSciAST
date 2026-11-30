package docfmt

import (
	"encoding/json"
	"strings"
	"testing"
)

func fromJSONText(t *testing.T, text string) Json {
	t.Helper()
	dec := json.NewDecoder(strings.NewReader(text))
	dec.UseNumber()
	var v any
	if err := dec.Decode(&v); err != nil {
		t.Fatal(err)
	}
	return FromGo(v)
}

// A `)_` starts a template's defining form only before an output subscript
// and the defining marker.
func TestTemplateHeadNeedsDefiningMarker(t *testing.T) {
	md := []struct {
		s  string
		ok bool
	}{
		{`)_{s} \coloneqq \sum_{k} u_{k, s}`, true},
		{`)_s \coloneqq u_{s}`, true},
		{`)_{s, t} \coloneqq u_{s, t}`, true},
		{`)_{\{ a} \coloneqq u`, true},
		{`)_{s} = y`, false},
		{`)_{s}`, false},
		{`)_ \coloneqq u`, false},
		{`)_{s} \coloneq u`, false},
	}
	for _, c := range md {
		r, ok := mdDefEnd([]rune(c.s))
		if ok != c.ok || (ok && string(r) != c.s[1:]) {
			t.Errorf("mdDefEnd(%q) = %q, %v", c.s, string(r), ok)
		}
	}
	typ := []struct {
		s  string
		ok bool
	}{
		{`)_s := sum_(k in S) u_(k, s), s in C`, true},
		{`)_(s, t) := u_(s, t)`, true},
		{`)_italic("a b") := u`, true},
		{`)_italic("a\" b") := u`, true},
		{`)_s = y`, false},
		{`)_s`, false},
		{`)_ := u`, false},
		{`)_(s := u`, false},
	}
	for _, c := range typ {
		r, ok := stypDefEndT([]rune(c.s))
		if ok != c.ok || (ok && string(r) != c.s[1:]) {
			t.Errorf("stypDefEndT(%q) = %q, %v", c.s, string(r), ok)
		}
	}
	// A backslash escapes a whole character, not a byte.
	if n := mdSubLen([]rune(`\é x`)); n != 2 {
		t.Errorf("mdSubLen escaped rune = %d", n)
	}
	if n := mdSubLen([]rune(`a\`)); n != 2 {
		t.Errorf("mdSubLen trailing backslash = %d", n)
	}
	if n := stypSubLenT([]rune(`"\é x" y`)); n != 6 {
		t.Errorf("stypSubLenT escaped rune = %d", n)
	}
}

// A display such as `op("f")(x)_s = y` is an equation, not a template.
func TestOutputSubscriptedCallReadsAsEquation(t *testing.T) {
	vars := []string{"s", "x", "y"}
	var typ, md strings.Builder
	typ.WriteString("#import \"@preview/esm:0.1.0\": *\n#show: esm-document.with(esm: \"2.4.0\")\n\n#model(\"M\")\n")
	md.WriteString("---\nesm: \"2.4.0\"\n---\n\n::model[M]\n")
	for _, v := range vars {
		typ.WriteString("\n#var($" + v + "$)\n")
		md.WriteString("\n:var[$" + v + "$]{}\n")
	}
	typ.WriteString("\n$ op(\"f\")(x)_s = y $\n")
	md.WriteString("\n$$\n\\operatorname{f}(x)_{s} = y\n$$\n")
	check := func(name string, v Json, ok bool) {
		t.Helper()
		if !ok {
			t.Fatalf("%s: document refused", name)
		}
		m := lookV("M", lookV("models", v.(Obj)).(Obj)).(Obj)
		if _, has := exprLook("operators", m); has {
			t.Errorf("%s: read a template: %s", name, Render(v))
		}
		eqs, _ := lookV("equations", m).([]Json)
		if len(eqs) != 1 || !JsonEqual(lookV("rhs", eqs[0].(Obj)), "y") {
			t.Errorf("%s: not one equation `… = y`: %s", name, Render(v))
		}
	}
	v, ok := typDocParseTyp(&Lim{}, typ.String())
	check("typst", v, ok)
	v, ok = mdDocParseMd(&Lim{}, md.String())
	check("markdown", v, ok)
}

// The template body printer runs once per template per print, and the
// printed document is the one printed without the memo.
func TestTemplateBodyPrintedOncePerPrint(t *testing.T) {
	d := fromJSONText(t, `{"esm": "2.4.0", "index_sets": {"C": {"kind": "interval", "size": 2},
	"S": {"kind": "interval", "size": 3}}, "metadata": {"name": "fixture"}, "models": {"M":
	{"equations": [{"lhs": "y", "rhs": {"args": [], "bindings": {"u": "w"}, "name": "total",
	"op": "apply_operator"}}], "operators": {"total": {"body": {"args": [], "expr": {"args":
	[{"args": ["u", "k", "s"], "op": "index"}, {"args": ["dz", "k"], "op": "index"}], "op": "*"},
	"op": "faq", "output_idx": ["s"], "ranges": {"k": {"from": "S"}, "s": {"from": "C"}}},
	"params": ["u"]}}, "variables": {"dz": {"type": "parameter"}, "w": {"type": "parameter"},
	"y": {"type": "unknown"}}}}}`)
	lim := &Lim{}
	counting := func(pr func(*Sym, Json) string, n *int) func(*Sym, Json) string {
		return func(s *Sym, b Json) string { *n++; return pr(s, b) }
	}

	var nMd int
	memo := newBodyMemo(counting(mathPrintLatexBody, &nMd)).print
	doc := skToDoc(lim, capsMd{memo}, d)
	r0 := itemsRawDoc(mdDocPrMdx(memo), &doc)
	if nMd != 1 {
		t.Errorf("markdown: body printed %d times", nMd)
	}
	plain := skToDoc(lim, capsMd{mathPrintLatexBody}, d)
	p0 := itemsRawDoc(mdDocPrMdx(mathPrintLatexBody), &plain)
	if a, b := renderMd(&r0), renderMd(&p0); a != b || a != mdDocPrintMd(lim, d) {
		t.Errorf("markdown: memo changed the output:\n%s\n%s", a, b)
	}
	if out := mdDocPrintMd(lim, d); !strings.Contains(out, `\operatorname{total}(u)_{s} \coloneqq `) {
		t.Errorf("markdown: not in the defining form:\n%s", out)
	}

	var nT int
	memo = newBodyMemo(counting(mathPrintTypstBody, &nT)).print
	doc = skToDoc(lim, capsT{memo}, d)
	r0 = itemsRawDoc(typDocPrTx(memo), &doc)
	if nT != 1 {
		t.Errorf("typst: body printed %d times", nT)
	}
	plain = skToDoc(lim, capsT{mathPrintTypstBody}, d)
	p0 = itemsRawDoc(typDocPrTx(mathPrintTypstBody), &plain)
	if a, b := renderTyp(&r0), renderTyp(&p0); a != b || a != typDocPrintTyp(lim, d) {
		t.Errorf("typst: memo changed the output:\n%s\n%s", a, b)
	}
	if out := typDocPrintTyp(lim, d); !strings.Contains(out, `op("total")(u)_s := `) {
		t.Errorf("typst: not in the defining form:\n%s", out)
	}
}

// renderMd and renderTyp finish a print from its math texts, as
// mdDocPrintMd and typDocPrintTyp do.
func renderMd(r0 *Doc[MR]) string {
	raw := itemsMathifyDoc(mathPrintLatex, yamlPlainMathOK, r0)
	return string(mdDocFrontMd(r0.Front)) + string(mdRender(mdDocCanonSegs(itemsItems(&raw))))
}

func renderTyp(r0 *Doc[MR]) string {
	raw := itemsMathifyDoc(mathPrintTypst, func(string) bool { return true }, r0)
	return string(typDocHeaderT(r0.Front)) + string(stypRender(typDocCanonSegs(itemsItems(&raw))))
}

// JsonEqual compares by exact type at every level.
func TestJsonEqualIsStrict(t *testing.T) {
	one := IntNum(1)
	oneDec := JNum{Dec: true, Digits: []byte{1}}
	ne := []struct{ a, b Json }{
		{true, one},
		{one, oneDec},
		{one, "1"},
		{true, "true"},
		{nil, false},
		{one, int64(1)},
		{one, 1},
		{oneDec, 1.0},
		{[]Json{one}, []Json{oneDec}},
		{[]Json{true}, []Json{one}},
		{[]Json{one}, []Json{one, one}},
		{Obj{{"a", one}, {"b", true}}, Obj{{"b", true}, {"a", one}}},
		{Obj{{"a", []Json{one}}}, Obj{{"a", []Json{true}}}},
		{Obj{}, []Json{}},
		{Math{"x"}, "x"},
	}
	for _, c := range ne {
		if JsonEqual(c.a, c.b) || JsonEqual(c.b, c.a) {
			t.Errorf("JsonEqual(%#v, %#v) holds", c.a, c.b)
		}
	}
	eq := []struct{ a, b Json }{
		{one, IntNum(1)},
		{oneDec, JNum{Dec: true, Digits: []byte{1}}},
		{Obj{{"a", []Json{one, "s", nil}}}, Obj{{"a", []Json{IntNum(1), "s", nil}}}},
	}
	for _, c := range eq {
		if !JsonEqual(c.a, c.b) {
			t.Errorf("JsonEqual(%#v, %#v) fails", c.a, c.b)
		}
	}
}
