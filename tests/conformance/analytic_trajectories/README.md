# Analytic trajectories

This tier executes the documents' inline tests in Julia, Python and Rust
under their interpreter and native compilers. The expected values are
authored from closed-form solutions for decay, reversible transfer and
autocatalysis. The Robertson fixture uses Hairer and Wanner, *Solving Ordinary
Differential Equations II*, Table 1.4 at six sample times through `t = 4e4`.
The `analytic_trajectory_endpoints` companion tier checks the near-equilibrium
state at `t = 4e10` in Julia and Python.

The conservation assertions read scalar values at each sampled time using
the `expression` target in esm-spec §6.6.3. There is no added model equation for
the total. Endpoint inequalities evaluate scalar comparisons and expect one.
The solver block on Robertson declares high stiffness.

Run the manifest through `scripts/run-inline-tests-conformance.py`. Each
fixture documents its reference under `authored_oracle` and compares every
adapter against the same authored expectations.
