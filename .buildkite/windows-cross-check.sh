#!/usr/bin/env bash
# Compile-check the Windows Tauri shell and its test binaries for the MSVC
# target on a Buildkite hosted Linux runner using cargo-xwin, which downloads
# the Windows CRT/SDK headers and libraries. Native Windows hosted runners
# need a paid Buildkite plan, so this lane catches Windows-only compile and
# link errors in the shared PR gate.
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
cd "$SCRIPT_DIR/.."
# shellcheck source=.buildkite/setup-base.sh
source "$SCRIPT_DIR/setup-base.sh"

WINDOWS_TARGET="x86_64-pc-windows-msvc"
XWIN_VERSION="0.25.0"
XWIN_ASSET="cargo-xwin-v${XWIN_VERSION}.x86_64-unknown-linux-musl.tar.gz"
XWIN_SHA256="0f09f9df77889309550cf868f38172b3adc103f6509078c1130c145fc3016a85"

print_runner_info
enable_swap
apt_install build-essential ca-certificates curl clang clang-tools lld llvm pkg-config

LLVM_BIN="$(ls -d /usr/lib/llvm-*/bin 2>/dev/null | sort -V | tail -n 1 || true)"
if [ -n "$LLVM_BIN" ]; then
  export PATH="$LLVM_BIN:$PATH"
fi

for tool in clang clang-cl lld-link llvm-rc llvm-lib; do
  if ! command -v "$tool" >/dev/null 2>&1; then
    echo "missing cross-compile tool: $tool" >&2
    exit 1
  fi
done

install_pnpm
install_rust

echo "== add Windows MSVC target =="
rustup target add "$WINDOWS_TARGET"

if ! command -v cargo-xwin >/dev/null 2>&1; then
  echo "== install cargo-xwin $XWIN_VERSION =="
  curl -fsSL "https://github.com/rust-cross/cargo-xwin/releases/download/v${XWIN_VERSION}/${XWIN_ASSET}" \
    -o /tmp/cargo-xwin.tar.gz
  echo "${XWIN_SHA256}  /tmp/cargo-xwin.tar.gz" | sha256sum -c -
  tar -xzf /tmp/cargo-xwin.tar.gz -C /usr/local/bin cargo-xwin
  chmod +x /usr/local/bin/cargo-xwin
fi

echo "== toolchain =="
node --version
pnpm --version
rustc --version
cargo --version
cargo-xwin --version
clang --version | head -n 1
lld-link --version | head -n 1

echo "== build Director frontend (frontendDist) =="
pnpm install --frozen-lockfile
pnpm --filter habiff-cast-desktop build

echo "== cargo xwin check (Windows MSVC desktop crate) =="
cargo xwin check -p habiff-cast-desktop --locked --target "$WINDOWS_TARGET"

echo "== cargo xwin test --no-run (compile Windows test binaries) =="
cargo xwin test --no-run -p habiff-cast-desktop --locked --target "$WINDOWS_TARGET"

echo "WINDOWS_CROSS_CHECK_OK"
