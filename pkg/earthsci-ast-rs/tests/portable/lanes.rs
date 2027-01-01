//! A whole column as a lane: the forms an array variable of a column takes,
//! each lane with its own states and run-time arrays, against the column
//! evaluated alone, bit for bit.

use earthsci_ast::{
    Compiler, ForcingSet, LaneKind, LaneProgram, ProblemOptions, RhsProgram, RhsWorkspace,
    esm_problem, rhs_program,
};
use serde_json::{Value, json};

const LEV: usize = 5;
const SP: usize = 2;

fn ix(v: Value, subs: &[Value]) -> Value {
    let args: Vec<Value> = std::iter::once(v).chain(subs.iter().cloned()).collect();
    json!({"op": "index", "args": args})
}

fn op(op: &str, args: Value) -> Value {
    json!({"op": op, "args": args})
}

fn call(name: &str, bindings: Value) -> Value {
    json!({"op": "apply_operator", "name": name, "args": [], "bindings": bindings})
}

fn faq(out: Value, ranges: Value, expr: Value) -> Value {
    json!({"op": "faq", "args": [], "output_idx": out, "ranges": ranges, "expr": expr})
}

/// A column that mixes a tracer `q` over `lev` and `sp` with the interface
/// coefficient `kz`, a run-time array, and exchanges with a slab `s`, a state
/// without an axis. `div` is defined whole by a reference to a definition that
/// calls another, whose regions are an interior definition and two boundary
/// rows with a literal output index; `lim` and `net` are elementwise
/// operations on arrays written in place; `by_place` has operands that name no
/// axes, `by_name` one that names them in another order (esm-spec §4.3.4), and
/// `twice` a region value whose own range starts elsewhere than the region.
fn column() -> Value {
    let all = json!({"k": {"from": "lev"}, "s": {"from": "sp"}});
    let flux = |k: Value| call("flux", json!({"c": "c", "w": "w", "k": k, "s": "s"}));
    let up = |k: i64| json!({"op": "+", "args": ["k", k]});
    let d = |v: Value| json!({"op": "D", "args": [v], "wrt": "t"});
    let n = LEV as i64;
    json!({
        "esm": "2.6.0",
        "metadata": {"name": "column_lanes", "authors": ["test"]},
        "index_sets": {"lev": {"kind": "interval", "size": LEV},
                       "sp": {"kind": "interval", "size": SP},
                       "other": {"kind": "interval", "size": SP},
                       "pair": {"kind": "interval", "size": 2 * SP}},
        "models": {"M": {
            "operators": {
                "flux": {"params": ["c", "w", "k", "s"], "body": op("*", json!([
                    ix(json!("w"), &[json!("k")]),
                    op("-", json!([ix(json!("c"), &[json!("k"), json!("s")]),
                                   ix(json!("c"), &[op("-", json!(["k", 1])), json!("s")])]))]))},
                "interior": {"params": ["c", "w"], "body": faq(json!(["k", "s"]),
                    json!({"k": [2, n - 1], "s": {"from": "sp"}}),
                    op("-", json!([flux(up(1)), flux(json!("k"))])))},
                "closed": {"params": ["c", "w"], "body": {"op": "makearray", "args": [],
                    "regions": [[[2, n - 1], [1, SP]], [[1, 1], [1, SP]], [[n, n], [1, SP]]],
                    "values": [
                        call("interior", json!({"c": "c", "w": "w"})),
                        faq(json!([1, "s"]), json!({"s": {"from": "sp"}}), flux(json!(2))),
                        faq(json!([1, "s"]), json!({"s": {"from": "sp"}}),
                            op("-", json!([flux(json!(n))])))]}},
                "divergence": {"params": ["c", "w"],
                               "body": call("closed", json!({"c": "c", "w": "w"}))}
            },
            "variables": {
                "q": {"type": "unknown", "shape": ["lev", "sp"], "default": 1.0},
                "s": {"type": "unknown", "default": 2.0},
                "kz": {"type": "parameter", "shape": ["lev"], "default": [0.0, 0.7, 1.3, 0.4, 0.9]},
                "b": {"type": "parameter", "default": 0.3},
                "o": {"type": "unknown", "shape": ["lev", "other"]},
                "by_place": {"type": "unknown", "shape": ["lev", "sp"]},
                "by_name": {"type": "unknown", "shape": ["lev", "sp"]},
                "twice": {"type": "unknown", "shape": ["lev", "pair"]},
                "div": {"type": "unknown", "shape": ["lev", "sp"]},
                "lim": {"type": "unknown", "shape": ["lev", "sp"]},
                "net": {"type": "unknown", "shape": ["lev", "sp"]}
            },
            "equations": [
                {"lhs": "div", "rhs": call("divergence", json!({"c": "q", "w": "kz"}))},
                {"lhs": "lim", "rhs": op("-", json!([call("divergence", json!({"c": "div", "w": "kz"}))]))},
                {"lhs": "net", "rhs": op("ifelse", json!([op(">", json!(["s", "b"])),
                    faq(json!(["k", "s"]), all.clone(),
                        op("*", json!(["b", ix(json!("lim"), &[json!("k"), json!("s")])]))),
                    "div"]))},
                {"lhs": "o", "rhs": faq(json!(["k", "g"]), json!({"k": {"from": "lev"}, "g": {"from": "other"}}),
                    op("*", json!(["s", ix(json!("q"), &[json!("k"), json!("g")])])))},
                {"lhs": "by_place", "rhs": op("ifelse", json!([op(">", json!(["s", "b"])),
                    faq(json!(["k", "g"]), json!({"k": [1, LEV], "g": [1, SP]}),
                        ix(json!("o"), &[json!("k"), json!("g")])),
                    faq(json!(["k", "g"]), json!({"k": [1, LEV], "g": [1, SP]}), json!(0))]))},
                {"lhs": "by_name", "rhs": op("-", json!([
                    faq(json!(["s", "k"]), all.clone(),
                        op("*", json!(["k", ix(json!("q"), &[json!("k"), json!("s")])])))]))},
                {"lhs": "twice", "rhs": {"op": "makearray", "args": [],
                    "regions": [[[1, LEV], [1, SP]], [[1, LEV], [SP + 1, 2 * SP]]],
                    "values": [
                        faq(json!(["k", "s"]), all.clone(), ix(json!("q"), &[json!("k"), json!("s")])),
                        faq(json!(["k", "s"]), all.clone(),
                            op("*", json!(["b", ix(json!("q"), &[json!("k"), json!("s")])])))]}},
                {"lhs": d(json!("q")), "rhs": op("+", json!(["div", "net", "by_place", "by_name",
                    faq(json!(["k", "s"]), all.clone(),
                        op("-", json!([ix(json!("twice"), &[json!("k"), json!("s")]),
                            ix(json!("twice"), &[json!("k"), op("+", json!(["s", SP]))])])))]))},
                {"lhs": d(json!("s")), "rhs": op("-", json!([
                    ix(json!("net"), &[json!(1), json!(2)]), op("*", json!(["b", "s"]))]))}
            ]
        }}
    })
}

