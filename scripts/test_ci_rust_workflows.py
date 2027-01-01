"""Test the Rust CI workflow definitions with Cargo, Git, and PyYAML installed.

python3 scripts/test_ci_rust_workflows.py
"""

from __future__ import annotations

import hashlib
import json
import os
import subprocess
import tempfile
import unittest
from pathlib import Path

import yaml

ROOT = Path(__file__).resolve().parents[1]
WORKFLOWS = ROOT / ".github" / "workflows"


def job_steps(workflow, job):
    return yaml.safe_load((WORKFLOWS / f"{workflow}.yml").read_text())["jobs"][job]["steps"]


class RustWorkflows(unittest.TestCase):
    def test_narrative_shares_ast_lockfile(self):
        narrative = ROOT / "pkg/earthsci-narrative"
        workspace = subprocess.check_output(
            ["cargo", "locate-project", "--workspace", "--manifest-path", narrative / "Cargo.toml"]
        )
        self.assertEqual(
            Path(json.loads(workspace)["root"]), ROOT / "pkg/earthsci-ast-rs/Cargo.toml"
        )
        self.assertFalse((narrative / "Cargo.lock").exists())

    def step(self, steps, name):
        matches = [step for step in steps if step.get("name") == name]
        self.assertEqual(len(matches), 1, name)
        return matches[0]

    def test_narrative_builds_keep_unoptimized_profiles(self):
        docs = self.step(job_steps("docs", "bundle"), "Build narrative pages")["run"]
        tests = self.step(
            job_steps("conformance-testing", "rust-tests"), "Run narrative crate tests"
        )["run"]
        self.assertIn("--config 'profile.dev.package.\"*\".opt-level=0'", docs)
        self.assertIn("--config 'profile.dev.package.earthsci-ast.opt-level=0'", docs)
        self.assertIn("--config 'profile.test.package.earthsci-ast.opt-level=0'", tests)

    def test_compiler_cache_save_requires_successful_build(self):
        save_tests = "Save Rust compiler cache"
        cases = (
            ("conformance-testing", "rust-tests", "Run Rust tests", save_tests),
            (
                "conformance-testing",
                "rust-tests",
                "Build Rust conformance binaries",
                "Save Rust adapter compiler cache",
            ),
            ("xla-backends", "rust-xla", "Run Rust tests (lib + integration)", save_tests),
        )
        for workflow, job, build_name, save_name in cases:
            with self.subTest(job=job, save=save_name):
                steps = job_steps(workflow, job)
                build = self.step(steps, build_name)
                save = self.step(steps, save_name)
                self.assertLess(steps.index(build), steps.index(save))
                self.assertIn("id", build)
                self.assertIn(f"steps.{build['id']}.outcome == 'success'", save["if"])

    def test_rust_compiler_cache_preservation_and_scaling_isolation(self):
        job = yaml.safe_load((WORKFLOWS / "conformance-testing.yml").read_text())["jobs"][
            "rust-tests"
        ]
        matrix = job["strategy"]["matrix"]
        self.assertEqual(
            [row["rust"] for row in matrix["include"] if row.get("scaling")], ["1.89.0"]
        )
        steps = job["steps"]
        restore = self.step(steps, "Restore Rust compiler cache")
        preserve = self.step(steps, "Preserve restored Rust compiler entries")
        check = self.step(steps, "Check default Rust library and CLI features")
        self.assertEqual(restore["if"], "matrix.rust == 'stable' || matrix.scaling")
        self.assertLess(steps.index(restore), steps.index(preserve))
        self.assertLess(steps.index(preserve), steps.index(check))

        # Only a miss on a push to main can publish a new snapshot.
        cache = f"steps.{restore['id']}"
        self.assertEqual(
            preserve["if"],
            f"{cache}.outcome == 'success' && ({cache}.outputs.hit == 'true' || "
            "github.event_name != 'push' || github.ref != 'refs/heads/main')",
        )
        self.assertEqual(preserve["run"], 'echo "SCCACHE_LOCAL_RW_MODE=READ_ONLY" >> "$GITHUB_ENV"')

        scaling = self.step(steps, "Build Rust scaling adapter")["env"]
        self.assertEqual(scaling["SCCACHE_SERVER_PORT"], "4227")
        self.assertEqual(scaling["SCCACHE_LOCAL_RW_MODE"], "READ_WRITE")
        self.assertEqual(scaling["SCCACHE_DIR"], "${{ runner.temp }}/earthsci-scaling-sccache")

    def test_xla_producers_reuse_test_binaries(self):
        workflow = yaml.safe_load((WORKFLOWS / "xla-backends.yml").read_text())
        job = workflow["jobs"]["rust-xla"]
        steps = job["steps"]
        build = self.step(steps, "Run Rust tests (lib + integration)")
        compiled = self.step(steps, "compiled_rhs tier — Rust compiled producer")
        agreement = self.step(steps, "compiler_agreement tier — xla")
        self.assertIn("--features conformance-adapters,xla --lib --tests", build["run"])
        self.assertLess(steps.index(build), steps.index(compiled))
        self.assertLess(steps.index(build), steps.index(agreement))
        self.assertEqual(
            job["env"]["ESM_RUST_CONFORMANCE_BIN_DIR"],
            "${{ github.workspace }}/pkg/earthsci-ast-rs/target/debug",
        )
        self.assertEqual(
            compiled["env"]["EARTHSCI_COMPILED_RHS_ADAPTER_RUST"],
            "'${{ env.ESM_RUST_CONFORMANCE_BIN_DIR }}/earthsci-compiled-rhs-adapter-rust'",
        )
        self.assertEqual(
            agreement["run"], "./scripts/test-conformance.sh --compiler-agreement-only xla"
        )

    def test_adapter_jobs_share_lockfile_keyed_cargo_downloads(self):
        standard = job_steps("conformance-testing", "rust-tests")
        formal = job_steps("formal", "lean")
        restores = []
        for steps, build_name in (
            (standard, "Build Rust conformance binaries"),
            (formal, "Build Rust differential adapter"),
        ):
            restore = self.step(steps, "Restore Rust adapter dependencies")
            build = self.step(steps, build_name)
            self.assertLess(steps.index(restore), steps.index(build))
            self.assertTrue(restore["uses"].startswith("actions/cache/restore@"))
            restores.append(restore)

        self.assertEqual(restores[0]["with"], restores[1]["with"])
        inputs = restores[0]["with"]
        self.assertEqual(
            inputs["path"].splitlines(), ["~/.cargo/registry/index", "~/.cargo/registry/cache"]
        )
        self.assertIn("hashFiles('pkg/earthsci-ast-rs/Cargo.lock')", inputs["key"])

        save = self.step(standard, "Save Rust adapter dependencies")
        build = self.step(standard, "Build Rust conformance binaries")
        self.assertLess(standard.index(build), standard.index(save))
        self.assertIn(f"steps.{build['id']}.outcome == 'success'", save["if"])
        self.assertEqual(save["with"]["path"], inputs["path"])
        self.assertEqual(
            save["with"]["key"], "${{ steps." + restores[0]["id"] + ".outputs.cache-primary-key }}"
        )

    def test_adapter_compiler_cache_refreshes_for_dev_opt0(self):
        standard = job_steps("conformance-testing", "rust-tests")
        formal = job_steps("formal", "lean")
        inputs = self.step(standard, "Restore Rust adapter compiler cache")["with"]
        self.assertEqual(inputs, self.step(formal, "Restore Rust compiler cache")["with"])
        self.assertEqual(inputs["profile"], "dev-opt0")
        for steps, build_name in (
            (standard, "Build Rust conformance binaries"),
            (formal, "Build Rust differential adapter"),
        ):
            command = self.step(steps, build_name)["run"]
            self.assertIn("--workspace", command)
            self.assertIn("--features earthsci-ast/conformance-adapters", command)
            self.assertIn("--config 'profile.dev.package.earthsci-ast.opt-level=0'", command)

        # Formal restores the key this leg saves.
        restore = self.step(standard, "Restore Rust adapter compiler cache")
        save = self.step(standard, "Save Rust adapter compiler cache")
        self.assertEqual(save["with"]["key"], f"${{{{ steps.{restore['id']}.outputs.key }}}}")
        self.assertIn("github.ref == 'refs/heads/main'", save["if"])

        # One job restores the adapters' cache and then the tests' into the same
        # directory: the first must be saved before the second replaces it, and
        # the action must clear what the first left.
        tests_restore = self.step(standard, "Restore Rust compiler cache")
        self.assertNotEqual(tests_restore["with"]["scope"], inputs["scope"])
        self.assertLess(standard.index(save), standard.index(tests_restore))
        action = WORKFLOWS.parent / "actions" / "rust-compiler-cache" / "action.yml"
        steps = yaml.safe_load(action.read_text())["runs"]["steps"]
        clear = next(step for step in steps if "--stop-server" in step.get("run", ""))
        cache = next(step for step in steps if step.get("id") == "cache")
        self.assertLess(steps.index(clear), steps.index(cache))
        self.assertIn('rm -rf "$RUNNER_TEMP/earthsci-sccache"', clear["run"])
        self.assertEqual(cache["with"]["path"], "${{ runner.temp }}/earthsci-sccache")

        key_step = next(step for step in steps if step.get("id") == "key")
        restore = next(step for step in steps if step.get("id") == "cache")
        self.assertEqual(key_step["env"]["PROFILE"], "${{ inputs.profile }}")
        self.assertEqual(restore["with"]["restore-keys"], "${{ steps.key.outputs.prefix }}")

        with tempfile.TemporaryDirectory() as directory:
            output = Path(directory) / "output"
            stubs = "rustc() { echo fake-rustc; }\ndate() { echo 2026-W51; }\n"
            subprocess.run(
                ["bash", "-e", "-c", stubs + key_step["run"]],
                env=dict(
                    os.environ,
                    RUNNER_OS="Linux",
                    RUNNER_ARCH="X64",
                    DEPS="lockhash",
                    SCOPE=inputs["scope"],
                    PROFILE=inputs["profile"],
                    GITHUB_OUTPUT=str(output),
                ),
                check=True,
            )
            outputs = dict(line.split("=", 1) for line in output.read_text().splitlines())

        rustc_id = hashlib.sha256(b"fake-rustc\n").hexdigest()
        self.assertEqual(outputs["prefix"], f"ast-sccache-v1-Linux-X64-adapters-{rustc_id}-")
        self.assertEqual(outputs["key"], outputs["prefix"] + "lockhash-dev-opt0-2026-W51")

    def test_rust_scaling_gate_enables_constructor_validation(self):
        steps = job_steps("conformance-testing", "rust-tests")
        build = self.step(steps, "Build Rust scaling adapter")
        scaling = self.step(steps, "Scaling tier (PR gates, PR sizes)")
        self.assertLess(
            steps.index(self.step(steps, "Save Rust compiler cache")), steps.index(build)
        )
        self.assertIn("--locked --release --features conformance-adapters", build["run"])
        self.assertEqual(build["env"]["RUSTFLAGS"], "-C llvm-args=-align-loops=64")
        self.assertIn("target/release/earthsci-scaling-adapter-rust", scaling["run"])
        self.assertIn("--hosted --require pr", scaling["run"])

        restore = self.step(steps, "Restore Rust scaling adapter")
        save = self.step(steps, "Save Rust scaling adapter")
        self.assertEqual(restore["with"], save["with"])
        self.assertEqual(
            restore["with"]["path"],
            "pkg/earthsci-ast-rs/target/release/earthsci-scaling-adapter-rust",
        )
        self.assertIn("github.event_name == 'push'", save["if"])
        self.assertIn("github.ref == 'refs/heads/main'", save["if"])
        self.assertIn(f"steps.{build['id']}.outcome == 'success'", save["if"])

        compiler_restore = self.step(steps, "Restore Rust scaling compiler cache")
        compiler_save = self.step(steps, "Save Rust scaling compiler cache")
        self.assertLess(steps.index(restore), steps.index(compiler_restore))
        self.assertLess(steps.index(compiler_restore), steps.index(build))
        self.assertLess(steps.index(build), steps.index(compiler_save))
        self.assertIn(
            "steps.rust-scaling-cache.outputs.cache-hit != 'true'", compiler_restore["if"]
        )
        self.assertIn("steps.rust-scaling-build.outcome == 'success'", compiler_save["if"])
        self.assertIn("github.ref == 'refs/heads/main'", compiler_save["if"])
        self.assertEqual(compiler_save["with"]["key"], compiler_restore["with"]["key"])
        self.assertEqual(compiler_save["with"]["path"], build["env"]["SCCACHE_DIR"])
        self.assertNotEqual(
            compiler_save["with"]["path"],
            self.step(steps, "Save Rust compiler cache")["with"]["path"],
        )

    def test_rust_scaling_cache_key_tracks_build_inputs(self):
        steps = job_steps("conformance-testing", "rust-tests")
        key_step = self.step(steps, "Rust scaling adapter cache key")
        rust = "pkg/earthsci-ast-rs"
        # Whether each input invalidates the executable and compiler caches.
        cases = {
            ".cargo/config.toml": (True, True),
            "pkg/.cargo/config": (True, True),
            f"{rust}/Cargo.toml": (True, True),
            f"{rust}/cli/Cargo.toml": (True, True),
            f"{rust}/Cargo.lock": (True, True),
            f"{rust}/.cargo/config.toml": (True, True),
            f"{rust}/build.rs": (True, False),
            f"{rust}/src/bin/earthsci-scaling-adapter-rust/main.rs": (True, False),
            f"{rust}/src/esm-schema.json": (True, False),
            f"{rust}/src/stdlib/example.esm": (True, False),
            f"{rust}/tests/public_rhs_program.rs": (False, False),
            f"{rust}/benches/benchmarks.rs": (False, False),
            f"{rust}/README.md": (False, False),
        }
        with tempfile.TemporaryDirectory() as directory:
            checkout = Path(directory)
            output = checkout / "output"
            subprocess.run(["git", "init", "-q"], cwd=checkout, check=True)
            for relative_path in cases:
                path = checkout / relative_path
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_text("original\n")
            subprocess.run(["git", "add", ".cargo", "pkg"], cwd=checkout, check=True)

            def cache_key():
                output.write_text("")
                subprocess.run(
                    [
                        "bash",
                        "-eo",
                        "pipefail",
                        "-c",
                        "rustc() { echo fake-rustc; }\n" + key_step["run"],
                    ],
                    cwd=checkout / key_step["working-directory"],
                    env=dict(
                        os.environ,
                        RUNNER_OS="Linux",
                        RUNNER_ARCH="X64",
                        ImageOS="ubuntu",
                        WORKFLOW_HASH="workflow",
                        GITHUB_OUTPUT=str(output),
                    ),
                    check=True,
                )
                return dict(line.split("=", 1) for line in output.read_text().splitlines())

            original_key = cache_key()
            for relative_path, (executable, compiler) in cases.items():
                with self.subTest(path=relative_path):
                    path = checkout / relative_path
                    path.write_text("changed\n")
                    subprocess.run(["git", "add", "--", path], cwd=checkout, check=True)
                    changed_key = cache_key()
                    path.write_text("original\n")
                    subprocess.run(["git", "add", "--", path], cwd=checkout, check=True)
                    self.assertEqual(changed_key["key"] != original_key["key"], executable)
                    self.assertEqual(
                        changed_key["compiler-key"] != original_key["compiler-key"],
                        compiler,
                    )
                    self.assertEqual(
                        changed_key["compiler-prefix"], original_key["compiler-prefix"]
                    )

    def test_rust_scaling_gate_runs_after_cache_hit_or_successful_build(self):
        steps = job_steps("conformance-testing", "rust-tests")
        restore = self.step(steps, "Restore Rust scaling adapter")
        build = self.step(steps, "Build Rust scaling adapter")
        gate = self.step(steps, "Scaling tier (PR gates, PR sizes)")
        self.assertLess(steps.index(restore), steps.index(build))
        self.assertLess(steps.index(build), steps.index(gate))
        cache_hit = f"steps.{restore['id']}.outputs.cache-hit"
        build_outcome = f"steps.{build['id']}.outcome"
        toolchain = self.step(steps, "Setup Rust (stable) for the scaling adapter")
        self.assertTrue(toolchain["uses"].endswith("@stable"))
        self.assertLess(steps.index(toolchain), steps.index(restore))
        toolchain_outcome = f"steps.{toolchain['id']}.outcome"
        self.assertEqual(
            build["if"],
            f"${{{{ !cancelled() && {toolchain_outcome} == 'success' && {cache_hit} != 'true' }}}}",
        )
        self.assertEqual(
            gate["if"],
            f"${{{{ !cancelled() && ({build_outcome} == 'success' || {cache_hit} == 'true') }}}}",
        )

    def test_combined_wasm_suite_enables_js_field_access(self):
        manifest = ROOT / "pkg/earthsci-ast-rs/wasm/Cargo.toml"
        metadata = subprocess.check_output(
            ["cargo", "metadata", "--no-deps", "--format-version=1", "--manifest-path", manifest]
        )
        features = json.loads(metadata)["packages"][0]["features"]
        self.assertIn("wasm", features.get("default", []))
        self.assertIn("earthsci-ast/wasm", features["wasm"])

    def test_wasm_function_size_limit(self):
        # Import f, then define kernel (function index 1) with 50,000 i32 locals.
        header = (
            b"\0asm\x01\0\0\0"
            b"\x01\x04\x01\x60\0\0"  # () -> ()
            b"\x02\x07\x01\x01m\x01f\0\0"
            b"\x03\x02\x01\0"
        )
        names = b"\0\x10\x04name\x01\x09\x01\x01\x06kernel"
        # A 200,000-byte body hits the limit exactly. Vary the nop count by one.
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "test.wasm"
            for delta, status in [(-1, 0), (0, 0), (1, 1)]:
                with self.subTest(delta=delta):
                    # Five bytes of local declarations, nops, then end.
                    body = b"\x01\xd0\x86\x03\x7f" + b"\x01" * (200_000 + delta - 6) + b"\x0b"
                    # Three-byte unsigned LEB128 lengths for the section and body.
                    code = bytes([10, 0xC4 + delta, 0x9A, 12, 1, 0xC0 + delta, 0x9A, 12])
                    path.write_bytes(header + code + body + names)
                    result = subprocess.run(
                        ["python3", ROOT / "scripts/check-wasm-function-size.py", path],
                        capture_output=True,
                        text=True,
                    )
                    self.assertEqual(result.returncode, status, result.stderr)
                    self.assertIn("bytes: kernel", result.stdout)
                    if status:
                        self.assertIn("kernel has 50000 locals", result.stderr)

    def test_cli_integrator_is_required_off_msrv(self):
        workflow = yaml.safe_load((WORKFLOWS / "conformance-testing.yml").read_text())
        job = workflow["jobs"]["rust-tests"]
        setup = next(step for step in job["steps"] if "FEATURES_ALL=" in step.get("run", ""))
        self.assertEqual(setup["if"], "matrix.rust != '1.89.0'")
        self.assertNotIn("integrator", job["env"]["FEATURES"])
        with tempfile.NamedTemporaryFile() as env_file:
            subprocess.run(
                ["bash", "-ec", setup["run"]],
                env={**os.environ, **job["env"], "GITHUB_ENV": env_file.name},
                check=True,
            )
            features = env_file.read().decode().strip().removeprefix("FEATURES_ALL=")
            self.assertIn("earthsci-ast-cli/integrator", features.split(","))

    def test_wasm_integration_tests_compile_without_standalone_checks(self):
        steps = job_steps("conformance-testing", "rust-tests")
        suite = self.step(steps, "Run WASM test suite")
        self.assertEqual(suite["shell"], "bash")
        self.assertEqual(suite["if"], "matrix.rust == 'stable'")
        self.assertIn(
            "cargo test --locked --target wasm32-unknown-unknown "
            "--manifest-path wasm/Cargo.toml --target-dir target --tests",
            suite["run"],
        )
        self.assertEqual(suite["run"].count("cargo test"), 1)
        for step in steps:
            self.assertNotRegex(
                step.get("run", ""), r"(?m)^\s*cargo check[^\n]*--target wasm32-unknown-unknown\b"
            )


if __name__ == "__main__":
    unittest.main()
