#!/usr/bin/env bash
# Shared bootstrap helpers for the Buildkite hosted Linux lanes.
# Source this file from a lane script; it expects to run as root on the
# Buildkite hosted Ubuntu image.

PNPM_VERSION="10.28.0"
POWERSHELL_VERSION="7.4.6"
POWERSHELL_SHA256="6f6015203c47806c5cc444c19d8ed019695e610fbd948154264bf9ca8e157561"

export PATH="$HOME/.cargo/bin:$HOME/.local/bin:/usr/local/bin:$PATH"

print_runner_info() {
  echo "== hosted runner =="
  head -n 2 /etc/os-release
  echo "cpu=$(nproc) mem_mb=$(free -m | awk '/^Mem:/ {print $2}')"
  df -h /
}

enable_swap() {
  # The small hosted runner has about 4 GB RAM. Add swap so Rust linking and
  # Vite builds do not hit the OOM killer.
  if [ "$(free -m | awk '/^Swap:/ {print $2}')" -lt 2048 ]; then
    echo "== enable 6 GB swap =="
    fallocate -l 6G /swapfile || dd if=/dev/zero of=/swapfile bs=1M count=6144 status=none
    chmod 600 /swapfile
    mkswap /swapfile >/dev/null
    swapon /swapfile || echo "warning: could not enable swap"
  fi
}

apt_install() {
  echo "== system packages: $* =="
  export DEBIAN_FRONTEND=noninteractive
  apt-get update -qq
  apt-get install -y -qq --no-install-recommends "$@" >/dev/null
}

install_pnpm() {
  if ! command -v pnpm >/dev/null 2>&1; then
    echo "== install pnpm $PNPM_VERSION =="
    npm install -g "pnpm@$PNPM_VERSION" --no-fund --no-audit
  fi
}

install_rust() {
  if ! command -v cargo >/dev/null 2>&1; then
    echo "== install Rust stable =="
    curl --proto '=https' --tlsv1.2 -fsSL https://sh.rustup.rs -o /tmp/rustup-init.sh
    sh /tmp/rustup-init.sh -y --profile minimal --default-toolchain stable --no-modify-path
  fi
}

install_powershell() {
  if ! command -v pwsh >/dev/null 2>&1; then
    echo "== install PowerShell $POWERSHELL_VERSION =="
    local tarball="powershell-${POWERSHELL_VERSION}-linux-x64.tar.gz"
    curl -fsSL \
      "https://github.com/PowerShell/PowerShell/releases/download/v${POWERSHELL_VERSION}/${tarball}" \
      -o "/tmp/${tarball}"
    echo "${POWERSHELL_SHA256}  /tmp/${tarball}" | sha256sum -c -
    mkdir -p /opt/microsoft/powershell/7
    tar -xzf "/tmp/${tarball}" -C /opt/microsoft/powershell/7
    chmod +x /opt/microsoft/powershell/7/pwsh
    ln -sf /opt/microsoft/powershell/7/pwsh /usr/local/bin/pwsh
  fi
}
