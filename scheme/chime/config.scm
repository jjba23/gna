;; chime -- a notification daemon for the desktop
;;
;; SPDX-License-Identifier: MIT
;; Copyright © Josep Bigorra <jjbigorra@gmail.com>

;; The daemon's own settings language.
;;
;; A program reads its own configuration; it does not ask a shell to
;; evaluate one for it.  A settings file is Scheme that imports this module
;; and says how the daemon should behave:
;;
;;   (use-modules (chime config))
;;
;;   (chime!
;;    #:style-css "style.css"
;;    #:background "#181b22"
;;    #:position 'bottom-left
;;    #:max-toasts 3)
;;
;; Every option has the same name and default the Rust `Settings` type has, so
;; a field a settings file omits is the field `Settings::default` would have
;; produced.  `#f` means "unset" for a value the daemon inherits, a key this
;; page does not know still reaches the reader (and is ignored), and a file
;; that says nothing at all gets today's defaults.

(define-module (chime config)
  #:export (chime!
            chime-settings
            chime-reset!))

;; The settings this configuration describes, as the alist the Rust reader
;; decodes.  `#f` until `chime!` is called, which is what "the file says
;; nothing" looks like from here.
(define *settings* #f)

;; Forget what a previous settings file said.  The reader calls this before it
;; evaluates a file, so a save that removes a line falls back to the default
;; rather than keeping the value the last save had.
(define (chime-reset!)
  (set! *settings* #f)
  *settings*)

;; The entry point: how this configuration wants the daemon to look and
;; behave.  It returns the alist and remembers it for `(chime-settings)`.
(define* (chime! #:key
                 ;; The stylesheet this configuration adds to the generated
                 ;; one.  A relative path is relative to this file.
                 (style-css #f)
                 ;; The palette and material of every Chime surface.
                 (foreground #f)
                 (background #f)
                 (accent #f)
                 (border-color #f)
                 (radius #f)
                 (opacity #f)
                 (top-margin #f)
                 (font #f)
                 (font-size #f)
                 ;; The centre's own behaviour.
                 (do-not-disturb? #f)
                 (timeout #f)
                 (max-toasts #f)
                 (position #f)
                 #:allow-other-keys)
  (set! *settings*
        (list (cons 'style-css style-css)
              (cons 'foreground foreground)
              (cons 'background background)
              (cons 'accent accent)
              (cons 'border-color border-color)
              (cons 'radius radius)
              (cons 'opacity opacity)
              (cons 'top-margin top-margin)
              (cons 'font font)
              (cons 'font-size font-size)
              (cons 'do-not-disturb? do-not-disturb?)
              (cons 'timeout timeout)
              (cons 'max-toasts max-toasts)
              (cons 'position position)))
  *settings*)

;; What the Rust reader asks for: the alist, or the empty list when the file
;; configured nothing.
(define (chime-settings)
  (or *settings* '()))