fn program(doc: &Value) -> RhsProgram {
    let options = ProblemOptions {
        compiler: Some(Compiler::Native),
        runtime_array_parameters: earthsci_ast::RuntimeArrayParameters::named(vec![
            "M.kz".to_string(),
        ]),
        ..Default::default()
    };
    rhs_program(&esm_problem(doc, (0.0, 1.0), options).expect("builds")).expect("program")
}

/// `n` numbers that no other lane has.
fn values(n: usize, lane: usize) -> Vec<f64> {
    (0..n)
        .map(|e| 0.1 + ((e * 7919 + lane * 6131) % 101) as f64 / 37.0)
        .collect()
}

/// Evaluate `lanes` with other states (and, with `arrays`, other run-time
/// arrays) in every lane, and each lane's column alone. Every lane also has
/// its own value of each scalar parameter in the layout's `aux`.
fn check(prog: &RhsProgram, lanes: &LaneProgram, arrays: bool) {
    let mut ws = lanes.new_workspace();
    check_call(prog, lanes, arrays, 0, &mut ws);
    if arrays && !lanes.layout().aux.is_empty() {
        // Reuse the workspace and states, changing only the held inputs.
        check_call(prog, lanes, arrays, lanes.layout().capacity, &mut ws);
    }
}

fn check_call(
    prog: &RhsProgram,
    lanes: &LaneProgram,
    arrays: bool,
    input_offset: usize,
    ws: &mut RhsWorkspace,
) {
    let whole = prog.layout().clone();
    let lay = lanes.layout().clone();
    let cap = lay.capacity;
    let p = prog
        .parameter_vector(&Default::default())
        .expect("defaults");
    let shared = prog.default_forcing();
    let (mut u, mut held) = (vec![0.0; lay.u_len], vec![0.0; LEV * cap]);
    let mut aux = vec![0.0; lay.aux_len];
    let mut alone = Vec::new();
    for l in 0..cap {
        let state = values(whole.u_len, l);
        let kz = values(LEV, l + input_offset + 50);
        for b in &lay.u {
            let at = whole.block(&b.name).expect("a state of the column").base;
            for e in 0..b.extents.iter().product::<usize>() {
                u[(b.offset + e) * cap + l] = state[at + e];
            }
        }
        for e in 0..LEV {
            held[e * cap + l] = kz[e];
        }
        let mut own_p = p.clone();
        for b in &lay.aux {
            let mut names = prog.parameters().iter().map(|p| &p.name);
            let at = names.position(|n| *n == b.name).expect("a parameter");
            own_p[at] = 0.2 + 0.9 * (l + input_offset) as f64;
            aux[b.offset * cap + l] = own_p[at];
        }
        let own = ForcingSet::new(prog, vec![kz.into()]).expect("the column's own array");
        let set = if arrays { &own } else { &shared };
        let mut du = vec![f64::NAN; whole.u_len];
        prog.eval_into(
            &state,
            &[],
            &own_p,
            0.5,
            set,
            &mut du,
            &mut prog.new_workspace(),
        )
        .expect("the column alone");
        assert!(du.iter().all(|v| v.is_finite() && *v != 0.0), "{du:?}");
        alone.push(du);
    }
    let set = if arrays {
        assert_eq!(lanes.forcing_slots()[0].shape, [cap, LEV]);
        lanes
            .forcing_set(vec![held.into()])
            .expect("an array per lane")
    } else {
        shared.clone()
    };
    let mut du = vec![f64::NAN; lay.u_len];
    lanes
        .eval_into(&u, &aux, &p, 0.5, &set, &[], cap, &mut du, ws)
        .expect("the lanes");
    for b in &lay.u {
        let at = whole.block(&b.name).expect("a state of the column").base;
        for e in 0..b.extents.iter().product::<usize>() {
            for (l, alone) in alone.iter().enumerate() {
                let (got, want) = (du[(b.offset + e) * cap + l], alone[at + e]);
                assert_eq!(
                    got.to_bits(),
                    want.to_bits(),
                    "{}[{e}] of lane {l} of {cap}: {got:e}, alone {want:e}",
                    b.name
                );
            }
        }
    }
}

