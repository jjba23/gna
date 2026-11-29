;; chime -- a notification daemon for the desktop
;;
;; SPDX-License-Identifier: MIT

(use-modules (guix packages)
             (gnu)
             (gnu packages)
             (gnu packages gtk)
             (gnu packages guile)
             (gnu packages pkg-config)
             (gnu packages rust)
             (gnu packages commencement))

(packages->manifest
 (list (list rust "out")
       (list rust "cargo")
       (list rust "tools")
       (list rust "rust-src")
       gcc-toolchain
       pkg-config
       gtk
       gtk4-layer-shell
       wayland
       guile-3.0
       coreutils
       util-linux))
