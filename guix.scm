;; gna -- a notification daemon for the desktop
;;
;; SPDX-License-Identifier: MIT
;; Copyright ?? Josep Bigorra <jjbigorra@gmail.com>

(use-modules (guix packages)
             (guix gexp)
             (guix git-download)
             (guix import crate)
             (guix build-system cargo)
             ((guix licenses)
              #:prefix license:)
             (gnu packages guile)
             (gnu packages gtk)
             (gnu packages pkg-config))

(define %source-dir
  (dirname (current-filename)))

(define-public gna
  (package
    (name "gna")
    (version "0.9.0")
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
               (invoke "cargo" "test" "--locked"))))
         (replace 'install
           (lambda* (#:key outputs #:allow-other-keys)
             (let ((out (assoc-ref outputs "out")))
               (install-file "target/release/gna"
                             (string-append out "/bin"))
               ;; The settings language, where `scheme_paths` looks for it.
               (copy-recursively "scheme/gna"
                                 (string-append out
                                                "/share/guile/site/3.0/gna"))
               (install-file "README.org"
                             (string-append out "/share/doc/gna"))
               (install-file "NEWS.org"
                             (string-append out "/share/doc/gna"))
               (copy-recursively "contrib"
                                 (string-append out
                                                "/share/doc/gna/contrib"))
               (copy-recursively "assets/sounds"
                                 (string-append out "/share/gna/sounds"))
               (install-file "assets/gna.svg"
                             (string-append out "/share/doc/gna/assets"))
               (install-file "LICENSE"
                             (string-append out "/share/licenses/gna"))))))))
    (native-inputs (list pkg-config))
    (inputs
     (append
      (cargo-inputs-from-lockfile "Cargo.lock")
      (list gtk gtk4-layer-shell wayland guile-3.0)))
    (home-page "https://github.com/jjba23/gna")
    (synopsis "Standalone notification daemon and centre for GTK4 desktops")
    (description
     "Gn?? owns the desktop notification service, stores history, groups it
by application, draws transient toasts and opens a notification centre.  It is
a program with no dependency on a shell or a bar: it reads its own Scheme
settings with libguile.")
    (license license:expat)))

gna