/// Every array form of [`column`] at 1, 3 and 8 lanes, `kz` shared by the
/// lanes and held per lane, alone and together with the scalar `b`.
pub fn check_whole_columns() {
    let mut doc = column();
    let model = &mut doc["models"]["M"];
    model["variables"]["forcing"] = json!({"type": "unknown"});
    let equations = model["equations"].as_array_mut().unwrap();
    let slab_rate = &mut equations[8]["rhs"];
    *slab_rate = op("+", json!([slab_rate.take(), "forcing"]));
    equations.push(json!({"lhs": "forcing", "rhs": op("*", json!([
        "b", ix(json!("kz"), &[json!(2)])]))}));
    let prog = program(&doc);
    let columns = || LaneKind::Columns { sets: vec![] };
    for cap in [1, 3, 8] {
        check(&prog, &prog.lanes(columns(), cap).expect("lanes"), false);
        let arrays = ["M.kz".to_string()];
        let own = prog
            .lanes_with_arrays(columns(), cap, &arrays)
            .expect("lanes with their own arrays");
        check(&prog, &own, true);
        let scalars = ["M.b".to_string()];
        let both = prog
            .lanes_holding(columns(), cap, &arrays, &scalars)
            .expect("lanes with their own arrays and scalars");
        assert_eq!(both.layout().aux.len(), 1);
        check(&prog, &both, true);
    }
    let none = prog.lanes_holding(columns(), 2, &[], &["M.kz".to_string()]);
    let error = none.expect_err("not a scalar").to_string();
    assert!(
        error.contains("`M.kz` is not a scalar parameter"),
        "{error}"
    );
    let unknown = prog.lanes_with_arrays(columns(), 2, &["M.b".to_string()]);
    let error = unknown.expect_err("not a slot").to_string();
    assert!(error.contains("`M.b` is not a forcing slot"), "{error}");
}

pub fn check_referenced_array_projections() {
    let column_lanes = |doc: &Value, label: &str| {
        let prog = program(doc);
        let lanes = prog
            .lanes(LaneKind::Columns { sets: vec![] }, 3)
            .unwrap_or_else(|e| panic!("{label} lanes: {e}"));
        check(&prog, &lanes, false);
    };

    let mut explicit = column();
    let lim = &mut explicit["models"]["M"]["equations"][1]["rhs"];
    lim["op"] = json!("broadcast");
    lim["fn"] = json!("-");
    column_lanes(&explicit, "explicit");

    let mut conditional = column();
    let model = &mut conditional["models"]["M"];
    let branch = |factor| {
        faq(
            json!(["k", "s"]),
            json!({"k": {"from": "lev"}, "s": {"from": "sp"}}),
            op(
                "*",
                json!([factor, ix(json!("c"), &[json!("k"), json!("s")])]),
            ),
        )
    };

    model["operators"]["choose"] = json!({"params": ["flag", "c"],
        "body": op("ifelse", json!([op(">", json!(["flag", 0])),
            branch(-1), branch(2)]))});
    model["equations"][1]["rhs"] = call("choose", json!({"flag": "b", "c": "div"}));
    column_lanes(&conditional, "conditional");

    let mut nested = column();
    let model = &mut nested["models"]["M"];
    model["operators"]["inner"] = json!({"params": ["c", "scale"],
        "body": {"op": "makearray", "args": [], "regions": [[[1, LEV], [1, SP]]],
            "values": [faq(json!(["k", "s"]),
                json!({"k": {"from": "lev"}, "s": {"from": "sp"}}),
                op("*", json!(["scale", ix(json!("c"), &[json!("k"), json!("s")])])))]}});
    model["equations"][6]["rhs"]["values"][1] = call("inner", json!({"c": "q", "scale": "b"}));
    column_lanes(&nested, "nested");

    let mut replicated = column();
    let model = &mut replicated["models"]["M"];
    model["operators"]["first"] = json!({"params":["c"],"body":{
        "op":"makearray","args":[],"regions":[[[1,1],[1,1]]],
        "values":[ix(json!("c"), &[json!(1),json!(1)])]}});
    let sum = json!({"op":"broadcast","fn":"+","args":[call("first",json!({"c":"q"})), "q"]});
    model["equations"][7]["rhs"]["args"][4]["expr"] = op(
        "+",
        json!([
            ix(sum.clone(), &[json!(2), json!(2)]),
            ix(sum, &[json!(LEV + 1), json!(2)])
        ]),
    );
    column_lanes(&replicated, "replicated");

    let mut boundary = column();
    let rhs = &mut boundary["models"]["M"]["equations"][7]["rhs"]["args"][4]["expr"];
    *rhs = op(
        "+",
        json!([
            rhs.take(),
            ix(
                op(
                    "+",
                    json!([call("divergence", json!({"c": "q", "w": "kz"})), 1])
                ),
                &[json!(LEV + 1), json!(1)]
            )
        ]),
    );
    column_lanes(&boundary, "boundary");
}

