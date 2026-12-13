;; gna -- a notification daemon for the desktop
;;
;; SPDX-License-Identifier: MIT
;; Copyright © Josep Bigorra <jjbigorra@gmail.com>

;; The daemon's own settings language.
;;
;; A program reads its own configuration; it does not ask a shell to
;; evaluate one for it.  A settings file is Scheme that imports this module
;; and says how the daemon should behave:
;;
;;   (use-modules (gna config))
;;
;;   (gna!
;;    #:style-css "style.css"
;;    #:background "#181b22"
;;    #:position 'bottom-left
;;    #:max-toasts 3
;;    #:max-history 100)
;;
;;   ; keep history in memory only, never on disk
;;   (gna! #:ephemeral? #t)
;;
;; Every option has the same name and default the Rust `Settings` type has, so
;; a field a settings file omits is the field `Settings::default` would have
;; produced.  `#f` means "unset" for a value the daemon inherits, a key this
;; page does not know still reaches the reader (and is ignored), and a file
;; that says nothing at all gets today's defaults.

(define-module (gna config)
  #:export (gna!
            gna-rule
            gna-settings
            gna-reset!))

;; The settings this configuration describes, as the alist the Rust reader
;; decodes.  `#f` until `gna!` is called, which is what "the file says
;; nothing" looks like from here.
(define *settings* #f)

;; Forget what a previous settings file said.  The reader calls this before it
;; evaluates a file, so a save that removes a line falls back to the default
;; rather than keeping the value the last save had.
(define (gna-reset!)
  (set! *settings* #f)
  *settings*)

;; One rule: the criteria a notification must meet, and what to do with the
;; ones that do.  Every criterion that is set must match (they are ANDed); a
;; rule with no criteria matches every notification, which is how a file sets a
;; daemon-wide default.
;;
;; Text is matched with shell-style globs and without case: `*` is any run of
;; characters, `?` one.  `#f` means "unset", so a criterion is only ever
;; present-or-absent; that is why the boolean filters are spelled
;; `#:match-transient?` and `#:match-actionable?` rather than sharing a name
;; with the decision that sets them.
(define* (gna-rule #:key
                   ;; What it applies to.
                   (app-name #f)
                   (desktop-entry #f)
                   (summary #f)
                   (body #f)
                   (category #f)
                   (match-urgency #f)
                   (match-transient? #f)
                   (match-actionable? #f)
                   ;; What it decides.
                   (ignore? #f)
                   (timeout #f)
                   (urgency #f)
                   (transient? #f)
                   (sticky? #f)
                   (sound #f)
                   (mute? #f)
                   #:allow-other-keys)
  (list (cons 'app-name app-name)
        (cons 'desktop-entry desktop-entry)
        (cons 'summary summary)
        (cons 'body body)
        (cons 'category category)
        (cons 'match-urgency match-urgency)
        (cons 'match-transient? match-transient?)
        (cons 'match-actionable? match-actionable?)
        (cons 'ignore? ignore?)
        (cons 'timeout timeout)
        (cons 'urgency urgency)
        (cons 'transient? transient?)
        (cons 'sticky? sticky?)
        (cons 'sound sound)
        (cons 'mute? mute?)))

;; The entry point: how this configuration wants the daemon to look and
;; behave.  It returns the alist and remembers it for `(gna-settings)`.
(define* (gna! #:key
               ;; The stylesheet this configuration adds to the generated
               ;; one.  A relative path is relative to this file.
               (style-css #f)
               ;; The palette and material of every Gná surface.
               (foreground #f)
               (background #f)
               (accent #f)
               (border-color #f)
               (radius #f)
               (opacity #f)
               (top-margin #f)
               (font #f)
               (font-size #f)
               ;; The layout of the two surfaces: how wide they are, how far
               ;; from the edge they sit, which layer they ask for, and which
               ;; monitor they are drawn on (a connector name such as "eDP-1").
               (toast-width #f)
               (panel-width #f)
               (margin #f)
               (layer #f)
               (output #f)
               ;; Sound: a file or the name of a shipped sound, the player that
               ;; should run it, how long between two sounds, and how long two
               ;; identical notifications fold into one.
               (sound #f)
               (sound-player #f)
               (sound-min-interval #f)
               (coalesce-window #f)
               ;; The HUD: the small square card a brightness or volume key
               ;; asks for.  `#:no-hud? #t` turns every one of them off,
               ;; including the daemon's own do-not-disturb and reload cards.
               ;; It is a positive switch for the same reason `#:ephemeral?`
               ;; is: `#f` already means "unset" in this language.
               (no-hud? #f)
               (hud-timeout #f)
               (hud-size #f)
               (hud-position #f)
               ;; The centre's own behaviour.
               (do-not-disturb? #f)
               (timeout #f)
               (max-toasts #f)
               ;; The thin bar under a timed toast that counts its lifetime
               ;; down.  Off unless asked for: `#:toast-progress? #t` is the
               ;; only way to one.
               (toast-progress? #f)
               ;; How much history the centre keeps, and whether it survives a
               ;; restart in $XDG_STATE_HOME/gna/history.ini.  Persistence is
               ;; on by default; `#:ephemeral? #t` keeps the history in memory
               ;; only, because `#f` already means "unset" in this language.
               (max-history #f)
               (ephemeral? #f)
               (position #f)
               ;; The rules a notification is measured against before it is
               ;; stored, in the order they are listed.
               (rules #f)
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
              (cons 'toast-width toast-width)
              (cons 'panel-width panel-width)
              (cons 'margin margin)
              (cons 'layer layer)
              (cons 'output output)
              (cons 'sound sound)
              (cons 'sound-player sound-player)
              (cons 'sound-min-interval sound-min-interval)
              (cons 'coalesce-window coalesce-window)
              (cons 'no-hud? no-hud?)
              (cons 'hud-timeout hud-timeout)
              (cons 'hud-size hud-size)
              (cons 'hud-position hud-position)
              (cons 'do-not-disturb? do-not-disturb?)
              (cons 'timeout timeout)
              (cons 'max-toasts max-toasts)
              (cons 'toast-progress? toast-progress?)
              (cons 'max-history max-history)
              (cons 'ephemeral? ephemeral?)
              (cons 'position position)
              (cons 'rules rules)))
  *settings*)

;; What the Rust reader asks for: the alist, or the empty list when the file
;; configured nothing.
(define (gna-settings)
  (or *settings* '()))
