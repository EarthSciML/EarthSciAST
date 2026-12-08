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
//!   loads a slot (`load_forcing_slot`). It is packed again only when the
//!   set's epoch moves.
//!
//! **Faults.** A compiled program has no channel to raise the tape's
//! fail-closed faults through, so the program returns, after `du`, the values
//! each such check reads (a computed-subscript gather's subscripts, a fault
//! scan's operands), and the host runs the tape's own check on them after the
//! call ([`RuntimeCheck`]). A fault latches as the tape's would, and
//! `RhsProgram::eval_into` returns it. A check the emitter cannot place (one
//! inside a branch) is still a refusal at build time, never a silent `NaN`.
//!
//! The executable is shared by every workspace (`PjRtLoadedExecutable` is
//! `Send + Sync`); a workspace holds only its host buffers.

use super::super::tape::xla_emit::{self, RuntimeCheck};
use super::super::tape::{ForcingRef, load_forcing_slot};
use super::super::ArrayCompiled;
use crate::compile_error::CompileError;
use crate::problem::Compiler;
use crate::simulate::SimulateError;
use std::collections::HashSet;
use xla::PjRtBuffer;

/// A program the emitter produced, before its forcing loads are resolved to
/// the program's slots.
pub(super) struct Emitted {
    rhs: xla_emit::EmittedRhs,
    checks: Vec<RuntimeCheck>,
    fragment: xla_emit::XlaFragment,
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
    /// The fragment the executable was wrapped around, for a caller that
    /// emits this document into a larger computation.
    fragment: xla_emit::XlaFragment,
}

impl XlaRhs {
    /// The `(offset, length)` blocks of the state the program reads.
    pub(super) fn inputs(&self) -> &[(usize, usize)] {
        &self.io.inputs
    }

    /// The document as an emission fragment.
    pub(super) fn fragment(&self) -> &xla_emit::XlaFragment {
        &self.fragment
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
    /// The forcing-set epoch `f` was packed for (`None`: not yet packed).
    epoch: Option<u64>,
    f_buf: Option<PjRtBuffer>,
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
    let (rhs, checks, fragment) =
        xla_emit::emit_rhs_checked(compiled, discrete).map_err(|e| refused(e.rule, e.reason))?;
    Ok(Emitted {
        rhs,
        checks,
        fragment,
    })
}

impl XlaRhs {
    /// Compile `emitted`, resolving each forcing it loads to the slot of
    /// `slots` with its name, at the shape the program was built against.
    pub(super) fn compile(
        mut emitted: Emitted,
        slots: &[crate::ForcingSlot],
    ) -> Result<XlaRhs, SimulateError> {
        let forcing = match emitted.rhs.take_forcing() {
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
            fragment: emitted.fragment,
        })
    }

