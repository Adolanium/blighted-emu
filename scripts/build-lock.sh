# SPDX-License-Identifier: AGPL-3.0-or-later
# The shared build lock of cargo-low.sh and sim-tests.sh: one cargo build or sim test run at a
# time on this PC. Sourced, not run.

# The most seconds a script waits for the lock.
readonly BUILD_LOCK_WAIT_S=3600

# Prints the lock file: CARGO_LOW_LOCK, else target/.cargo-build.lock of this checkout.
build_lock_path() {
  local repo_dir
  repo_dir="$(dirname "$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)")"
  echo "${CARGO_LOW_LOCK:-$repo_dir/target/.cargo-build.lock}"
}