/// Forms that no document of the chemistry column has, each at 1, 3 and 8
/// lanes. The unit tests of `simulate_array::range::lanes` bound the work of
/// those whose cost could grow faster than the lanes or the levels.
pub fn check_forms_beyond_a_column() {
    let own = || ix(json!("q"), &[json!("k"), json!("s")]);
    // The value of `q`'s rate, in place of the read of `twice`.
    let rate = |expr: Value| {
        let mut doc = column();
        doc["models"]["M"]["operators"]["first"] = json!({"params": ["c"], "body": {
            "op": "makearray", "args": [], "regions": [[[1, 1], [1, 1]]],
            "values": [ix(json!("c"), &[json!(1), json!(1)])]}});
        doc["models"]["M"]["equations"][7]["rhs"]["args"][4]["expr"] = expr;
        doc
    };
    // `by_place` defined by a reference to `body`, with `factor` bound.
    let referenced = |body: Value, factor: Value| {
        let mut doc = column();
        let model = &mut doc["models"]["M"];
        model["operators"]["body"] = json!({"params": ["c", "factor"], "body": body});
        model["equations"][4]["rhs"] = call("body", json!({"c": "q", "factor": factor}));
        doc
    };
    let first = || call("first", json!({"c": "q"}));
    let repeated = || json!({"op": "broadcast", "fn": "+", "args": [first(), "q"]});
    let scan = || {
        let mut scan = faq(
            json!(["k", "g"]),
            json!({"k": {"from": "lev"}, "g": {"from": "sp"}, "j": {"from": "lev"}}),
            op(
                "*",
                json!(["factor", ix(json!("c"), &[json!("j"), json!("g")])]),
            ),
        );
        scan["filter"] = op("<=", json!(["j", "k"]));
        scan
    };
    let levels = {
        let n = LEV as i64;
        let row = |k: i64| {
            faq(
                json!(["g"]),
                json!({"g": {"from": "sp"}}),
                op(
                    "*",
                    json!(["factor", ix(json!("c"), &[json!(k), json!("g")])]),
                ),
            )
        };
        json!({"op": "makearray", "args": [],
            "regions": (1..=n).map(|k| json!([[k, k], [1, SP]])).collect::<Vec<_>>(),
            "values": (1..=n).map(row).collect::<Vec<_>>()})
    };
    let nested = {
        let mut doc = referenced(levels, json!("b"));
        let rhs = &mut doc["models"]["M"]["equations"][4]["rhs"];
        *rhs = json!({"op": "makearray", "args": [], "regions": [[[1, LEV], [1, SP]]],
            "values": [rhs.take()]});
        doc
    };
    let row = json!({"op": "makearray", "args": [], "regions": [[[1, 1], [1, SP]]],
        "values": [faq(json!([1, "g"]), json!({"g": [1, SP]}), ix(json!("q"), &[json!(3), json!("g")]))]});
    let one_row = faq(
        json!([]),
        json!({"i": [1, 1]}),
        ix(op("*", json!([2, row])), &[json!("i"), json!("s")]),
    );
    let dense_row = {
        let mut body = faq(
            json!(["k", "g"]),
            json!({"k": {"from": "lev"}, "g": {"from": "sp"}, "j": {"from": "lev"}}),
            op(
                "*",
                json!(["factor", ix(json!("c"), &[json!("j"), json!("g")])]),
            ),
        );
        body["filter"] = op("==", json!(["k", 3]));
        referenced(body, json!("b"))
    };
    // `2 * shifted(q)`: the definition adds to a whole array an element whose
    // subscript is a reference to a scalar definition.
    let shifted = {
        let whole = faq(
            json!(["k", "g"]),
            json!({"k": {"from": "lev"}, "g": {"from": "sp"}}),
            ix(json!("c"), &[json!("k"), json!("g")]),
        );
        let one = ix(json!("c"), &[call("next", json!({"i": 1})), json!(1)]);
        let read = op("*", json!([2, call("shifted", json!({"c": "q"}))]));
        let mut doc = rate(ix(read, &[json!("k"), json!("s")]));
        let operators = &mut doc["models"]["M"]["operators"];
        operators["next"] = json!({"params": ["i"], "body": op("+", json!(["i", 1]))});
        operators["shifted"] = json!({"params": ["c"], "body": op("+", json!([whole, one]))});
        doc
    };
    // The definition names its axes in another order than the variable it
    // defines (esm-spec §4.3.4: aligned by name).
    let transposed = referenced(
        faq(
            json!(["g", "k"]),
            json!({"g": {"from": "sp"}, "k": {"from": "lev"}}),
            op(
                "*",
                json!(["factor", ix(json!("c"), &[json!("k"), json!("g")])]),
            ),
        ),
        json!("b"),
    );
    for (label, doc) in [
        ("a definition with its axes in another order", transposed),
        ("a subscript that is a reference", shifted),
        (
            "a repeated element, read at a literal",
            rate(op(
                "+",
                json!([own(), ix(repeated(), &[json!(2), json!(2)])]),
            )),
        ),
        (
            "a repeated element, read along the axes",
            rate(ix(repeated(), &[json!("k"), json!("s")])),
        ),
        (
            "a scan times a scalar state",
            referenced(scan(), json!("s")),
        ),
        (
            "a scan times an expression",
            referenced(scan(), op("*", json!([2, "s"]))),
        ),
        ("a contraction with one dense row", dense_row),
        ("a region per level in a region", nested),
        (
            "an axis of length 1 in an expression",
            rate(op("+", json!([own(), one_row]))),
        ),
    ] {
        let prog = program(&doc);
        for cap in [1, 3, 8] {
            let lanes = prog
                .lanes(LaneKind::Columns { sets: vec![] }, cap)
                .unwrap_or_else(|e| panic!("{label}, {cap} lanes: {e}"));
            println!("{label}, {cap} lanes");
            check(&prog, &lanes, false);
        }
    }
}

