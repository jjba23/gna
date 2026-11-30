#!/usr/bin/env bash
# A release has to agree in Cargo.toml, default.nix and guix.scm.  This keeps
# that agreement checkable and puts the tag, tarball, checksum and GitHub
# release on one path.
set -euo pipefail
unset CDPATH

cd "$(dirname "${BASH_SOURCE[0]}")/.."

usage() {
  cat <<'USAGE'
Usage:
  scripts/release.sh check [VERSION]
  scripts/release.sh set-version VERSION
  scripts/release.sh verify
  scripts/release.sh publish

check       Verify that Cargo.toml, default.nix, guix.scm and the four
            distribution recipes agree on VERSION.
set-version Update every manifest to VERSION.
verify      Run fmt, clippy and the test suite.
publish     Verify, create and push the tag, build a tarball/checksum, and
            create the GitHub release.
USAGE
}

die() { printf 'release: %s\n' "$*" >&2; exit 1; }

cargo_version() { sed -n 's/^version = "\([^"]*\)"/\1/p' Cargo.toml | head -n 1; }
nix_version() { sed -n 's/^  version = "\([^"]*\)";/\1/p' default.nix | head -n 1; }
guix_version() { sed -n 's/^    (version "\([^"]*\)")/\1/p' guix.scm | head -n 1; }
void_version() { sed -n 's/^version=\([^ ]*\)$/\1/p' packaging/voidlinux/template | head -n 1; }
debian_version() {
  sed -n '1s/^[^(]*(\([^)]*\)).*/\1/p' packaging/debian/changelog |
    sed 's/-[0-9A-Za-z.+~]*$//' | head -n 1
}
arch_version() { sed -n 's/^pkgver=\(.*\)$/\1/p' packaging/arch/PKGBUILD | head -n 1; }
spec_version() { sed -n 's/^Version:[[:space:]]*\(.*\)$/\1/p' packaging/opensuse/gna.spec | head -n 1; }
# The project's name is the crate's, not the checkout directory's: a clone may
# be named anything at all and the tarball still says gna-0.3.0.
package_name() { sed -n 's/^name = "\([^"]*\)"/\1/p' Cargo.toml | head -n 1; }
current_version() { cargo_version; }

check_version() {
  local expected=$1 actual
  [[ "$expected" =~ ^[0-9]+\.[0-9]+\.[0-9]+([+-][0-9A-Za-z.-]+)?$ ]] ||
    die "VERSION must look like 0.1.0 (got '$expected')"
  actual=$(cargo_version)
  [[ "$actual" == "$expected" ]] || die "Cargo.toml is '$actual', expected '$expected'"
  actual=$(nix_version)
  [[ "$actual" == "$expected" ]] || die "default.nix is '$actual', expected '$expected'"
  actual=$(guix_version)
  [[ "$actual" == "$expected" ]] || die "guix.scm is '$actual', expected '$expected'"
  # The distribution recipes name the release they build in their own syntax, so
  # each one is another place the release has to agree.  The xbps-src checksum
  # is filled when the template is copied into void-packages, the Arch sum when
  # `updpkgsums' runs -- not here.
  actual=$(void_version)
  [[ "$actual" == "$expected" ]] ||
    die "packaging/voidlinux/template is '$actual', expected '$expected'"
  actual=$(debian_version)
  [[ "$actual" == "$expected" ]] ||
    die "packaging/debian/changelog is '$actual', expected '$expected'"
  actual=$(arch_version)
  [[ "$actual" == "$expected" ]] ||
    die "packaging/arch/PKGBUILD is '$actual', expected '$expected'"
  actual=$(spec_version)
  [[ "$actual" == "$expected" ]] ||
    die "packaging/opensuse/gna.spec is '$actual', expected '$expected'"
}

check_clean() { [[ -z "$(git status --porcelain)" ]] || die "the worktree is not clean"; }
check_tag_available() { ! git rev-parse -q --verify "refs/tags/v$1" >/dev/null || die "tag v$1 exists"; }
check_release_available() {
  command -v gh >/dev/null 2>&1 || die "gh is not installed"
  ! gh release view "v$1" >/dev/null 2>&1 || die "release v$1 exists"
}

update_version() {
  local version=$1
  sed -i "0,/^version = \"[^\"]*\"/s//version = \"${version}\"/" Cargo.toml
  sed -i "s/^  version = \"[^\"]*\";/  version = \"${version}\";/" default.nix
  sed -i "s/^    (version \"[^\"]*\")/    (version \"${version}\")/" guix.scm
  sed -i "s/^version=.*/version=${version}/" packaging/voidlinux/template
  sed -i "s/^pkgver=.*/pkgver=${version}/" packaging/arch/PKGBUILD
  sed -i "s/^Version:.*/Version:        ${version}/" packaging/opensuse/gna.spec
  # Cargo.lock records the published version of this crate, and --locked
  # refuses a stale one: refresh it here so the release tag builds.
  cargo update --workspace --offline --quiet
}

verify() {
  local version
  version=$(current_version)
  check_version "$version"
  command -v cargo >/dev/null 2>&1 || die "cargo is not installed"
  cargo fmt --all --check
  cargo clippy --all-targets --locked -- -D warnings
  cargo test --locked
}

publish() {
  local version tarball name
  version=$(current_version)
  name=$(package_name)
  check_clean
  check_version "$version"
  check_tag_available "$version"
  check_release_available "$version"
  verify
  mkdir -p dist
  tarball="dist/${name}-${version}.tar.gz"
  git archive --format=tar.gz --prefix="${name}-${version}/" -o "$tarball" HEAD
  sha256sum "$tarball" >"${tarball}.sha256"
  git tag -a "v${version}" -m "${name} ${version}"
  git push origin "$(git branch --show-current)"
  git push origin "v${version}"
  gh release create "v${version}" --title "${name} ${version}" \
    --generate-notes "$tarball" "${tarball}.sha256"
}

command=${1:-}
case "$command" in
  check) version=${2:-$(current_version)}; check_version "$version"; printf 'release: manifests agree on %s\n' "$version" ;;
  set-version) [[ $# -eq 2 ]] || { usage; exit 2; }; update_version "$2"; check_version "$2" ;;
  verify) verify ;;
  publish) publish ;;
  *) usage; exit 2 ;;
esac
