# Analytic trajectory endpoints

Julia and Python integrate the Robertson system to `t = 4e10` and test
conserved mass, small concentrations of A and B, and C near one. The
`analytic_trajectories` tier covers the same system through `t = 4e4`, including
the six literature samples from Hairer and Wanner, *Solving Ordinary
Differential Equations II*, Table 1.4.

Rust's diffsol BDF and SDIRK solvers hit the nonlinear iteration failure
limit before the long endpoint. At relative tolerance `1e-10` and absolute
tolerance `1e-14`, BDF stopped near `7.66e8` and SDIRK near `7.31e9` in both
compiler modes. Rust remains required for the shorter trajectory.
