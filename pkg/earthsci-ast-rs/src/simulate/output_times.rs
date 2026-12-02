//! The output times of a run integrated under a fixed macro step, shared by
//! the `esm` tool's EarthSciIntegrator backend (`cli/`) and the browser build
//! (`wasm/`), which both run an EarthSciIntegrator plan and report its states
//! at every macro-step boundary.

/// The most output times [`fixed_step_output_times`] gives. Every output time
/// stores the whole state vector, so a run asking for more is refused rather
/// than left to exhaust memory (or, for a step far smaller than the span,
/// never finish listing them).
pub const MAX_FIXED_STEP_OUTPUT_TIMES: u64 = 1_000_000;

/// Output at every macro-step boundary under a fixed step `dt` (seconds), and
/// at the end of the run otherwise (`dt` is `None`), as `esm run` does. Under
/// a fixed step an output time must fall on a boundary (EarthSciIntegrator
/// spec/run-config.md §8 rule 9), so these always do: `t0 + k dt` for
/// `k = 1, 2, ...`, with the last one, within rounding of the end, replaced
/// by the end itself. The start is not listed; the integrator reports it.
///
/// Refuses a `dt` that is not finite and positive, a span that is not finite,
/// and a run of more than [`MAX_FIXED_STEP_OUTPUT_TIMES`] steps.
pub fn fixed_step_output_times(
    dt: Option<f64>,
    tspan: (f64, f64),
) -> Result<Option<Vec<f64>>, String> {
    let Some(dt) = dt else {
        return Ok(None);
    };
    if !(dt.is_finite() && dt > 0.0) {
        return Err(format!(
            "step.dt must be a finite, positive number of seconds, not {dt}"
        ));
    }
    let (t0, t1) = tspan;
    if !(t0.is_finite() && t1.is_finite()) {
        return Err(format!("the run's time span [{t0}, {t1}] is not finite"));
    }
    // Every boundary within this of the end is the end.
    let end = t1 - 100.0 * f64::EPSILON * t1.abs().max(1.0);
    let steps = ((end - t0) / dt).ceil().max(1.0);
    if steps > MAX_FIXED_STEP_OUTPUT_TIMES as f64 {
        return Err(format!(
            "step.dt = {dt} s over [{t0}, {t1}] is {steps} macro steps, more than the \
             {MAX_FIXED_STEP_OUTPUT_TIMES} output times a run reports"
        ));
    }
    let mut t = Vec::with_capacity(steps as usize);
    let mut k = 1u64;
    loop {
        let tk = t0 + k as f64 * dt;
        // The count above bounds the loop; the guard keeps rounding in that
        // count from ever making it unbounded.
        if tk >= end || k > MAX_FIXED_STEP_OUTPUT_TIMES {
            t.push(t1);
            break;
        }
        t.push(tk);
        k += 1;
    }
    Ok(Some(t))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn boundaries_then_end() {
        assert_eq!(
            fixed_step_output_times(Some(1.0), (0.0, 3.0)).unwrap(),
            Some(vec![1.0, 2.0, 3.0])
        );
        // A last step shorter than dt ends on the end.
        assert_eq!(
            fixed_step_output_times(Some(2.0), (0.0, 3.0)).unwrap(),
            Some(vec![2.0, 3.0])
        );
        assert_eq!(fixed_step_output_times(None, (0.0, 3.0)).unwrap(), None);
    }

    #[test]
    fn refuses_a_step_that_is_not_finite_and_positive() {
        for dt in [0.0, -1.0, f64::NAN, f64::INFINITY] {
            let e = fixed_step_output_times(Some(dt), (0.0, 3600.0)).unwrap_err();
            assert!(e.contains("step.dt"), "{dt}: {e}");
        }
    }

    #[test]
    fn refuses_a_span_that_is_not_finite() {
        assert!(fixed_step_output_times(Some(1.0), (0.0, f64::NAN)).is_err());
        assert!(fixed_step_output_times(Some(1.0), (0.0, f64::INFINITY)).is_err());
    }

    #[test]
    fn caps_the_number_of_output_times() {
        let e = fixed_step_output_times(Some(1e-9), (0.0, 3600.0)).unwrap_err();
        assert!(e.contains("more than"), "{e}");
        let n = MAX_FIXED_STEP_OUTPUT_TIMES as f64;
        assert_eq!(
            fixed_step_output_times(Some(1.0), (0.0, n))
                .unwrap()
                .unwrap()
                .len() as u64,
            MAX_FIXED_STEP_OUTPUT_TIMES
        );
    }
}