/// Levels of a column whose rates read arrays over the level (`kz`, `tab`),
/// a scalar (`gain`) and state-free observeds of them (`kf`, `tg`, `phase`):
/// at the lane's own level, at another the level decides (`6 - k`, `ord[k]`),
/// and in an observed of `time` (`wave`); `extra` is one more term of the
/// rate. `w`, `ord` and `b` are the same in every column.
fn levels(extra: Value, time: Value) -> Value {
    let r = json!({"k": {"from": "lev"}, "s": {"from": "sp"}});
    let at = |v: &str, subs: &[Value]| ix(json!(v), subs);
    let (k, s) = (json!("k"), json!("s"));
    let over = |expr: Value| faq(json!(["k"]), json!({"k": {"from": "lev"}}), expr);
    let array = |shape: Value| json!({"type": "parameter", "shape": shape, "default": 0.5});
    let q = at("q", &[k.clone(), s.clone()]);
    json!({
        "esm": "2.6.0",
        "metadata": {"name": "level_lanes", "authors": ["test"]},
        "index_sets": {"lev": {"kind": "interval", "size": LEV},
                       "sp": {"kind": "interval", "size": SP}},
        "models": {"M": {
            "operators": {"mix": {"params": ["r", "w", "k"], "body": faq(json!([]),
                json!({"m": {"from": "sp"}}),
                op("*", json!([at("r", &[k.clone(), json!("m")]), at("w", &[json!("m")])])))}},
            "variables": {
                "q": {"type": "unknown", "shape": ["lev", "sp"], "default": 1.0},
                "kz": array(json!(["lev"])),
                "tab": array(json!(["lev", "sp"])),
                "w": array(json!(["sp"])),
                "ord": {"type": "parameter", "shape": ["lev"], "default": [3, 1, 2, 5, 4]},
                "gain": {"type": "parameter", "default": 0.3},
                "offset": {"type": "parameter", "default": 1},
                "b": {"type": "parameter", "default": 0.7},
                "kf": {"type": "unknown", "shape": ["lev"]},
                "tg": {"type": "unknown", "shape": ["lev", "sp"]},
                "wave": {"type": "unknown", "shape": ["lev"]},
                "phase": {"type": "unknown"}
            },
            "equations": [
                {"lhs": "phase", "rhs": op("*", json!(["gain", 2]))},
                {"lhs": "kf", "rhs": over(op("*", json!(["gain", at("kz", std::slice::from_ref(&k))])))},
                {"lhs": "tg", "rhs": faq(json!(["k", "s"]), r.clone(),
                    op("+", json!(["phase", at("tab", &[k.clone(), s.clone()])])))},
                {"lhs": "wave", "rhs": over(op("*", json!([op("cos", json!([time])),
                    at("kz", std::slice::from_ref(&k))])))},
                {"lhs": {"op": "D", "args": ["q"], "wrt": "t"}, "rhs": faq(json!(["k", "s"]), r,
                    op("+", json!([
                        op("*", json!([op("-", json!([at("kf", std::slice::from_ref(&k))])), q])),
                        op("*", json!(["gain", "b", at("kz", &[op("-", json!([LEV + 1, "k"]))])])),
                        at("kz", &[at("ord", std::slice::from_ref(&k))]),
                        // This shared lookup needs the offset gathered for this lane.
                        at("ord", &[op("min", json!([LEV, op("+", json!(["k", "offset"]))]))]),
                        at("wave", std::slice::from_ref(&k)),
                        "phase",
                        extra
                    ])))}
            ]
        }}
    })
}

