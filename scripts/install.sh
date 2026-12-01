#!/usr/bin/env bash
# gna -- a notification daemon for the desktop
#
# SPDX-License-Identifier: MIT
# Copyright © Josep Bigorra <jjbigorra@gmail.com>
#
# Install the daemon and the part it loads at run time: the (gna config)
# settings language, the documents and the logo.  A distribution recipe stages
# the same tree with --destdir, and a cross build names the binary it compiled
# with --binary.
set -euo pipefail
unset CDPATH

cd "$(dirname "${BASH_SOURCE[0]}")/.."
source_root=$PWD

usage() {
  cat <<'EOF'
Usage: scripts/install.sh [--prefix DIR] [--destdir DIR] [--binary PATH]
                          [--no-build]

  --prefix DIR   install prefix (default: /usr/local)
  --destdir DIR  staging root, as used by package recipes (or $DESTDIR)
  --binary PATH  install this gna instead of building one
  --no-build     install the target/release/gna already built
EOF
}

prefix=/usr/local
destdir=${DESTDIR:-}
binary=
build=1

while [[ $# -gt 0 ]]; do
  case "$1" in
    --prefix)
      [[ $# -ge 2 ]] || { usage >&2; exit 2; }
      prefix=$2
      shift 2
      ;;
    --prefix=*)
      prefix=${1#--prefix=}
      shift
      ;;
    --destdir)
      [[ $# -ge 2 ]] || { usage >&2; exit 2; }
      destdir=$2
      shift 2
      ;;
    --destdir=*)
      destdir=${1#--destdir=}
      shift
      ;;
    --binary)
      [[ $# -ge 2 ]] || { usage >&2; exit 2; }
      binary=$2
      build=0
      shift 2
      ;;
    --binary=*)
      binary=${1#--binary=}
      build=0
      shift
      ;;
    --no-build)
      build=0
      shift
      ;;
    -h|--help)
      usage
      exit 0
      ;;
    *)
      printf 'install: unknown option %s\n' "$1" >&2
      usage >&2
      exit 2
      ;;
  esac
done

if [[ -n "$binary" ]]; then
  [[ $binary = /* ]] || binary=$source_root/$binary
else
  if [[ $build -eq 1 ]]; then
    cargo build --locked --release --bin gna
  fi
  binary=$source_root/target/release/gna
fi

[[ -x "$binary" ]] || {
  printf 'install: %s is missing; run without --no-build first\n' "$binary" >&2
  exit 1
}

if [[ -n "$destdir" ]]; then
  root=$destdir${prefix}
else
  root=$prefix
fi

install -Dm755 "$binary" "$root/bin/gna"
# The settings language is what the daemon evaluates on every reload, so it is
# staged beside the binary's prefix rather than left to a system default.
install -d "$root/share/guile/site/3.0"
cp -R "$source_root/scheme/gna" "$root/share/guile/site/3.0/gna"
install -Dm644 "$source_root/README.org" "$root/share/doc/gna/README.org"
install -Dm644 "$source_root/NEWS.org" "$root/share/doc/gna/NEWS.org"
# The init examples travel as documents: a package that wrote a unit or a
# service file would be deciding how the user's session is supervised.
install -d "$root/share/doc/gna/contrib"
cp -R "$source_root/contrib/." "$root/share/doc/gna/contrib/"
# The two sounds Gná ships: `#:sound "chime"` is a name, and this is where a
# packaged daemon finds it.
install -d "$root/share/gna/sounds"
install -m644 "$source_root"/assets/sounds/*.wav "$root/share/gna/sounds/"
install -Dm644 "$source_root/assets/gna.svg" "$root/share/doc/gna/assets/gna.svg"
install -Dm644 "$source_root/LICENSE" "$root/share/licenses/gna/LICENSE"

printf 'installed gna to %s/bin/gna\n' "$root"
printf 'installed (gna config) to %s\n' "$root/share/guile/site/3.0/gna"
printf 'installed the shipped sounds to %s\n' "$root/share/gna/sounds"
printf 'start it where your session starts applications: gna owns\n'
printf 'org.freedesktop.Notifications, so nothing else may hold that name\n'
