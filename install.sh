#!/bin/sh
# shiv-cli one-line installer (Linux / macOS)
#
#   curl -fsSL https://github.com/Muthu324/shiv-cli/releases/latest/download/install.sh | sh
#
# Downloads the prebuilt `shiv` binary from this repository's own GitHub
# Releases, verifies its SHA-256 checksum against the release checksums file,
# and installs it to ~/.local/bin/shiv. It does not modify your PATH.

set -eu

repo="Muthu324/shiv-cli"
base="https://github.com/${repo}/releases/latest/download"

need() {
  if ! command -v "$1" >/dev/null 2>&1; then
    echo "error: '$1' is required but not found in PATH" >&2
    exit 1
  fi
}

say() { printf '%s\n' "$*"; }

need curl

os="$(uname -s)"
arch="$(uname -m)"

case "$os" in
  Linux)  os_id="linux"  ;;
  Darwin) os_id="macos"  ;;
  *)
    say "error: unsupported OS: $os (Linux and macOS are supported)."
    say "If you are on Windows, use the PowerShell one-liner (see README)."
    exit 1
    ;;
esac

case "$arch" in
  x86_64|amd64)  arch_id="x86_64" ;;
  arm64|aarch64) arch_id="aarch64" ;;
  *)
    say "error: unsupported architecture: $arch"
    exit 1
    ;;
esac

if [ "$os_id" = "linux" ] && [ "$arch_id" = "aarch64" ]; then
  say "error: linux-aarch64 binaries are not built yet."
  say "Build from source instead:"
  say "  git clone https://github.com/Muthu324/shiv-cli.git && cd shiv-cli && cargo install --path ."
  exit 1
fi

asset="shiv-cli-${os_id}-${arch_id}.tar.gz"
checksums_asset="shiv-cli-checksums.txt"

tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT

say "Downloading shiv-cli (${os_id}-${arch_id}) from ${base} …"
curl -fsSL "$base/$asset" -o "$tmp/$asset"
curl -fsSL "$base/$checksums_asset" -o "$tmp/$checksums_asset"

# Look the expected checksum up in the release's checksums file.
expected="$(grep -F "$asset" "$tmp/$checksums_asset" | tail -n 1 | cut -d' ' -f1)" || true
if [ -z "$expected" ]; then
  say "error: checksum for $asset not found in the release checksums file" >&2
  exit 1
fi

if command -v sha256sum >/dev/null 2>&1; then
  actual="$(sha256sum "$tmp/$asset" | cut -d' ' -f1)"
elif command -v shasum >/dev/null 2>&1; then
  actual="$(shasum -a 256 "$tmp/$asset" | cut -d' ' -f1)"
else
  say "error: neither sha256sum nor shasum is available" >&2
  exit 1
fi

if [ "$expected" != "$actual" ]; then
  say "error: checksum mismatch for $asset" >&2
  say "  expected: $expected" >&2
  say "  actual:   $actual" >&2
  exit 1
fi

mkdir -p "$tmp/extract"
tar -xzf "$tmp/$asset" -C "$tmp/extract"

if [ ! -f "$tmp/extract/shiv" ]; then
  say "error: archive did not contain a shiv binary" >&2
  exit 1
fi

install_dir="$HOME/.local/bin"
mkdir -p "$install_dir"
cp "$tmp/extract/shiv" "$install_dir/shiv"
chmod +x "$install_dir/shiv"

say ""
say "Installed shiv-cli to $install_dir/shiv"

case ":$PATH:" in
  *":$install_dir:"*) ;;
  *)
    say "Note: $install_dir is not on your PATH yet. Add it, e.g.:"
    say "  export PATH=\"$install_dir:\$PATH\""
    ;;
esac

version="$("$install_dir/shiv" --version 2>/dev/null)" || version="(version unknown)"
say "Version: $version"
