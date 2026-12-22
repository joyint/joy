#!/usr/bin/env bash
# The .deb and .rpm of joy from a local release build, made exactly as
# the linux-packages job of release.yml makes them from the release
# archive: the archive's files in packaging/linux/pkg/, then nfpm with
# packaging/linux/nfpm.yaml from the repository root.
#
#   packaging/linux/package.sh <output directory>
set -euo pipefail
cd "$(dirname "$0")/../.."

out="${1:?usage: packaging/linux/package.sh <output directory>}"
if [ "$(uname -s)" != Linux ]; then
    echo "the Linux packages are built on Linux" >&2
    exit 1
fi
if ! command -v nfpm >/dev/null; then
    echo "nfpm is missing: https://nfpm.goreleaser.com/docs/install/ (see just doctor)" >&2
    exit 1
fi
case "$(uname -m)" in
    x86_64) arch=amd64 ;;
    aarch64) arch=arm64 ;;
    *) echo "no package architecture for $(uname -m)" >&2; exit 1 ;;
esac
id=$(cargo pkgid -p joy-cli)
version="${id##*[#@]}"

cargo build --release -p joy-cli
# What the release archive joy-cli-<target>.tar.xz holds.
pkg=packaging/linux/pkg
rm -rf "$pkg"
mkdir -p "$pkg" "$out"
cp target/release/joy target/release/joy-forge crates/joy-core/data/host-keys.json LICENSE "$pkg/"
cp crates/joy-cli/README.md "$pkg/"
for packager in deb rpm; do
    NFPM_VERSION="$version" NFPM_ARCH="$arch" \
        nfpm package --config packaging/linux/nfpm.yaml --packager "$packager" --target "$out/"
done
