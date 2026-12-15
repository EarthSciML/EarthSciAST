//! `esm analyze`: run the inline analyses (esm-spec §6.7) of every named
//! document on EarthSciIntegrator and write their results as one JSON array
//! (esm-spec Appendix A).

use std::path::PathBuf;

/// `esm analyze FILE... [--model NAME] [--analysis ID] [-o PATH]`.
pub(crate) fn run_analyze(
    files: Vec<PathBuf>,
    model: Option<String>,
    analysis: Option<String>,
    output: Option<PathBuf>,
) -> Result<(), Box<dyn std::error::Error>> {
    #[cfg(not(feature = "integrator"))]
    {
        let _ = (files, model, analysis, output);
        Err(crate::plan_run::needs_integrator("esm analyze"))
    }
    #[cfg(feature = "integrator")]
    {
        imp::run(files, model, analysis, output)
    }
}

#[cfg(feature = "integrator")]
mod imp {
    use crate::data_sources::cache_root;
    use crate::esm_impl::{fail, fail_silent};
    use earthsci_ast::{AnalysisReport, InlineAnalysisOptions, SolveOptions};
    use std::path::{Path, PathBuf};

    pub(super) fn run(
        files: Vec<PathBuf>,
        model: Option<String>,
        analysis: Option<String>,
        output: Option<PathBuf>,
    ) -> Result<(), Box<dyn std::error::Error>> {
        let mut reports: Vec<AnalysisReport> = Vec::new();
        let mut failed = false;
        for path in &files {
            match analyze(path, &model, &analysis) {
                Ok(r) => reports.extend(r),
                Err(e) => {
                    eprintln!("{}: {e}", path.display());
                    failed = true;
                }
            }
        }
        for r in &reports {
            if let AnalysisReport::Error(e) = r {
                eprintln!("{}/{}: {}", e.component, e.analysis, e.error);
                failed = true;
            }
        }
        if reports.is_empty() && (model.is_some() || analysis.is_some()) && !failed {
            return Err(fail("no analysis matches --model / --analysis"));
        }
        let json = serde_json::to_string_pretty(&reports).map_err(|e| fail(e.to_string()))?;
        match &output {
            Some(p) => {
                std::fs::write(p, json + "\n").map_err(|e| fail(format!("{}: {e}", p.display())))?
            }
            None => println!("{json}"),
        }
        if failed {
            return Err(fail_silent());
        }
        Ok(())
    }

    /// The analyses of the document at `path`, each run on EarthSciIntegrator.
    fn analyze(
        path: &Path,
        model: &Option<String>,
        analysis: &Option<String>,
    ) -> Result<Vec<AnalysisReport>, String> {
        let file = earthsci_ast::load_path(path).map_err(|e| format!("load failed: {e}"))?;
        // The document's own `data_sources`, bound as `esm test` binds them.
        let bound = earthsci_ast::bind_data_sources(file, &cache_root(), |mp| {
            earthsci_ast::load_path_with_options(path, mp)
        })
        .map_err(|e| e.0)?;
        let solver = bound.file.solver.as_ref();
        let opts = InlineAnalysisOptions {
            model_name: model.clone(),
            analysis: analysis.clone(),
            // Analyses have no tolerances of their own: the document's
            // `solver` block (esm-spec §2.2.2), else the planner's defaults.
            solve: SolveOptions {
                reltol: solver.and_then(|s| s.reltol),
                abstol: solver.and_then(|s| s.abstol),
                ..Default::default()
            },
            base_dir: path.parent().map(Path::to_path_buf),
            providers: bound.providers,
            ..Default::default()
        };
        let solve = crate::inline_integrator::external_solve(path)?;
        Ok(earthsci_ast::run_inline_analyses(
            &bound.file,
            &*solve,
            &opts,
        ))
    }
}
