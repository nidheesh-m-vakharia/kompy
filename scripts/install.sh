#!/usr/bin/env bash
# Installs (or updates) Kompy from source on macOS:
#
#   curl -fsSL https://raw.githubusercontent.com/nidheesh-m-vakharia/kompy/main/scripts/install.sh | bash
#
# Keeps a clone in ~/.local/share/kompy/src, installs what the build needs
# that is missing (Rust through rustup; ffmpeg and librsvg through
# Homebrew), then runs scripts/install-macos.sh: Kompy.app in /Applications
# and the `kompy` CLI in ~/.local/bin. Run it again to update.
#
# Environment: KOMPY_SRC (clone location), KOMPY_REPO (git URL), plus
# KOMPY_APPS_DIR and KOMPY_BIN_DIR (read by install-macos.sh).
set -euo pipefail

repo="${KOMPY_REPO:-https://github.com/nidheesh-m-vakharia/kompy.git}"
src="${KOMPY_SRC:-$HOME/.local/share/kompy/src}"
rust_min=100 # Rust 1.100+

say() { printf '\033[1mkompy:\033[0m %s\n' "$*"; }
die() { printf '\033[1mkompy:\033[0m %s\n' "$*" >&2; exit 1; }

[[ "$(uname -s)" == Darwin ]] || die "this installer is for macOS (Kompy is developed on macOS, Apple Silicon); see the README to build elsewhere"
command -v git >/dev/null || die "git is missing; install the Xcode command line tools: xcode-select --install"

# Rust, new enough.
if ! command -v cargo >/dev/null; then
  [[ -f "$HOME/.cargo/env" ]] && . "$HOME/.cargo/env"
fi
if ! command -v cargo >/dev/null; then
  say "installing Rust (rustup)"
  curl --proto '=https' --tlsv1.2 -fsSL https://sh.rustup.rs | sh -s -- -y --profile minimal
  . "$HOME/.cargo/env"
fi
minor="$(rustc --version | sed -n 's/^rustc 1\.\([0-9]*\).*/\1/p')"
if [[ -z "$minor" || "$minor" -lt "$rust_min" ]]; then
  command -v rustup >/dev/null || die "Rust 1.$rust_min+ is needed (found $(rustc --version)); update your toolchain"
  say "updating Rust to the latest stable (1.$rust_min+ needed)"
  rustup update stable
  rustup default stable
fi

# ffmpeg (video in and out) and rsvg-convert (the app icon).
missing=()
command -v ffmpeg >/dev/null || missing+=(ffmpeg)
command -v rsvg-convert >/dev/null || missing+=(librsvg)
if (( ${#missing[@]} )); then
  command -v brew >/dev/null || die "missing ${missing[*]}; install Homebrew (https://brew.sh) or those tools, then run this again"
  say "installing ${missing[*]} (Homebrew)"
  brew install "${missing[@]}"
fi

# The source: clone once, then fast-forward to the latest main.
if [[ -d "$src/.git" ]]; then
  say "updating $src"
  git -C "$src" fetch --depth 1 origin main
  git -C "$src" reset --hard --quiet FETCH_HEAD
else
  say "cloning into $src"
  mkdir -p "$(dirname "$src")"
  git clone --depth 1 "$repo" "$src"
fi

say "building (the first build takes a few minutes)"
"$src/scripts/install-macos.sh"

bin_dir="${KOMPY_BIN_DIR:-$HOME/.local/bin}"
case ":$PATH:" in
  *":$bin_dir:"*) ;;
  *) say "add $bin_dir to your PATH to use the kompy CLI, e.g.: echo 'export PATH=\"$bin_dir:\$PATH\"' >> ~/.zshrc" ;;
esac
say "done: open Kompy from Applications, or run: kompy"