/// Lanes that each hold their own value of a scalar parameter, as a step
/// length bound for each of them: one gather serves every value, and each lane
/// has the bits of the whole program at its value. The parameter vectors of
/// the lanes' calls hold NaN for it, which nothing reads.
pub fn check_lanes_with_own_scalars() {
    // A constant time exercises the separate time-independent rewrite,
    // where phase must inherit lane dependence from gain.
    for time in [json!("t"), json!(0.0)] {
        check_held_scalars(time);
    }
}

fn check_held_scalars(time: Value) {
    let names = ["M.kz", "M.tab", "M.w", "M.ord"].map(String::from).to_vec();
    let options = ProblemOptions {
        compiler: Some(Compiler::Native),
        runtime_array_parameters: earthsci_ast::RuntimeArrayParameters::named(names),
        ..Default::default()
    };
    let tab = ix(json!("tg"), &[json!("k"), json!("s")]);
    let prog = rhs_program(&esm_problem(&levels(tab, time), (0.0, 1.0), options).expect("builds"))
        .expect("program");
    let kind = || LaneKind::Cells {
        sets: vec!["lev".into(), "sp".into()],
    };
    let cells = LEV * SP;
    let slot = |name: &str| {
        (prog.forcing_slots().iter())
            .position(|s| s.name == name)
            .expect("a slot")
    };
    let base = prog.default_forcing();
    let at = |e: usize| [(e % LEV + 1) as i32, (e / LEV + 1) as i32];
    let all: Vec<i32> = (0..cells).flat_map(at).collect();
    for (inputs, scalars) in [
        (vec![], vec!["M.gain", "M.offset", "M.gain"]),
        (vec!["M.kz", "M.tab"], vec!["M.offset", "M.gain", "M.gain"]),
        (vec!["M.kz", "M.tab", "M.offset"], vec!["M.gain"]),
    ] {
        let own = |names: &[&str]| names.iter().map(|n| n.to_string()).collect::<Vec<_>>();
        let (inputs, scalars) = (own(&inputs), own(&scalars));
        // The columns differ in the arrays that are gathered for each lane.
        let columns: Vec<_> = (0..if inputs.is_empty() { 1 } else { 2 })
            .map(|c| {
                let set = (base
                    .replace(slot("M.kz"), values(LEV, c + 20).into())
                    .expect("kz"))
                .replace(slot("M.tab"), values(cells, c + 40).into())
                .expect("tab");
                (set, values(cells, c))
            })
            .collect();
        let vector = |gain: f64, offset: f64| {
            let named = [
                ("M.gain".to_string(), gain),
                ("M.offset".to_string(), offset),
            ];
            (prog.parameter_vector(&named.into_iter().collect())).expect("parameters")
        };
        let held = |name: &str| scalars.iter().any(|s| s == name);
        let shared_offset = if held("M.offset") { f64::NAN } else { 2.0 };
        let shared = vector(f64::NAN, shared_offset);
        let build = |cap: usize| {
            (prog.lanes_with_scalars(kind(), cap, &inputs, &scalars)).expect("the lanes")
        };
        let table = build(cells);
        let tables: Vec<_> = (columns.iter())
            .map(|(set, _)| {
                let mut one = table.lane_inputs();
                (table.gather_lane_inputs(&mut one, &shared, 0.0, set, &all, cells))
                    .expect("gathers");
                one
            })
            .collect();
        for cap in [1, 4, 32] {
            let lanes = build(cap);
            let held_blocks: Vec<_> = (lanes.layout().aux.iter())
                .map(|b| (b.name.clone(), b.offset))
                .collect();
            let mut distinct = scalars.clone();
            let mut seen = std::collections::HashSet::new();
            distinct.retain(|name| seen.insert(name.clone()));
            assert!(held_blocks.iter().map(|b| &b.0).eq(&distinct));
            let mut ws = lanes.new_workspace();
            let order: Vec<usize> = (0..2 * cells).map(|i| (i * 7) % (2 * cells)).collect();
            for lot in order.chunks(cap) {
                let mut gathered = lanes.lane_inputs();
                let (mut u, mut du) = (vec![0.7; cap], vec![f64::NAN; cap]);
                let mut aux = vec![0.5; cap * held_blocks.len()];
                let (mut coordinates, mut ts, mut want) = (Vec::new(), Vec::new(), Vec::new());
                for (l, &x) in lot.iter().enumerate() {
                    let (c, e) = (x / cells % columns.len(), x % cells);
                    let (set, state) = &columns[c];
                    let (gain, t) = (0.1 + 0.3 * x as f64, 0.25 * (x % 5) as f64);
                    let offset = if held("M.offset") {
                        (x % 4) as f64
                    } else {
                        2.0
                    };
                    let mut whole = vec![f64::NAN; cells];
                    let (p, mut own) = (vector(gain, offset), prog.new_workspace());
                    (prog.eval_into(state, &[], &p, t, set, &mut whole, &mut own))
                        .expect("the whole program");
                    want.push(whole[e]);
                    (lanes.copy_lane_inputs(&mut gathered, l, &tables[c], e)).expect("copies");
                    u[l] = state[e];
                    for (name, block) in &held_blocks {
                        aux[block * cap + l] = if name == "M.gain" { gain } else { offset };
                    }
                    coordinates.extend(at(e));
                    ts.push(t);
                }
                (lanes.eval_gathered_times_into(
                    &u,
                    &aux,
                    &gathered,
                    &shared,
                    &ts,
                    &coordinates,
                    lot.len(),
                    &mut du,
                    &mut ws,
                ))
                .expect("the lanes");
                for (l, want) in want.iter().enumerate() {
                    let got = du[l];
                    assert!(want.is_finite() && *want != 0.0);
                    assert_eq!(
                        got.to_bits(),
                        want.to_bits(),
                        "{cap} lanes: {got:e}, {want:e}"
                    );
                }
            }
        }
    }
    let refused = |inputs: &[&str], scalars: &[&str]| {
        let own = |names: &[&str]| names.iter().map(|n| n.to_string()).collect::<Vec<_>>();
        (prog.lanes_with_scalars(kind(), 2, &own(inputs), &own(scalars)))
            .expect_err("a name it cannot hold")
            .to_string()
    };
    let error = refused(&[], &["M.kz"]);
    assert!(
        error.contains("`M.kz` is not a scalar parameter"),
        "{error}"
    );
    let error = refused(&["M.gain"], &["M.gain"]);
    assert!(error.contains("`M.gain` is named both"), "{error}");
}

