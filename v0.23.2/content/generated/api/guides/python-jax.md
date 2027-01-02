---
title: "Python: compiling with JAX"
description: "Solve a document with the jax compiler, and take its right-hand side, its tiles and lanes, and kernels as functions of arrays."
weight: 20
api_tabs: true
---

`compiler="jax"` compiles a document's right-hand side through JAX. It runs the
documents the `native` compiler runs and refuses a rule it cannot lower when the
problem is built, with the code `compiler_refused_rule`; nothing falls back to
NumPy. It is also the only compiler of the Python binding that hands the
right-hand side over as a program, for a host that runs its own integrator.
[API_SPEC §5.8](https://github.com/EarthSciML/EarthSciAST/blob/main/API_SPEC.md)
specifies everything on this page.

It needs Python 3.12, the `jax` extra and JAX's 64-bit mode, which a process turns
on before it makes an array:

```bash
pip install "earthsci-ast[simulate,jax]"
export JAX_ENABLE_X64=1
```

The code below uses three documents of the repository and runs from its root.

## Solve

The compiler is an option of `esm_problem`. Results agree with the other compilers'
within a tolerance and not bit for bit.

```python
import numpy as np
import earthsci_ast as esa

document = "tests/conformance/public_rhs_program/fixtures/forcing_2d_gridded.esm"
prob = esa.esm_problem(document, (0.0, 1.0), compiler="jax")
sol = esa.solve(prob, saveat=[0.0, 1.0])
```

## The right-hand side as a program

`rhs_program` gives the right-hand side of a problem as an immutable value that any
number of threads may call. Its arguments are flat vectors: the state `u`, the
states it reads and does not write (`aux`, empty here), the scalar parameters `p`,
the time, and a forcing set, which holds the arrays that data sources feed.

```python
prog = esa.rhs_program(prob)
u = prog.from_problem_state(esa.initial_state(prob))
p = esa.parameter_vector(prog)
forcing = esa.default_forcing_set(prog)
du = prog(u, [], p, 0.0, forcing)

# Each variable is a column-major block of `u`.
layout = {block.name: (block.offset, block.shape) for block in prog.state_layout}

# New data makes a new set. Nothing is compiled again.
slot = 0
later = esa.replace_forcing(forcing, slot, 2.0 * np.asarray(forcing.buffers[slot]))
du_later = prog(u, [], p, 1.0, later)
```

With `runtime_array_parameters=True`, or the names of some, `esm_problem` makes
shaped parameters slots of the forcing set too, so that they can change without a
new build.

## Fragments

`prog.fragment` is the same computation as a pure function that is not compiled, to
be used inside a JAX computation of your own. It takes the buffers of the forcing set
and returns the value and a record of the run-time checks.

```python
import jax

@jax.jit
def euler_step(u, p, t, buffers):
    du, checks = prog.fragment(u, np.zeros(0), p, t, buffers)
    return u + 0.01 * du, checks

stepped, checks = euler_step(u, p, 0.0, forcing.buffers)
```

A call checks its arguments. A fragment cannot, so its caller must see to it that:

- the vectors have the element types `prog.state_type`, `prog.aux_type` and
  `prog.parameter_type`, and 64-bit mode is on;
- the parameters in `prog.baked_parameters` and the buffers in `prog.baked_forcing`
  have the values the program was built with, because they decided the size of
  something in it;
- every cell given to a lane or cell program exists: one outside the domain gives a
  wrong value and fails no check;
- the record of checks is read: where a check failed, the value means nothing.

## One operator, a tile, some cells

`select` keeps the terms of some components and the equations of some states.
`halo` says how far the result reaches into its neighbours, `restrict` evaluates it
on one tile of a decomposition, `lanes` on a list of cells or columns whose states
you hold, and `cell_program` at a list of cells of the whole domain. Indices of cells
count from one.

```python
stencil = "tests/conformance/range_restricted_rhs/fixtures/stencil_2d_centered.esm"
operator = esa.rhs_program(esa.esm_problem(stencil, (0.0, 1.0), compiler="jax"))
cut = esa.Decomposition(axes={"y": None})
reach = esa.halo(operator, cut)  # {(variable, "y"): (cells below, cells above)}

low = max(below for below, above in reach.values())
high = max(above for below, above in reach.values())
tile = esa.restrict(operator, cut, owned={"y": (3, 4)}, storage={"y": (3 - low, 4 + high)})
blocks = esa.tile_layout(tile).u  # what each part of the tile's `u` holds
```

A tile returns zeros outside the cells it owns, and a lane program zeros in the lanes
its `active` mask leaves out. A rule that reads a whole axis that is cut is refused with
`range_global_locality`, a storage box that is too small with
`range_halo_insufficient`, and a lane that reads another cell with
`compiler_refused_rule`.

## Kernels

`strip` takes events, symbolic parameter updates and implicit equations out of a
problem, which `solve` then refuses, and `stripped` returns them. `compile_kernels`
compiles expressions over the variables of the document, among them the residuals,
conditions and affects that were taken out.

```python
event = "tests/conformance/strip_and_expose/fixtures/z0_warm_start.esm"
open_prob = esa.esm_problem(event, (0.5, 1.0), strip=["algebraic"], compiler="jax")
residual = esa.stripped(open_prob).residuals[0]["id"]
kernels = esa.compile_kernels(open_prob, [{"name": "g", "outputs": [{"residual": residual}]}])
g = kernels["g"]
value = g(
    np.ones(kernels.n_states),
    np.ones(sum(int(np.prod(block.shape)) for block in kernels.z_layout)),
    esa.parameter_vector(kernels),
    0.5,
    0.1,
    esa.default_forcing_set(kernels),
)
```

## Binary32

A document that declares `"Float32"`, for all of it or for single variables, is
evaluated in binary32 where it says so, with each operation rounded once. The other
compilers of this binding refuse such a state with `float32_unsupported`. The solver's
clock and error norms stay binary64, and a relative tolerance below 2⁻²² is refused
with `tolerance_below_working_precision`. On a CPU, JAX computes and compares numbers
below about `1.2e-38` in binary32 as zeros.
