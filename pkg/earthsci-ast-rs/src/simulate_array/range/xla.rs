//! [`RhsProgram`](super::RhsProgram) under [`Compiler::Xla`](crate::Compiler::Xla):
//! the whole-domain right-hand side as one compiled XLA program, run through
//! PJRT (feature `xla`).
//!
//! The program is the tape lowered by `tape::xla_emit`, built from the same
//! compiled model and with the same discrete-forcing set as the `native`
//! program's tape, so the two read the same inputs in the same layout:
//!
//! * `u` is the compiled model's flat state vector (column-major per block)
//!   and `du` is written in the same layout;
//! * `p` is the program's positional parameter vector;
//! * `f` packs every forcing the program loads, in the program's layout
//!   (column-major when the program is stored axis-reversed, else row-major),
//!   from the call's [`ForcingSet`](crate::ForcingSet), the way the tape
//!   loads a slot (`load_forcing_slot`). It is packed and uploaded again only
//!   when the set's epoch moves.
//!
//! **Faults.** A compiled program has no channel to raise the tape's
//! fail-closed faults through, so the program returns, after `du`, the values
//! each such check reads (a computed-subscript gather's subscripts, a fault
//! scan's operands), and the host runs the tape's own check on them after the
//! call ([`RuntimeCheck`]). Each fault latches as the tape latches it
//! (`latch_ordered_fault`, at the element the tape's evaluation order reaches
//! first), so `RhsProgram::eval_into` returns the code and message the
//! `native` program returns. Both arms of a branch are evaluated and
//! selected, so a check inside one also returns whether the tape takes its
//! arm, and the host runs it only where it does. A check the emitter cannot
//! place (a recurrence sweep inside a branch) is still a refusal at build
//! time, never a silent `NaN`.
//!
//! A failure of the runtime itself (the execution, the result's size, the
//! copy back) is no fault of the model: it is returned as
//! [`RhsError::Runtime`](crate::RhsError::Runtime).
//!
//! The executable is shared by every workspace (`PjRtLoadedExecutable` is
//! `Send + Sync`); a workspace holds only its host buffers.

use super::super::ArrayCompiled;
use super::super::eval::{latch_gather_fault, latch_ordered_fault, latched_fault_rule};
use super::super::tape::xla_emit::{self, CheckLatch, RuntimeCheck};
use super::super::tape::{ForcingRef, forcing_len, load_forcing_slot};
use super::model::ProgramModel;
use crate::compile_error::CompileError;
use crate::problem::Compiler;
use crate::simulate::SimulateError;
use std::collections::HashSet;
use std::sync::OnceLock;
use xla::PjRtBuffer;

/// A program the emitter produced, before its forcing loads are resolved to
/// the program's slots.
pub(super) struct Emitted {
    rhs: xla_emit::EmittedRhs,
    checks: Vec<RuntimeCheck>,
}

/// The compiled XLA right-hand side of one program.
pub(super) struct XlaRhs {
    exe: xla::PjRtLoadedExecutable,
    n_states: usize,
    params_len: usize,
    /// Per forcing the program loads: its reference, its offset in `f` and
    /// the forcing slot it reads; then `f`'s length, and whether each forcing
    /// goes in column-major (the program is stored axis-reversed, so the
    /// slot's own column-major buffer is copied as it is). `None` for a
    /// program without `f`.
    forcing: Option<(Vec<(ForcingRef, usize, usize)>, usize, bool)>,
    checks: Vec<RuntimeCheck>,
    out_len: usize,
    /// The state blocks the program reads and writes ([`xla_emit::SubsetIo`]).
    io: xla_emit::SubsetIo,
    /// Length of the `du` part of the output (the written blocks).
    du_len: usize,
    /// Tape instructions the executable lowered: what a fragment built
    /// again ([`Self::fragment`]) is checked against.
    n_instrs: usize,
    /// The document as an emission fragment, built the first time a caller
    /// asks ([`Self::fragment`]): it holds a second copy of the tape and its
    /// constant tables, which a program that is only evaluated never needs.
    fragment: OnceLock<Result<xla_emit::XlaFragment, xla_emit::XlaEmitError>>,
}

impl XlaRhs {
    /// The `(offset, length)` blocks of the state the program reads.
    pub(super) fn inputs(&self) -> &[(usize, usize)] {
        &self.io.inputs
    }