/// Lanes of columns that differ in their arrays and scalars, in one call at
/// their own times, against each column alone, bit for bit.
pub fn check_lanes_of_many_columns() {
    let build = |extra: Value| {
        let names = ["M.kz", "M.tab", "M.w", "M.ord"].map(String::from).to_vec();
        let options = ProblemOptions {
            compiler: Some(Compiler::Native),
            runtime_array_parameters: earthsci_ast::RuntimeArrayParameters::named(names),
            ..Default::default()
        };
        rhs_program(&esm_problem(&levels(extra, json!("t")), (0.0, 1.0), options).expect("builds"))
            .expect("program")
    };
    let picked = || {
        let q = ix(json!("q"), &[json!("k"), json!("s")]);
        op("ifelse", json!([op(">", json!([q, 1.5])), 1, 2]))
    };
    let mix = |r: &str| call("mix", json!({"r": r, "w": "w", "k": "k"}));
    // The whole of the other axis in an operator's body, and an element of it
    // that a state picks.
    let rows = op(
        "+",
        json!([
            mix("tg"),
            mix("tab"),
            ix(json!("tab"), &[json!("k"), picked()])
        ]),
    );
    let pointwise = build(ix(json!("tg"), &[json!("k"), json!("s")]));
    let with_rows = build(rows);
    let own = ["M.kz", "M.tab", "M.gain", "M.offset"].map(String::from);
    let level = || LaneKind::Columns {
        sets: vec!["lev".into()],
    };
    let cell = || LaneKind::Cells {
        sets: vec!["lev".into(), "sp".into()],
    };
    let n_columns = 3;
    for (prog, kind, per_cell, reads_w) in [
        (&with_rows, level(), SP, true),
        (&pointwise, level(), SP, false),
        (&pointwise, cell(), 1, false),
    ] {
        // Each column's parameters, forcing set, state and right-hand side.
        let base = prog.default_forcing();
        let slot = |name: &str| {
            (prog.forcing_slots().iter())
                .position(|s| s.name == name)
                .expect("a slot")
        };
        let times = [0.5, 0.75, 1.25];
        let columns: Vec<_> = (0..n_columns)
            .map(|c| {
                let params = [
                    ("M.gain".to_string(), 0.2 + c as f64),
                    ("M.offset".to_string(), 1.0 + c as f64),
                ]
                .into_iter()
                .collect();
                let p = prog.parameter_vector(&params).expect("parameters");
                let set = (base
                    .replace(slot("M.kz"), values(LEV, c + 20).into())
                    .expect("kz"))
                .replace(slot("M.tab"), values(LEV * SP, c + 40).into())
                .expect("tab");
                let u = values(LEV * SP, c);
                let mut du = vec![f64::NAN; u.len()];
                prog.eval_into(
                    &u,
                    &[],
                    &p,
                    times[c],
                    &set,
                    &mut du,
                    &mut prog.new_workspace(),
                )
                .expect("the column alone");
                (p, set, u, du)
            })
            .collect();
        let cells = LEV * SP / per_cell;
        // The table of every column's cells, from a program of its own size.
        let table = prog
            .lanes_with_inputs(kind.clone(), cells, &own)
            .expect("table");
        let coordinates = |e: usize| match per_cell {
            1 => vec![(e % LEV + 1) as i32, (e / LEV + 1) as i32],
            _ => vec![e as i32 + 1],
        };
        let all: Vec<i32> = (0..cells).flat_map(coordinates).collect();
        let tables: Vec<_> = columns
            .iter()
            .map(|(p, set, ..)| {
                let mut inputs = table.lane_inputs();
                table
                    .gather_lane_inputs(&mut inputs, p, 0.0, set, &all, cells)
                    .expect("gathers");
                inputs
            })
            .collect();
        for cap in [1, 4, 32] {
            let lanes = prog
                .lanes_with_inputs(kind.clone(), cap, &own)
                .expect("lanes");
            assert_eq!(lanes.n_lane_inputs(), table.n_lane_inputs());
            let mut ws = lanes.new_workspace();
            // Lanes of all columns in turn, their levels out of order.
            let order: Vec<(usize, usize)> = (0..cells * n_columns)
                .map(|i| (i % n_columns, (i * 7 + i / n_columns) % cells))
                .collect();
            for lot in order.chunks(cap) {
                let mut inputs = lanes.lane_inputs();
                let (mut u, mut du) = (vec![0.7; cap * per_cell], vec![f64::NAN; cap * per_cell]);
                let (mut at, mut ts) = (Vec::new(), Vec::new());
                for (l, &(c, e)) in lot.iter().enumerate() {
                    lanes
                        .copy_lane_inputs(&mut inputs, l, &tables[c], e)
                        .expect("copies");
                    at.extend(coordinates(e));
                    ts.push(times[c]);
                    for s in 0..per_cell {
                        u[s * cap + l] = columns[c].2[s * cells + e];
                    }
                }
                // Only `b` is read from these parameters.
                let p = &columns[2].0;
                lanes
                    .eval_gathered_times_into(
                        &u,
                        &[],
                        &inputs,
                        p,
                        &ts,
                        &at,
                        lot.len(),
                        &mut du,
                        &mut ws,
                    )
                    .expect("the lanes");
                for (l, &(c, e)) in lot.iter().enumerate() {
                    for s in 0..per_cell {
                        let (got, want) = (du[s * cap + l], columns[c].3[s * cells + e]);
                        assert_eq!(
                            got.to_bits(),
                            want.to_bits(),
                            "column {c}, element {}, {cap} lanes: {got:e}, alone {want:e}",
                            s * cells + e
                        );
                    }
                }
            }
        }
        // One column's lanes that share its arrays: the same values.
        let shared = prog.lanes(kind.clone(), cells).expect("lanes");
        let (p, set, u, want) = &columns[0];
        let mut du = vec![f64::NAN; u.len()];
        (shared.eval_into(
            u,
            &[],
            p,
            times[0],
            set,
            &all,
            cells,
            &mut du,
            &mut shared.new_workspace(),
        ))
        .expect("the lanes of one column");
        assert_eq!(du, *want);
        // An array that is shared and read is one buffer for all columns: a
        // copy of it with the same values is refused as well.
        let lanes = prog
            .lanes_with_inputs(kind.clone(), 2, &own)
            .expect("lanes");
        let w = slot("M.w");
        for other in [vec![2.0; SP], set.buffer(w).to_vec()] {
            let other = set.replace(w, other.into()).expect("w");
            let mut theirs = table.lane_inputs();
            table
                .gather_lane_inputs(&mut theirs, p, 0.0, &other, &all, cells)
                .expect("gathers");
            let mut inputs = lanes.lane_inputs();
            lanes
                .copy_lane_inputs(&mut inputs, 0, &tables[0], 0)
                .expect("copies");
            match lanes.copy_lane_inputs(&mut inputs, 1, &theirs, 0) {
                Ok(()) => assert!(!reads_w),
                Err(e) => {
                    let e = e.to_string();
                    assert!(
                        reads_w && e.contains("name `M.w` in `lanes_with_inputs`"),
                        "{e}"
                    );
                }
            }
        }
        let less = prog.lanes_with_inputs(kind, 2, &own[..2]).expect("lanes");
        let error = less.copy_lane_inputs(&mut less.lane_inputs(), 0, &tables[0], 0);
        assert!(error.is_err(), "the rows of other names");
    }
    let unknown = pointwise.lanes_with_inputs(level(), 2, &["M.kf".to_string()]);
    let error = unknown.expect_err("an unknown").to_string();
    assert!(
        error.contains("neither a scalar parameter nor a forcing slot"),
        "{error}"
    );
    let prog = build(ix(json!("kz"), &[picked()]));
    let error = (prog
        .lanes_with_inputs(level(), 2, &own)
        .expect_err("a level a state picks"))
    .to_string();
    assert!(
        error.contains("reads `M.kz`, which differs between the lanes"),
        "{error}"
    );
    assert!(
        prog.lanes(level(), 2).is_ok(),
        "a shared array may be read there"
    );
}
