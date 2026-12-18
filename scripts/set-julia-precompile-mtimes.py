"""Give tracked EarthSciAST precompile inputs content-derived timestamps."""

import hashlib
import os
import subprocess
from pathlib import Path


def main():
    root = Path(__file__).resolve().parents[1]
    package = Path("pkg/EarthSciAST.jl")
    files = subprocess.check_output(
        [
            "git",
            "ls-files",
            "-z",
            "--",
            *(package / name for name in ("Project.toml", "src", "ext", "data")),
        ],
        cwd=root,
    )
    for name in files.split(b"\0")[:-1]:
        path = root / os.fsdecode(name)
        # Julia 1.10 uses mtime to validate precompile inputs. Keep it
        # stable across checkouts and change it when the input changes.
        offset = int.from_bytes(hashlib.sha256(path.read_bytes()).digest()[:6], "big")
        mtime_ns = 10**18 + offset * 1_000
        os.utime(path, ns=(path.stat().st_atime_ns, mtime_ns))


if __name__ == "__main__":
    main()