    /// Run the program: `dy = f(state, p, t)` reading the forcing set `set`.
    /// A run-time failure or a fault the checks find is returned as the
    /// message to latch.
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
        let (bufs, epoch) = (set.bufs(), set.epoch());
        debug_assert_eq!(state.len(), self.n_states);
        if p.len() > self.params_len {
            return Err(format!(
                "the program takes {} parameters, the call passes {}",
                self.params_len,
                p.len()
            ));
        }
        let client = self.exe.client();
        let host = |data: &[f64], dims: &[usize]| {
            client
                .buffer_from_host_buffer(data, dims, None)
                .map_err(|e| format!("XLA host-to-device copy failed: {e}"))
        };
        let p_same = ws.p_buf.is_some()
            && ws.p.len() == self.params_len
            && ws.p[..p.len()] == *p
            && ws.p[p.len()..].iter().all(|&x| x == 0.0);
        if !p_same {
            ws.p.clear();
            ws.p.extend_from_slice(p);
            ws.p.resize(self.params_len, 0.0);
            ws.p_buf = Some(host(&ws.p, &[self.params_len])?);
        }
        if ws.t_buf.as_ref().map(|(bits, _)| *bits) != Some(t.to_bits()) {
            ws.t_buf = Some((t.to_bits(), host(&[t], &[])?));
        }
        let u_bufs = self
            .io
            .inputs
            .iter()
            .map(|&(off, n)| host(&state[off..off + n], &[n]))
            .collect::<Result<Vec<_>, _>>()?;
        if let Some((layout, len, col_major)) = &self.forcing {
            if ws.epoch != Some(epoch) || ws.f.len() != *len || ws.f_buf.is_none() {
                ws.f.clear();
                ws.f.resize(*len, 0.0);
                for (fr, off, k) in layout {
                    let n = if fr.shape.is_empty() {
                        1
                    } else {
                        fr.shape.iter().product()
                    };
                    load_forcing_slot(fr, &bufs[*k], *col_major, &mut ws.f[*off..*off + n]);
                }
                ws.epoch = Some(epoch);
                ws.f_buf = Some(host(&ws.f, &[*len])?);
            }
        }
        let mut args: Vec<&PjRtBuffer> = vec![
            ws.p_buf.as_ref().expect("p buffer"),
            &ws.t_buf.as_ref().expect("t buffer").1,
        ];
        if self.forcing.is_some() {
            args.push(ws.f_buf.as_ref().expect("f buffer"));
        }
        args.extend(u_bufs.iter());
        let t_exec = std::time::Instant::now();
        let result = self
            .exe
            .execute_b(&args)
            .map_err(|e| format!("XLA execute failed: {e}"))?;
        let buf = result
            .first()
            .and_then(|replica| replica.first())
            .ok_or_else(|| "XLA execute returned no buffer".to_string())?;
        let returned = buf
            .on_device_shape()
            .and_then(|s| xla::ArrayShape::try_from(&s))
            .map_err(|e| format!("XLA result shape: {e}"))?
            .element_count();
        if returned != self.out_len {
            return Err(format!(
                "the compiled program returned {returned} elements, expected {}",
                self.out_len
            ));
        }
        ws.out.resize(self.out_len, 0.0);
        buf.copy_raw_to_host_sync(&mut ws.out, 0)
            .map_err(|e| format!("XLA copy back failed: {e}"))?;
        prof::add(state.len(), t_exec.elapsed().as_secs_f64());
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
        for check in &self.checks {
            let n = check.len();
            if let Some(msg) = check.first_fault(&ws.out[at..at + n]) {
                return Err(format!("{} (rule {})", msg, check.rule()));
            }
            at += n;
        }
        Ok(())
    }
}

/// Opt-in (`ESI_PROFILE`) totals of the time spent in `execute_b` plus the
/// copy back, by program size, printed at exit.
mod prof {
    use std::collections::BTreeMap;
    use std::sync::{Mutex, OnceLock};
    type Table = Mutex<BTreeMap<usize, (u64, f64)>>;
    fn table() -> Option<&'static Table> {
        static T: OnceLock<Option<Table>> = OnceLock::new();
        T.get_or_init(|| {
            std::env::var_os("ESI_PROFILE").map(|_| {
                extern "C" fn dump() {
                    if let Some(t) = table() {
                        let t = t.lock().unwrap();
                        let total: f64 = t.values().map(|v| v.1).sum();
                        eprintln!("XLA_PROFILE: {total:.3} s in execute + copy back");
                        for (n, (c, s)) in t.iter() {
                            eprintln!("  n_states {n:9} {c:7} calls {s:9.3} s {:8.3} ms/call", 1e3 * s / *c as f64);
                        }
                    }
                }
                unsafe extern "C" {
                    fn atexit(f: extern "C" fn()) -> i32;
                }
                unsafe { atexit(dump) };
                Mutex::new(BTreeMap::new())
            })
        })
        .as_ref()
    }
    pub(super) fn add(n: usize, secs: f64) {
        if let Some(t) = table() {
            let mut t = t.lock().unwrap();
            let e = t.entry(n).or_insert((0, 0.0));
            e.0 += 1;
            e.1 += secs;
        }
    }
}