    /// The document as an emission fragment over `model` — the compiled
    /// model this program was lowered from — writing `du` block `name` at
    /// `du_at(name)` of a `du` of `du_len` values. Built on the first call,
    /// from the same tape build the executable was: a fragment that lowers a
    /// different number of instructions, or takes a different `p`, is
    /// refused rather than returned.
    pub(super) fn fragment(
        &self,
        model: &ProgramModel,
        du_at: impl Fn(&str) -> Option<usize>,
        du_len: usize,
    ) -> Result<&xla_emit::XlaFragment, SimulateError> {
        let built = self.fragment.get_or_init(|| {
            let _precision = model.precision.enter();
            let shell = model.shell(
                model.var_shapes.clone(),
                model.rhs_rules.clone(),
                model.observed_rules.clone(),
                HashSet::new(),
            );
            let discrete: HashSet<String> = model.forcing_decls.keys().cloned().collect();
            let fragment = xla_emit::XlaFragment::build(&shell, &discrete, true)?;
            if fragment.n_instrs() != self.n_instrs || fragment.params_len() != self.params_len {
                return Err(xla_emit::XlaEmitError::new(
                    "<program>",
                    format!(
                        "the fragment built again lowers {} instructions over {} parameters, \
                         the program {} over {}",
                        fragment.n_instrs(),
                        fragment.params_len(),
                        self.n_instrs,
                        self.params_len
                    ),
                ));
            }
            Ok(fragment.with_du_layout(du_at, du_len))
        });
        built
            .as_ref()
            .map_err(|e| refused(e.rule.clone(), e.reason.clone()))
    }
}

/// A workspace's buffers for [`XlaRhs::eval`].
///
/// Inputs are handed to the program as owned device buffers
/// (`execute_b`), never as literals: the `xla` crate's literal `execute`
/// releases the device buffer it makes for each input without freeing it,
/// which leaked `u`, `p` and `f` on every call. `p` and `f` keep their
/// buffers across calls until their contents change.
#[derive(Default)]
pub(super) struct XlaWs {
    f: Vec<f64>,
    /// `f` on the device, and the forcing-set epoch it was packed for
    /// (`None`: not yet packed).
    f_dev: Option<(PjRtBuffer, u64)>,
    p: Vec<f64>,
    p_buf: Option<PjRtBuffer>,
    t_buf: Option<(u64, PjRtBuffer)>,
    out: Vec<f64>,
}

fn refused(rule: String, reason: String) -> SimulateError {
    SimulateError::Compile(CompileError::CompilerRefusedRule {
        compiler: Compiler::Xla.as_str(),
        kind: "rule",
        rule,
        tier: "continuous",
        reason,
    })
}

fn unavailable(details: String) -> SimulateError {
    SimulateError::CompilerUnavailable {
        compiler: Compiler::Xla.as_str(),
        details,
    }
}

/// Lower `compiled`'s right-hand side, with the tape's discrete-forcing set
/// `discrete`. Must run before `compiled` is consumed.
pub(super) fn emit(
    compiled: &ArrayCompiled,
    discrete: &HashSet<String>,
) -> Result<Emitted, SimulateError> {
    let (rhs, checks) =
        xla_emit::emit_rhs_checked(compiled, discrete).map_err(|e| refused(e.rule, e.reason))?;
    Ok(Emitted { rhs, checks })
}

impl XlaRhs {
    /// Compile `emitted`, resolving each forcing it loads to the slot of
    /// `slots` with its name, at the shape the program was built against.
    pub(super) fn compile(
        mut emitted: Emitted,
        slots: &[crate::ForcingSlot],
    ) -> Result<XlaRhs, SimulateError> {
        let forcing =
            match emitted.rhs.take_forcing() {
                None => None,
                Some(feed) => {
                    let mut layout = Vec::with_capacity(feed.layout().len());
                    for (fr, off) in feed.layout() {
                        let k = slots.iter().position(|s| s.name == fr.name).ok_or_else(|| {
                        refused(
                            "<program>".into(),
                            format!(
                                "the program reads forcing `{}`, which no forcing slot serves",
                                fr.name
                            ),
                        )
                    })?;
                        if slots[k].shape[..] != fr.shape[..] {
                            return Err(refused(
                                "<program>".into(),
                                format!(
                                    "the program reads forcing `{}` as {:?}, its slot is {:?}",
                                    fr.name,
                                    &fr.shape[..],
                                    slots[k].shape
                                ),
                            ));
                        }
                        layout.push((fr.clone(), *off, k));
                    }
                    Some((layout, feed.len(), feed.col_major()))
                }
            };
        let client = crate::xla_runtime::client().map_err(unavailable)?;
        let exe = client
            .compile(emitted.rhs.computation())
            .map_err(|e| unavailable(format!("XLA compilation failed: {e}")))?;
        let n_states = emitted.rhs.n_states();
        let io = emitted
            .rhs
            .io()
            .cloned()
            .ok_or_else(|| unavailable("the program was not emitted in subset form".into()))?;
        let du_len: usize = io.outputs.iter().map(|&(_, n)| n).sum();
        let out_len = du_len + emitted.checks.iter().map(RuntimeCheck::len).sum::<usize>();
        Ok(XlaRhs {
            exe,
            n_states,
            params_len: emitted.rhs.params_len(),
            forcing,
            checks: emitted.checks,
            out_len,
            io,
            du_len,
            n_instrs: emitted.rhs.n_instrs(),
            fragment: OnceLock::new(),
        })
    }

