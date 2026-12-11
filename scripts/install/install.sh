#!/bin/sh
# Install the latest Launchpad release for this machine (Linux or macOS).
# Usage: curl -fsSL https://raw.githubusercontent.com/adityaupadhyay0/launchpad/main/scripts/install/install.sh | sh
set -eu
repo="adityaupadhyay0/launchpad"
dest="${LAUNCHPAD_INSTALL_DIR:-$HOME/.local/bin}"
case "$(uname -s)-$(uname -m)" in
  Linux-x86_64) target=x86_64-unknown-linux-gnu ;;
  Linux-aarch64|Linux-arm64) target=aarch64-unknown-linux-gnu ;;
  Darwin-arm64) target=aarch64-apple-darwin ;;
  Darwin-x86_64) target=x86_64-apple-darwin ;;
  *) echo "launchpad: no release for $(uname -s) $(uname -m); build from source with: cargo install --git https://github.com/$repo lp-cli" >&2; exit 1 ;;
esac
tag="${LAUNCHPAD_VERSION:-$(curl -fsSL "https://api.github.com/repos/$repo/releases/latest" | sed -n 's/.*"tag_name": *"\([^"]*\)".*/\1/p' | head -1)}"
[ -n "$tag" ] || { echo "launchpad: could not find the latest release" >&2; exit 1; }
name="launchpad-$tag-$target"
tmp="$(mktemp -d)"; trap 'rm -rf "$tmp"' EXIT
base="https://github.com/$repo/releases/download/$tag"
curl -fsSL "$base/$name.tar.gz" -o "$tmp/$name.tar.gz"
curl -fsSL "$base/$name.tar.gz.sha256" -o "$tmp/$name.tar.gz.sha256"
(cd "$tmp" && if command -v sha256sum >/dev/null; then sha256sum -c "$name.tar.gz.sha256"; else shasum -a 256 -c "$name.tar.gz.sha256"; fi) >/dev/null
tar xzf "$tmp/$name.tar.gz" -C "$tmp"
mkdir -p "$dest"
install -m 0755 "$tmp/$name/launchpad" "$dest/launchpad"
echo "installed launchpad $tag to $dest/launchpad"
case ":$PATH:" in *":$dest:"*) ;; *) echo "add $dest to your PATH to run launchpad" ;; esac
echo "next: cd <your repository> && launchpad init"
