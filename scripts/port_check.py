#!/usr/bin/env python3
"""The port check: every local check of this repository in one command.

Standard library only; Windows and Linux; run from any directory.

1. `cargo +nightly fmt --all --check` (rustfmt.toml has nightly-only
   options, so stable rustfmt does not check all of them).
2. `scripts/dev_check.py full`: its script self-tests, stable `cargo fmt
   --check`, `cargo clippy --workspace --all-targets -- -D warnings` with
   and without `--all-features`, `cargo test --workspace --all-features`,
   and the sources, parity and classes checks.

Every check runs even after a failure; the failures are listed at the end
and the exit status is non-zero if any failed.
"""
from __future__ import annotations

from pathlib import Path
import subprocess
import sys

import dev_check

DEV_CHECK = Path(__file__).resolve().with_name("dev_check.py")


def commands() -> list[tuple[str, ...]]:
    return [
        ("cargo", "+nightly", "fmt", "--all", "--check"),
        (sys.executable, str(DEV_CHECK), "full"),
    ]


def main() -> int:
    failed = dev_check.run_checks(commands())
    print("port check: " + ("FAILED" if failed else "all checks passed"), flush=True)
    return failed


if __name__ == "__main__":
    try:
        sys.exit(main())
    except subprocess.CalledProcessError as error:
        sys.exit(error.returncode or 1)
    except OSError as error:
        sys.exit(str(error))
