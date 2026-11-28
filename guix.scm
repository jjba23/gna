;; chime -- a notification daemon for the desktop
;;
;; SPDX-License-Identifier: MIT
;; Copyright © Josep Bigorra <jjbigorra@gmail.com>

(use-modules (guix packages)
             (guix gexp)
             (guix git-download)
             (guix import crate)
             (guix build-system cargo)
             ((guix licenses)
              #:prefix license:)
             (gnu packages gtk)
             (gnu packages pkg-config))

(define %source-dir
  (dirname (current-filename)))

(define-public chime
  (package
    (name "chime")
    (version "0.1.0")
    (source
     (local-file %source-dir
                 #:recursive? #t
                 #:select? (git-predicate %source-dir)))
    (build-system cargo-build-system)
    (arguments
     '(#:cargo-package-crates '()
       #:install-source? #f
       #:tests? #t
       #:phases
       (modify-phases %standard-phases
         (replace 'check
           (lambda* (#:key tests? #:allow-other-keys)
             (when tests?
               (setenv "HOME" (getcwd))
               (setenv "XDG_RUNTIME_DIR" (getcwd))
               (invoke "cargo" "test" "--locked")))))))
    (native-inputs (list pkg-config))
    (inputs
     (append
      (cargo-inputs-from-lockfile "Cargo.lock")
      (list gtk gtk4-layer-shell wayland)))
    (home-page "https://github.com/jjba23/chime")
    (synopsis "Standalone notification daemon and centre")
    (description
     "Chime owns the desktop notification service, stores history, groups it
by application, draws transient toasts and opens a notification centre.  It is
a program with no dependency on a shell or a bar.")
    (license license:expat)))

chime
