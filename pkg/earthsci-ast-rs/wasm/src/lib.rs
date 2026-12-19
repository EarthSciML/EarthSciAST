//! The EarthSciAST WebAssembly API for the browser.

extern crate earthsci_ast;

#[cfg(feature = "integrator")]
mod integrator;
#[cfg(feature = "integrator")]
pub use integrator::{IntegratorPlan, integrator_version};
