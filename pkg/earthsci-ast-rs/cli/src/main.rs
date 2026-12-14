//! The `esm` command-line tool.
//!
//! The command line is defined in `args.rs` and dispatched by `esm_impl.rs`;
//! each subcommand family has its own module, and the time integrators
//! `esm simulate` can run on are behind the [`backend::Backend`] trait in
//! `backend.rs`.

mod analyze_cmd;
mod args;
mod backend;
mod conformance;
mod data_sources;
mod esm_impl;
#[cfg(feature = "integrator")]
mod inline_integrator;
mod input;
mod inspect;
mod plan_run;
mod simulate;
#[cfg(feature = "integrator")]
mod stream_output;
#[cfg(any(feature = "diffsol", feature = "integrator"))]
mod test_cmd;

fn main() -> std::process::ExitCode {
    esm_impl::main()
}
