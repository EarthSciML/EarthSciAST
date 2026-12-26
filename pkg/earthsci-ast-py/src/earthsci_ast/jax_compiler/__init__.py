"""The ``jax`` compiler: turns an array program into JAX code.

Importing this package does not import JAX. Neither do :mod:`.runtime`, which
checks that JAX can be used and says what to do when it cannot, and the modules
whose types the package root exports: :mod:`.forcing`, :mod:`.programs`,
:mod:`.selection`, :mod:`.tiles`, :mod:`.range_programs`, :mod:`.lanes`,
:mod:`.lane_programs`, :mod:`.kernels`, :mod:`.kernel_programs` and
:mod:`.element_reads`. Those import it inside the functions that use it.
"""
