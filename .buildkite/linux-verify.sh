#!/usr/bin/env bash
# Buildkite hosted Linux verification lane for the public HABIFF CAST repository.
# Runs as root on the Buildkite hosted Ubuntu image and runs scripts/verify-all.ps1.
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
cd "$SCRIPT_DIR/.."
# shellcheck source=.buildkite/setup-base.sh
source "$SCRIPT_DIR/setup-base.sh"

print_runner_info
enable_swap
apt_install build-essential pkg-config libicu74 ca-certificates
install_pnpm
install_rust
install_powershell

echo "== toolchain =="
node --version
npm --version
pnpm --version
rustc --version
cargo --version
pwsh --version

echo "== pnpm install --frozen-lockfile =="
pnpm install --frozen-lockfile

echo "== scripts/verify-all.ps1 =="
pwsh -NoProfile -File scripts/verify-all.ps1
