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
//! * `f` packs every forcing the program loads, row-major, from the call's
//!   [`ForcingSet`](crate::ForcingSet), the way the tape loads a slot
//!   (`load_forcing_slot`). It is packed and uploaded again only when the
//!   set's epoch moves.
//!
//! **Faults.** A compiled program has no channel to raise the tape's
//! fail-closed faults through, so the program returns, after `du`, the values
//! each such check reads (a computed-subscript gather's subscripts, a fault
//! scan's operands), and the host runs the tape's own check on them after the
//! call ([`RuntimeCheck`]). Each fault latches as the tape latches it
//! (`latch_ordered_fault`, at the element the tape's evaluation order reaches
//! first), so `RhsProgram::eval_into` returns the code and message the
//! `native` program returns. A check the emitter cannot place (one inside a
//! branch) is still a refusal at build time, never a silent `NaN`.
//!
//! A failure of the runtime itself (the execution, the result's size, the
//! copy back) is no fault of the model: it is returned as
//! [`RhsError::Runtime`](crate::RhsError::Runtime).
//!
//! The executable is shared by every workspace (`PjRtLoadedExecutable` is
//! `Send + Sync`); a workspace holds only its host buffers.

use super::super::ArrayCompiled;
use super::super::eval::latch_ordered_fault;
use super::super::tape::xla_emit::{self, RuntimeCheck};
use super::super::tape::{ForcingRef, forcing_len, load_forcing_slot};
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
}

/// The compiled XLA right-hand side of one program.
pub(super) struct XlaRhs {
    exe: xla::PjRtLoadedExecutable,
    n_states: usize,
    params_len: usize,
    /// Per forcing the program loads: its reference, its offset in `f` and
    /// the forcing slot it reads. `None` for a program without `f`.
    forcing: Option<(Vec<(ForcingRef, usize, usize)>, usize)>,
    checks: Vec<RuntimeCheck>,
    out_len: usize,
}

/// A workspace's buffers for [`XlaRhs::eval`].
#[derive(Default)]
pub(super) struct XlaWs {
    f: Vec<f64>,
    /// `f` on the device, and the forcing-set epoch it was packed for
    /// (`None`: not yet packed).
    f_dev: Option<(PjRtBuffer, u64)>,
    p: Vec<f64>,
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
                    Some((layout, feed.len()))
                }
            };
        let client = crate::xla_runtime::client().map_err(unavailable)?;
        let exe = client
            .compile(emitted.rhs.computation())
            .map_err(|e| unavailable(format!("XLA compilation failed: {e}")))?;
        let n_states = emitted.rhs.n_states();
        let out_len = n_states + emitted.checks.iter().map(RuntimeCheck::len).sum::<usize>();
        Ok(XlaRhs {
            exe,
            n_states,
            params_len: emitted.rhs.params_len(),
            forcing,
            checks: emitted.checks,
            out_len,
        })
    }

    /// Run the program: `dy = f(state, p, t)` reading the forcing set `set`.
    /// A fault the checks find is latched as the tape latches it; `Err` is a
    /// failure of the runtime, with what failed.
    pub(super) fn eval(
        &self,
        state: &[f64],
        p: &[f64],
        t: f64,
        set: &crate::ForcingSet,
        ws: &mut XlaWs,
        dy: &mut [f64],
    ) -> Result<(), String> {
        debug_assert_eq!(state.len(), self.n_states);
        debug_assert!(p.len() <= self.params_len, "`eval_into` checks `p`");
        let client = crate::xla_runtime::client()?;
        let upload = |what: &str, v: &[f64], dims: &[usize]| {
            client
                .buffer_from_host_buffer(v, dims, None)
                .map_err(|e| format!("upload of {what} failed: {e}"))
        };
        ws.p.clear();
        ws.p.extend_from_slice(p);
        ws.p.resize(self.params_len, 0.0);
        let u = upload("u", state, &[self.n_states])?;
        let pb = upload("p", &ws.p, &[self.params_len])?;
        let tb = upload("t", &[t], &[])?;
        let out = match &self.forcing {
            None => self.exe.execute_b(&[&u, &pb, &tb]),
            Some((layout, len)) => {
                let epoch = set.epoch();
                if ws.f_dev.as_ref().is_none_or(|(_, e)| *e != epoch) {
                    let bufs = set.bufs();
                    ws.f.clear();
                    ws.f.resize(*len, 0.0);
                    for (fr, off, k) in layout {
                        let n = forcing_len(fr);
                        load_forcing_slot(fr, &bufs[*k], false, &mut ws.f[*off..*off + n]);
                    }
                    ws.f_dev = Some((upload("f", &ws.f, &[*len])?, epoch));
                }
                let (f, _) = ws.f_dev.as_ref().expect("packed above");
                self.exe.execute_b(&[&u, &pb, &tb, f])
            }
        }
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
        dy.copy_from_slice(&ws.out[..self.n_states]);
        // Every check, in the program's order, latched as the tape latches
        // its faults: across rules the first latched stays, within a rule the
        // smaller evaluation-order key wins.
        let mut at = self.n_states;
        for check in &self.checks {
            let n = check.len();
            if let Some((rule, key, msg)) = check.first_fault(&ws.out[at..at + n]) {
                latch_ordered_fault(rule, &key, || msg);
            }
            at += n;
        }
        Ok(())
    }
}
