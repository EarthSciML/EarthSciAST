//! What the Rust binding makes of a document, for the seeded differential
//! tests (`scripts/difftest/README.md`).
//!
//! Each stdin line is a JSON object with the `path` of a document, the `model`
//! whose inline tests to run, and whether to `evaluate` them. Each stdout line
//! holds the structural `findings`, the `saved` form, the `values` of the
//! assertions as binary64 bits, and `<stage>_error` for a stage that refused the document.

use std::fmt::Display;
use std::io::{self, BufRead, Write};

use earthsci_ast::{
    Compiler, InlineTestOptions, flatten, load_path, run_inline_tests_with_options,
    to_json_compact, validate,
};
use serde_json::{Map, Value, json};

#[derive(Default)]
struct Answer {
    fields: Map<String, Value>,
}

impl Answer {
    fn stage<T, E: Display>(
        &mut self,
        name: &str,
        run: impl FnOnce() -> Result<T, E>,
    ) -> Option<T> {
        run()
            .map_err(|e| {
                self.fields
                    .insert(format!("{name}_error"), e.to_string().into())
            })
            .ok()
    }

    fn outcome(&mut self, request: &Value) {
        let path = request["path"].as_str().unwrap_or_default();
        let Some(file) = self.stage("load", || load_path(path)) else {
            return;
        };
        let result = self.stage("validate", || Ok::<_, String>(validate(&file)));
        let findings = result.into_iter().flat_map(|r| r.structural_errors);
        let findings: Vec<Value> = findings
            .map(|e| json!({"code": e.code, "path": e.path, "details": e.details}))
            .collect();
        self.fields.insert("findings".into(), findings.into());
        self.stage("flatten", || flatten(&file));
        let saved = self.stage("save", || to_json_compact(&file));
        let saved = saved.and_then(|text| serde_json::from_str(&text).ok());
        self.fields
            .insert("saved".into(), saved.unwrap_or(Value::Null));
        if request["evaluate"] == true {
            let options = InlineTestOptions {
                model_name: request["model"].as_str().map(str::to_owned),
                compiler: Some(Compiler::Native),
                ..Default::default()
            };
            let rows = self.stage("evaluate", || {
                Ok::<_, String>(run_inline_tests_with_options(&file, &options))
            });
            let values: Map<String, Value> = rows
                .into_iter()
                .flatten()
                .map(|r| {
                    let value = match r.actual {
                        Some(v) => json!({"bits": v.to_bits().to_string()}),
                        None => json!({"error": r.message}),
                    };
                    (format!("{}/{}", r.test_id, r.assertion_idx), value)
                })
                .collect();
            self.fields.insert("values".into(), values.into());
        }
    }
}

fn main() -> io::Result<()> {
    let mut output = io::stdout().lock();
    for line in io::stdin().lock().lines() {
        let request: Value = serde_json::from_str(&line?)?;
        let mut answer = Answer::default();
        answer.outcome(&request);
        writeln!(output, "{}", Value::Object(answer.fields))?;
        output.flush()?;
    }
    Ok(())
}