    /// Run the program: `dy = f(state, p, t)` reading the forcing set `set`.
    /// A fault the checks find is latched as the tape latches it; `Err` is a
    /// failure of the runtime, with what failed. With `keep_unwritten`, the
    /// rows of `dy` the program never writes are left as they are
    /// ([`super::RhsWorkspace::set_keep_unwritten`]).
    #[allow(clippy::too_many_arguments)]
    pub(super) fn eval(
        &self,
        state: &[f64],
        p: &[f64],
        t: f64,
        set: &crate::ForcingSet,
        ws: &mut XlaWs,
        dy: &mut [f64],
        keep_unwritten: bool,
    ) -> Result<(), String> {
        debug_assert_eq!(state.len(), self.n_states);
        debug_assert!(p.len() <= self.params_len, "`eval_into` checks `p`");
        let client = crate::xla_runtime::client()?;
        let upload = |what: &str, v: &[f64], dims: &[usize]| {
            client
                .buffer_from_host_buffer(v, dims, None)
                .map_err(|e| format!("upload of {what} failed: {e}"))
        };
        // Bitwise, as for `t`: `+0.0 == -0.0` and `NaN != NaN` under `==`,
        // so a change of sign of a zero would keep the stale buffer.
        let same = |a: &f64, b: &f64| a.to_bits() == b.to_bits();
        let p_same = ws.p_buf.is_some()
            && ws.p.len() == self.params_len
            && ws.p[..p.len()].iter().zip(p).all(|(a, b)| same(a, b))
            && ws.p[p.len()..].iter().all(|x| same(x, &0.0));
        if !p_same {
            ws.p.clear();
            ws.p.extend_from_slice(p);
            ws.p.resize(self.params_len, 0.0);
            ws.p_buf = Some(upload("p", &ws.p, &[self.params_len])?);
        }
        if ws.t_buf.as_ref().map(|(bits, _)| *bits) != Some(t.to_bits()) {
            ws.t_buf = Some((t.to_bits(), upload("t", &[t], &[])?));
        }
        let u_bufs = self
            .io
            .inputs
            .iter()
            .map(|&(off, n)| upload("u", &state[off..off + n], &[n]))
            .collect::<Result<Vec<_>, _>>()?;
        if let Some((layout, len, col_major)) = &self.forcing {
            let epoch = set.epoch();
            if ws.f_dev.as_ref().is_none_or(|(_, e)| *e != epoch) {
                let bufs = set.bufs();
                ws.f.clear();
                ws.f.resize(*len, 0.0);
                for (fr, off, k) in layout {
                    let n = forcing_len(fr);
                    load_forcing_slot(fr, &bufs[*k], *col_major, &mut ws.f[*off..*off + n]);
                }
                ws.f_dev = Some((upload("f", &ws.f, &[*len])?, epoch));
            }
        }
        let mut args: Vec<&PjRtBuffer> = vec![
            ws.p_buf.as_ref().expect("uploaded above"),
            &ws.t_buf.as_ref().expect("uploaded above").1,
        ];
        if self.forcing.is_some() {
            args.push(&ws.f_dev.as_ref().expect("packed above").0);
        }
        args.extend(u_bufs.iter());
        let out = self
            .exe
            .execute_b(&args)
            .map_err(|e| format!("execute failed: {e}"))?;
        let buf = out
            .first()
            .and_then(|replica| replica.first())
            .ok_or_else(|| "execute returned no buffer".to_string())?;
        let returned = buf
            .on_device_shape()
            .and_then(|s| xla::ArrayShape::try_from(&s))
            .map_err(|e| format!("result shape: {e}"))?
            .element_count();
        if returned != self.out_len {
            return Err(format!(
                "the compiled program returned {returned} elements, expected {}",
                self.out_len
            ));
        }
        ws.out.resize(self.out_len, 0.0);
        buf.copy_raw_to_host_sync(&mut ws.out, 0)
            .map_err(|e| format!("copy back failed: {e}"))?;
        let mut at = 0;
        let mut next = 0;
        for &(off, n) in &self.io.outputs {
            if !keep_unwritten {
                dy[next..off].fill(0.0);
            }
            dy[off..off + n].copy_from_slice(&ws.out[at..at + n]);
            at += n;
            next = off + n;
        }
        if !keep_unwritten {
            dy[next..].fill(0.0);
        }
        debug_assert_eq!(at, self.du_len);
        // Every check, in the program's order, latched as the tape latches
        // its faults: across rules the first latched stays, within a rule the
        // smaller evaluation-order key wins.
        for check in &self.checks {
            let n = check.len();
            match check.latch_of(&ws.out[at..at + n], latched_fault_rule) {
                None => {}
                Some(CheckLatch::Ordered((rule, key, msg))) => {
                    latch_ordered_fault(rule, &key, || msg)
                }
                Some(CheckLatch::Plain(msg)) => latch_gather_fault(msg),
                Some(CheckLatch::Runtime(msg)) => return Err(msg),
            }
            at += n;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::super::{RhsProgram, rhs_program, rhs_program_compiled};
    use crate::{Compiler, ProblemOptions};
    use serde_json::{Value, json};
    use std::collections::HashMap;

    /// Cells of `x`: longer than the emitter's 32-element reduction chunk.
    const N: usize = 75;

    fn available() -> bool {
        if std::env::var_os("XLA_EXTENSION_DIR").is_none() {
            eprintln!("SKIP: XLA_EXTENSION_DIR is unset");
            return false;
        }
        true
    }

    /// `x` decays, `s` integrates the sum of `x` over its `N` cells, `q`
    /// grows at `1/g`, and `z` is held still by a literal `D(z) = 0`: the
    /// program reads only `x`, and writes `x`, `s` and `q`. The names sort
    /// scalars first, so the program's state layout is the model's own and
    /// `state_reads` is known.
    fn doc() -> Value {
        let ai = json!({"op": "index", "args": ["x", "i"]});
        let d = |x: Value| json!({"op": "D", "args": [x], "wrt": "t"});
        let over_i = |lhs: Value, rhs: Value| {
            json!({
                "lhs": {"op": "faq", "args": [], "output_idx": ["i"],
                        "ranges": {"i": {"from": "i"}}, "expr": lhs},
                "rhs": {"op": "faq", "args": [], "output_idx": ["i"],
                        "ranges": {"i": {"from": "i"}}, "expr": rhs}
            })
        };
        json!({
            "esm": "2.6.0",
            "metadata": {"name": "xla subset form"},
            "index_sets": {"i": {"kind": "interval", "size": N}},
            "models": {"M": {
                "variables": {
                    "x": {"type": "unknown", "shape": ["i"], "default": 1.0},
                    "z": {"type": "unknown", "shape": ["i"], "default": 1.0},
                    "s": {"type": "unknown", "default": 0.0},
                    "q": {"type": "unknown", "default": 0.0},
                    "g": {"type": "parameter", "default": 1.0}
                },
                "equations": [
                    over_i(d(ai.clone()), json!({"op": "-", "args": [ai.clone()]})),
                    over_i(d(json!({"op": "index", "args": ["z", "i"]})), json!(0.0)),
                    {"lhs": d(json!("s")), "rhs": {"op": "faq", "args": [], "output_idx": [],
                        "reduce": "+", "ranges": {"i": {"from": "i"}}, "expr": ai}},
                    {"lhs": d(json!("q")), "rhs": {"op": "/", "args": [1.0, "g"]}}
                ]
            }}
        })
    }

    /// The `native` program and the `xla` one cut from the same problem.
    fn programs() -> (RhsProgram, RhsProgram) {
        let prob = crate::esm_problem(
            crate::ProblemInput::Json(&doc()),
            (0.0, 1.0),
            ProblemOptions {
                compiler: Some(Compiler::Native),
                ..Default::default()
            },
        )
        .expect("problem");
        let native = rhs_program(&prob).expect("native program");
        let xla = rhs_program_compiled(&prob, Compiler::Xla).expect("xla program");
        (native, xla)
    }

    fn block(prog: &RhsProgram, name: &str) -> (usize, usize) {
        let b = prog
            .state_layout()
            .iter()
            .find(|b| b.name == name)
            .unwrap_or_else(|| panic!("no state {name}"));
        (b.flat_offset, b.shape.iter().product::<usize>().max(1))
    }

    /// A state whose `x` cells span several magnitudes, so a regrouped sum
    /// of them rounds differently from a left fold.
    fn state(prog: &RhsProgram) -> Vec<f64> {
        let (mut u, _) = prog.default_state();
        let (off, n) = block(prog, "M.x");
        for k in 0..n {
            u[off + k] = 1.0 / (k as f64 + 1.0) + 1e6 * ((k % 7) as f64);
        }
        u
    }

    fn eval(
        prog: &RhsProgram,
        ws: &mut super::super::RhsWorkspace,
        u: &[f64],
        p: &[f64],
    ) -> Vec<f64> {
        let mut du = vec![f64::NAN; u.len()];
        prog.eval_into(u, &[], p, 0.0, &prog.default_forcing(), &mut du, ws)
            .expect("eval");
        du
    }

    /// The program reads only `x`'s block and leaves `z`, written only as a
    /// literal `+0.0`, out of its output: `state_reads` names `x` alone, the
    /// emitted outputs skip `z`, and `z`'s rows of `du` are zeroed by the
    /// host, or left as they were under `set_keep_unwritten`.
    #[test]
    fn subset_form_moves_only_the_blocks_it_reads_and_writes() {
        if !available() {
            return;
        }
        let (native, xla) = programs();
        let x = block(&xla, "M.x");
        let z = block(&xla, "M.z");
        assert_eq!(xla.state_reads(), Some(vec![x]));
        assert_eq!(native.state_reads(), Some(vec![x]));
        let io = &xla.inner.xla.as_ref().expect("an xla program").io;
        assert_eq!(io.inputs, vec![x]);
        assert!(io.outputs.contains(&x));
        assert!(!io.outputs.contains(&z), "D(z) = 0 is not an output");
        assert_eq!(io.outputs.len(), 3, "x, s and q are written");

        let u = state(&xla);
        let p = xla.parameter_vector(&HashMap::new()).unwrap();
        let want = eval(&native, &mut native.new_workspace(), &u, &p);
        let mut ws = xla.new_workspace();
        let got = eval(&xla, &mut ws, &u, &p);
        assert!(got[z.0..z.0 + z.1].iter().all(|v| v.to_bits() == 0));
        ws.set_keep_unwritten(true);
        let kept = eval(&xla, &mut ws, &u, &p);
        assert!(kept[z.0..z.0 + z.1].iter().all(|v| v.is_nan()));
        for (k, (g, w)) in got.iter().zip(&want).enumerate() {
            let in_z = (z.0..z.0 + z.1).contains(&k);
            assert!(in_z || kept[k].to_bits() == g.to_bits(), "du[{k}]");
            // The sum over `x`'s 75 cells is folded in chunks of at most 32,
            // which regroups its additions: equal within the reduction
            // tolerance class, not bitwise.
            let scale = want.iter().fold(0.0f64, |m, v| m.max(v.abs()));
            assert!(
                (g - w).abs() <= 1e-14 * scale + 1e-11 * w.abs(),
                "du[{k}]: xla {g} vs native {w}"
            );
        }
    }

    /// A parameter that changes only in the sign of a zero reaches the
    /// device: the cached parameter buffer is compared bitwise.
    #[test]
    fn a_parameter_changing_sign_of_zero_is_re_sent() {
        if !available() {
            return;
        }
        let (_, xla) = programs();
        let (q, _) = block(&xla, "M.q");
        let u = state(&xla);
        let mut p = xla.parameter_vector(&HashMap::new()).unwrap();
        let mut ws = xla.new_workspace();
        p.iter_mut().for_each(|x| *x = 0.0);
        assert_eq!(eval(&xla, &mut ws, &u, &p)[q], f64::INFINITY);
        p.iter_mut().for_each(|x| *x = -0.0);
        assert_eq!(eval(&xla, &mut ws, &u, &p)[q], f64::NEG_INFINITY);
    }

    /// A recurrence over a rank-2 frame, folding along `j` and free in `i`:
    /// `m[i, j]` is `j * x[i]` for the first `lag` cells and
    /// `0.5 * m[i, j - lag] + x[i]` after them. The lag is a parameter, so
    /// the self-read's subscript is a run-time value, and the body reads a
    /// state and a parameter from outside the sweep. `x` decays at
    /// `m[i, J] / 10`.
    fn sweep_doc() -> Value {
        let m_at = |j: Value| json!({"op": "index", "args": ["m", "i", j]});
        let xi = json!({"op": "index", "args": ["x", "i"]});
        json!({
            "esm": "2.6.0",
            "metadata": {"name": "xla recurrence sweep"},
            "index_sets": {
                "rows": {"kind": "interval", "size": 3},
                "cols": {"kind": "interval", "size": 7}
            },
            "models": {"M": {
                "variables": {
                    "x": {"type": "unknown", "shape": ["rows"], "default": 1.0},
                    "m": {"type": "unknown", "shape": ["rows", "cols"]},
                    "lag": {"type": "parameter", "default": 3.0}
                },
                "equations": [
                    {"lhs": "m", "rhs": {"op": "faq", "args": [], "output_idx": ["i", "j"],
                        "ranges": {"i": {"from": "rows"}, "j": {"from": "cols"}},
                        "expr": {"op": "ifelse", "args": [
                            {"op": "<=", "args": ["j", "lag"]},
                            {"op": "*", "args": ["j", xi.clone()]},
                            {"op": "+", "args": [
                                {"op": "*", "args": [0.5, m_at(json!({"op": "-", "args": ["j", "lag"]}))]},
                                xi.clone()]}
                        ]}}},
                    {"lhs": {"op": "faq", "args": [], "output_idx": ["i"],
                             "ranges": {"i": {"from": "rows"}},
                             "expr": {"op": "D", "args": [xi.clone()], "wrt": "t"}},
                     "rhs": {"op": "faq", "args": [], "output_idx": ["i"],
                             "ranges": {"i": {"from": "rows"}},
                             "expr": {"op": "*", "args": [-0.1, m_at(json!(7))]}}}
                ]
            }}
        })
    }

    fn sweep_problem(doc: &Value, compiler: Compiler) -> crate::EsmProblem {
        crate::esm_problem(
            crate::ProblemInput::Json(doc),
            (0.0, 1.0),
            ProblemOptions {
                compiler: Some(compiler),
                ..Default::default()
            },
        )
        .expect("problem")
    }

    /// A program's records name the backend that built the program the
    /// caller runs: an `xla` program cut from a `native` Problem reports the
    /// XLA lowering's passes, not the Problem's tape's, and both honour the
    /// Problem's switches.
    #[test]
    fn an_xla_program_reports_the_passes_of_the_xla_lowering() {
        if !available() {
            return;
        }
        let count = json!({
            "op": "faq", "args": [], "output_idx": [], "reduce": "+",
            "ranges": {"k": {"from": "rows"}},
            "expr": {"op": "ifelse", "args": [
                {"op": "<=", "args": [
                    {"op": "index", "args": [
                        {"op": "const", "args": [], "value": [1, 2, 3]}, "k"]},
                    {"op": "index", "args": ["x", "i"]}]},
                1, 0]}
        });
        let doc = json!({
            "esm": "2.0.0",
            "metadata": {"name": "indicator sum", "authors": ["test"]},
            "index_sets": {"rows": {"kind": "interval", "size": 3}},
            "models": {"M": {
                "variables": {"x": {"type": "unknown", "shape": ["rows"], "default": 1.0}},
                "equations": [{
                    "lhs": {"op": "faq", "args": [], "output_idx": ["i"],
                            "ranges": {"i": {"from": "rows"}},
                            "expr": {"op": "D", "args": [{"op": "index", "args": ["x", "i"]}], "wrt": "t"}},
                    "rhs": {"op": "faq", "args": [], "output_idx": ["i"],
                            "ranges": {"i": {"from": "rows"}},
                            "expr": count}
                }]
            }}
        });
        let off = crate::PassSwitches::new()
            .with("count_fold", false)
            .unwrap();
        let build = |doc: &Value, compiler, passes| {
            crate::esm_problem(
                crate::ProblemInput::Json(doc),
                (0.0, 1.0),
                ProblemOptions {
                    compiler: Some(compiler),
                    passes,
                    ..Default::default()
                },
            )
            .expect("problem")
        };
        let backend_of = |records: &[crate::PassRecord]| -> Vec<Option<&'static str>> {
            records
                .iter()
                .filter(|r| r.level == crate::PassLevel::Backend)
                .map(|r| r.backend)
                .collect()
        };
        let xla_names: Vec<&str> = crate::optimization_passes()
            .iter()
            .filter(|i| i.level == crate::PassLevel::Document || i.backends.contains(&"xla"))
            .map(|i| i.name)
            .collect();
        let check_count = |records: &[crate::PassRecord], on: bool| {
            let count = records.iter().find(|r| r.name == "count_fold").unwrap();
            assert_eq!(count.ran, on);
            if on {
                assert!(count.fired > 0, "{count:?}");
            } else {
                assert_eq!(count.fired, 0);
            }
        };
        let u = [0.5, 1.5, 3.5];
        let mut bits = Vec::new();
        for passes in [crate::PassSwitches::new(), off] {
            let on = passes.is_on("count_fold").unwrap();
            let prob = build(&doc, Compiler::Native, passes);
            let native = rhs_program(&prob).expect("native program");
            let xla = rhs_program_compiled(&prob, Compiler::Xla).expect("xla program");
            assert!(
                backend_of(native.passes())
                    .iter()
                    .all(|b| *b == Some("tape"))
            );
            assert!(backend_of(xla.passes()).iter().all(|b| *b == Some("xla")));
            let names: Vec<&str> = xla.passes().iter().map(|r| r.name).collect();
            assert_eq!(names, xla_names);
            check_count(native.passes(), on);
            check_count(xla.passes(), on);
            // A Problem built with `xla` reports the XLA lowering's records
            // (its programs come from `rhs_program_compiled` of a `native`
            // Problem, above).
            let xprob = build(&doc, Compiler::Xla, passes);
            let xrecords = xprob.compiler_report().passes();
            assert!(backend_of(xrecords).iter().all(|b| *b == Some("xla")));
            check_count(xrecords, on);
            let p = xla.parameter_vector(&HashMap::new()).unwrap();
            let du = try_eval(&xla, &u, &p).expect("xla");
            assert_eq!(du, [0.0, 1.0, 3.0]);
            bits.push(du.iter().map(|x| x.to_bits()).collect::<Vec<_>>());
        }
        assert_eq!(bits[0], bits[1], "count_fold off changes no bit");
    }

    fn sweep_programs(doc: &Value) -> (RhsProgram, RhsProgram) {
        let prob = sweep_problem(doc, Compiler::Native);
        let native = rhs_program(&prob).expect("native program");
        let xla = rhs_program_compiled(&prob, Compiler::Xla).expect("xla program");
        (native, xla)
    }

    fn try_eval(prog: &RhsProgram, u: &[f64], p: &[f64]) -> Result<Vec<f64>, crate::RhsError> {
        let mut du = vec![f64::NAN; u.len()];
        prog.eval_into(
            u,
            &[],
            p,
            0.0,
            &prog.default_forcing(),
            &mut du,
            &mut prog.new_workspace(),
        )?;
        Ok(du)
    }

    /// The sweep is one `while` loop over the frame's cells in the tape's
    /// order, each cell reading only cells already published: the same
    /// values as the `native` program's, at several lags and states.
    #[test]
    fn a_recurrence_sweep_agrees_with_native() {
        if !available() {
            return;
        }
        let (native, xla) = sweep_programs(&sweep_doc());
        let (off, n) = block(&xla, "M.x");
        let mut u = xla.default_state().0;
        for k in 0..n {
            u[off + k] = 1.0 / (k as f64 + 3.0) - 0.2 * k as f64;
        }
        for lag in [1.0, 2.0, 3.0, 6.0, 7.0, 2.4] {
            let p = xla
                .parameter_vector(&HashMap::from([("M.lag".to_string(), lag)]))
                .unwrap();
            let want = try_eval(&native, &u, &p).expect("native");
            let got = try_eval(&xla, &u, &p).expect("xla");
            for (k, (g, w)) in got.iter().zip(&want).enumerate() {
                // `0.5 * m + x` may be contracted to one fused multiply-add
                // on a CPU that has one.
                assert!(
                    (g - w).abs() <= 4.0 * f64::EPSILON * w.abs(),
                    "lag {lag}, du[{k}]: xla {g} vs native {w}"
                );
            }
        }
    }

    /// A self-read of a cell the sweep has not published fails closed with
    /// the tape's own fault, where the read is live: at lag 0 (and 0.4,
    /// which rounds to it) the first cell after the guard reads itself.
    #[test]
    fn a_recurrence_sweep_fails_closed_as_native_does() {
        if !available() {
            return;
        }
        let (native, xla) = sweep_programs(&sweep_doc());
        let u = xla.default_state().0;
        for lag in [0.0, 0.4, -1.0] {
            let p = xla
                .parameter_vector(&HashMap::from([("M.lag".to_string(), lag)]))
                .unwrap();
            let want = try_eval(&native, &u, &p).expect_err("native faults");
            let got = try_eval(&xla, &u, &p).expect_err("xla faults");
            assert_eq!(got.to_string(), want.to_string(), "lag {lag}");
            assert!(
                matches!(&got, crate::RhsError::Fault { code, .. } if code.contains("RECUR_UNAVAILABLE")),
                "lag {lag}: {got:?}"
            );
        }
        // The guard covers every cell a faulting read would run in: no fault.
        let p = xla
            .parameter_vector(&HashMap::from([("M.lag".to_string(), 7.0)]))
            .unwrap();
        try_eval(&xla, &u, &p).expect("every cell under the guard");
    }

    // Each sweep starts at 1 and adds the supplied sample at all seven cells.
    fn sampled_sweep_doc(sample: Value) -> Value {
        let mut doc = sweep_doc();
        let equations = &mut doc["models"]["M"]["equations"];
        equations[0]["rhs"]["expr"] = json!({"op": "+", "args": [
            {"op": "ifelse", "args": [
                {"op": "==", "args": ["j", 1]},
                1,
                {"op": "index", "args": ["m", "i", {"op": "-", "args": ["j", 1]}]}
            ]},
            sample
        ]});
        equations[1]["rhs"]["expr"] = json!({"op": "index", "args": ["m", "i", 7]});
        doc
    }

    #[test]
    fn a_recurrence_sweep_reads_a_cell_independent_sample() {
        if !available() {
            return;
        }
        let mut doc = sampled_sweep_doc(json!({"op": "index", "args": ["x", "station"]}));
        doc["models"]["M"]["variables"]["station"] = json!({"type": "parameter", "default": 2.0});
        let prob = sweep_problem(&doc, Compiler::Native);
        let interpreter = rhs_program(&sweep_problem(&doc, Compiler::Interpreter)).unwrap();
        let xla = rhs_program_compiled(&prob, Compiler::Xla).unwrap();
        let u = [1.0, 2.0, 4.0];
        for (station, expected) in [(2.0, 15.0), (4.0, 1.0)] {
            let params = HashMap::from([("M.station".to_string(), station)]);
            let p = xla.parameter_vector(&params).unwrap();
            let p_ref = interpreter.parameter_vector(&params).unwrap();
            assert_eq!(try_eval(&interpreter, &u, &p_ref).unwrap(), [expected; 3]);
            assert_eq!(try_eval(&xla, &u, &p).unwrap(), [expected; 3]);
        }
    }

    #[test]
    fn a_recurrence_sweep_reads_the_zero_ghost_of_an_empty_observed() {
        if !available() {
            return;
        }
        let mut doc = sampled_sweep_doc(json!({"op": "index", "args": ["empty", "j"]}));
        doc["index_sets"]["none"] = json!({"kind": "interval", "size": 0});
        let model = &mut doc["models"]["M"];
        model["variables"]["empty"] = json!({"type": "unknown", "shape": ["none"]});
        model["equations"].as_array_mut().unwrap().insert(
            0,
            json!({"lhs": "empty", "rhs": {"op": "faq", "args": [], "output_idx": ["q"],
                "ranges": {"q": {"from": "none"}},
                "expr": {"op": "index", "args": ["x", "q"]}}}),
        );
        let (native, xla) = sweep_programs(&doc);
        let u = xla.default_state().0;
        let p = xla.parameter_vector(&HashMap::new()).unwrap();
        assert_eq!(try_eval(&native, &u, &p).unwrap(), [1.0; 3]);
        assert_eq!(try_eval(&xla, &u, &p).unwrap(), [1.0; 3]);
    }

    #[test]
    fn a_recurrence_sweep_device_fault_matches_the_host_check() {
        use crate::{FragmentArgs, StateBinding};
        use xla::{ElementType, Literal, PrimitiveType, XlaBuilder};

        if !available() {
            return;
        }
        let (_, xla) = sweep_programs(&sweep_doc());
        let fragment = xla.xla_fragment().unwrap();
        let b = XlaBuilder::new("sweep_fault");
        let u = xla.default_state().0;
        let slots = [b.c1(&u).unwrap(), b.c1::<f64>(&[]).unwrap()];
        let p = b
            .parameter(0, ElementType::F64, &[fragment.params_len() as i64], "p")
            .unwrap();
        let out = fragment
            .emit(
                &b,
                &StateBinding::program(xla.layout(), 0, 1),
                FragmentArgs {
                    slots: &slots,
                    p,
                    t: b.c0(0.0f64).unwrap(),
                    forcing: None,
                },
            )
            .unwrap();
        assert_eq!(out.checks.len(), 1);
        let check = &out.checks[0];
        let fault = check.fault().expect("device sweep check").unwrap();
        assert_eq!(fault.primitive_type().unwrap(), PrimitiveType::Pred);
        assert_eq!(fault.rank().unwrap(), 0);
        let root = fault
            .convert(PrimitiveType::F64)
            .and_then(|f| f.reshape(&[1]))
            .and_then(|f| f.concat_in_dim(&check.values, 0))
            .unwrap();
        let comp = b.build(&root).unwrap();
        let client = crate::xla_runtime::client().unwrap();
        let exe = client.compile(&comp).unwrap();
        for (lag, faulted) in [(1.0, false), (7.0, false), (0.0, true), (-1.0, true)] {
            let p = xla
                .parameter_vector(&HashMap::from([("M.lag".to_string(), lag)]))
                .unwrap();
            let out = exe.execute(&[Literal::vec1(&p)]).unwrap();
            let mut values = vec![0.0f64; 1 + check.len()];
            out[0][0].copy_raw_to_host_sync(&mut values, 0).unwrap();
            assert_eq!(values[0] != 0.0, faulted, "lag {lag}");
            assert_eq!(
                check.first_fault(&values[1..]).is_some(),
                faulted,
                "lag {lag}"
            );
        }
    }
}
