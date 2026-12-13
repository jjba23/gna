// gna -- a notification daemon for the desktop
//
// SPDX-License-Identifier: MIT
// Copyright © Josep Bigorra <jjbigorra@gmail.com>

//! Gná's own Scheme configuration, read without a shell and without a
//! display: the language, the decoded settings, the errors a broken file
//! produces, and the `--print-config` answer a script can read.

use std::path::{Path, PathBuf};
use std::process::Command;

use gna::settings::{self, DEFAULT_MAX_HISTORY, DEFAULT_MAX_TOASTS, DEFAULT_TIMEOUT_MS, Settings};
use gna::{Style, SurfaceLayer, ToastPosition, VERSION};

fn write(directory: &Path, name: &str, body: &str) -> PathBuf {
    let path = directory.join(name);

    std::fs::write(&path, body).expect("write the settings file");

    path
}

fn main() {
    // One Guile runtime, started on this thread: that is why this test binary
    // has its own `main` instead of libtest's worker threads.
    settings::install().expect("Guile starts");

    let directory = tempfile::tempdir().expect("a temporary directory");

    // A complete configuration: every key, a stylesheet beside it, and a
    // comment to prove the file is Scheme and not a data format.
    write(
        directory.path(),
        "style.css",
        ".gna-panel { padding: 20px; }\n",
    );
    let config = write(
        directory.path(),
        "settings.scm",
        r##"
;; The centre's own look.
(use-modules (gna config))

(gna!
 #:style-css "style.css"
 #:foreground "#ebdbb2"
 #:background "#1d2021"
 #:accent "#83a598"
 #:border-color "rgba(235, 219, 178, 0.2)"
 #:radius 18
 #:opacity 0.9
 #:top-margin 26
 #:font "Iosevka"
 #:font-size "10pt"
 #:do-not-disturb? #t
 #:timeout 4000
 #:max-toasts 2
 #:toast-progress? #t
 #:max-history 42
 #:ephemeral? #t
 #:position 'bottom-center
 #:toast-width 520
 #:panel-width 460
 #:margin 16
 #:layer 'top
 #:output "eDP-1"
 #:sound "chime"
 #:sound-player "paplay"
 #:sound-min-interval 3000
 #:coalesce-window 500
 #:no-hud? #t
 #:hud-timeout 2000
 #:hud-size 160
 #:hud-position 'bottom-right
 #:rules (list (gna-rule #:app-name "notify-send"
                        #:summary "*build*"
                        #:ignore? #t)
              (gna-rule #:match-urgency 'critical
                        #:sticky? #t)
              (gna-rule #:app-name "Volume"
                        #:timeout 1200
                        #:transient? #t)))
"##,
    );
    let full = settings::load(&config).expect("the configuration is read");

    assert_eq!(full.style.foreground.as_deref(), Some("#ebdbb2"));
    assert_eq!(full.style.background.as_deref(), Some("#1d2021"));
    assert_eq!(full.style.accent.as_deref(), Some("#83a598"));
    assert_eq!(
        full.style.border_color.as_deref(),
        Some("rgba(235, 219, 178, 0.2)")
    );
    assert_eq!(full.style.radius, 18);
    assert_eq!(full.style.opacity, 0.9);
    assert_eq!(full.style.top_margin, 26);
    assert_eq!(full.style.font.as_deref(), Some("Iosevka"));
    assert_eq!(full.style.font_size.as_deref(), Some("10pt"));
    assert!(full.do_not_disturb);
    assert_eq!(full.timeout, 4000);
    assert_eq!(full.max_toasts, 2);
    // The countdown bar under a toast is asked for, never guessed: this file
    // is the only reason one is drawn.
    assert!(full.toast_progress);
    assert_eq!(full.max_history, 42);
    assert!(!full.persist);
    assert_eq!(full.position, ToastPosition::BottomCenter);
    assert_eq!(full.toast_width, 520);
    assert_eq!(full.panel_width, 460);
    assert_eq!(full.margin, 16);
    assert_eq!(full.layer, SurfaceLayer::Top);
    assert_eq!(full.output.as_deref(), Some("eDP-1"));
    // A shipped sound is found by name: the checkout's assets are on the
    // search path in a debug build, exactly as the Scheme module is.
    assert_eq!(full.sound.as_deref(), Some("chime"));
    // The name resolves to a file called chime.wav — the checkout's copy in a
    // development build, an installed one when this runs from a package build
    // root.  Asserting either path would make the test a report on the machine
    // it happens to run on, which is how a package build broke once.
    assert!(
        full.sound_file
            .as_deref()
            .is_some_and(|path| path.file_name() == Some("chime.wav".as_ref()) && path.is_file()),
        "{:?}",
        full.sound_file
    );
    assert_eq!(full.sound_player.as_deref(), Some("paplay"));
    assert_eq!(full.sound_min_interval, 3_000);
    assert_eq!(full.coalesce_window, 500);
    // The HUD is a keybinding's feedback, and a file can turn it off, resize
    // it, re-time it and move it to a corner of its own.
    assert!(!full.hud);
    assert_eq!(full.hud_timeout, 2_000);
    assert_eq!(full.hud_size, 160);
    assert_eq!(full.hud_position, ToastPosition::BottomRight);
    assert!(full.warnings.is_empty(), "{:?}", full.warnings);

    // Rules arrive in the order the file wrote them, criteria and decisions
    // both, and a rule that names no criterion matches everything.
    assert_eq!(full.rules.len(), 3);
    assert_eq!(
        full.rules[0]
            .app_name
            .as_ref()
            .map(|pattern| pattern.source()),
        Some("notify-send")
    );
    assert_eq!(
        full.rules[0]
            .summary
            .as_ref()
            .map(|pattern| pattern.source()),
        Some("*build*")
    );
    assert!(full.rules[0].ignore);
    assert_eq!(full.rules[1].match_urgency, Some(2));
    assert!(full.rules[1].sticky);
    assert_eq!(full.rules[2].timeout, Some(1_200));
    assert_eq!(full.rules[2].set_transient, Some(true));

    // `#:style-css` names a file beside the configuration, and its contents
    // are what the surfaces are painted with.
    assert_eq!(
        full.style_css,
        Some(directory.path().join("style.css")),
        "a relative stylesheet is relative to the file that named it"
    );
    assert_eq!(
        full.style.css.as_deref(),
        Some(".gna-panel { padding: 20px; }\n")
    );

    // A file that says nothing is today's defaults: no key at all, not even an
    // import of the language.
    let silent = write(directory.path(), "silent.scm", ";; nothing yet\n");

    assert_eq!(
        settings::load(&silent).expect("a silent file is the defaults"),
        Settings::default()
    );

    // A file that names one field leaves every other field alone, and `#f`
    // means "unset" rather than "off".
    let partial = write(
        directory.path(),
        "partial.scm",
        "(use-modules (gna config)) (gna! #:radius 4 #:foreground #f)",
    );
    let partial = settings::load(&partial).expect("a partial configuration is read");

    assert_eq!(partial.style.radius, 4);
    assert_eq!(partial.style.foreground.as_deref(), Some("#f2f0eb"));
    assert_eq!(partial.style.background.as_deref(), Some("#181b22"));
    assert_eq!(partial.timeout, DEFAULT_TIMEOUT_MS);
    assert_eq!(partial.max_toasts, DEFAULT_MAX_TOASTS);
    assert_eq!(partial.max_history, DEFAULT_MAX_HISTORY);
    assert!(partial.persist);
    assert_eq!(partial.position, ToastPosition::TopRight);

    // A key the language does not know is ignored, because a newer
    // configuration must still load here.
    let extended = write(
        directory.path(),
        "extended.scm",
        "(use-modules (gna config)) (gna! #:accent \"#fabd2f\" #:future-field 1)",
    );
    let extended = settings::load(&extended).expect("an unknown keyword is ignored");

    assert_eq!(extended.style.accent.as_deref(), Some("#fabd2f"));

    // A value that cannot be used is a warning, not a failed read.
    let unusable = write(
        directory.path(),
        "unusable.scm",
        "(use-modules (gna config)) (gna! #:position 'middle #:radius \"wide\")",
    );
    let unusable = settings::load(&unusable).expect("a wrong value does not fail the read");

    assert_eq!(unusable.position, ToastPosition::TopRight);
    assert_eq!(unusable.style.radius, Style::default().radius);
    assert_eq!(unusable.warnings.len(), 2);

    // A file that raises is an error the caller reports: the daemon then keeps
    // what it has.
    let broken = write(
        directory.path(),
        "broken.scm",
        "(use-modules (gna config)) (gna! #:max-toasts",
    );

    assert!(settings::load(&broken).is_err());

    // A missing file is the defaults, not an error.
    assert_eq!(
        settings::load(&directory.path().join("absent.scm"))
            .expect("a missing file is the defaults"),
        Settings::default()
    );

    // The same three cases through the program itself, with no display: this
    // is what a script or a bug report runs.
    let binary = env!("CARGO_BIN_EXE_gna");

    let full_run = Command::new(binary)
        .args(["--print-config", "--config"])
        .arg(&config)
        .output()
        .expect("run gna --print-config");
    let printed = String::from_utf8_lossy(&full_run.stdout).into_owned();

    assert!(
        full_run.status.success(),
        "a full file prints its settings: {}",
        String::from_utf8_lossy(&full_run.stderr)
    );
    assert!(printed.starts_with(&format!("gna {VERSION} settings\n")));
    assert!(printed.contains(&format!("config: {}\n", config.display())));
    assert!(printed.contains(&format!(
        "style-css: {}\n",
        directory.path().join("style.css").display()
    )));
    assert!(printed.contains("foreground: #ebdbb2\n"));
    assert!(printed.contains("radius: 18\n"));
    assert!(printed.contains("do-not-disturb: true\n"));
    assert!(printed.contains("timeout: 4000\n"));
    assert!(printed.contains("max-toasts: 2\n"));
    assert!(printed.contains("toast-progress: true\n"));
    assert!(printed.contains("max-history: 42\n"));
    assert!(printed.contains("persist: false\n"));
    assert!(printed.contains("history-file: -\n"));
    assert!(printed.contains("position: bottom-center\n"));
    assert!(printed.contains("toast-width: 520\n"));
    assert!(printed.contains("panel-width: 460\n"));
    assert!(printed.contains("margin: 16\n"));
    assert!(printed.contains("layer: top\n"));
    assert!(printed.contains("output: eDP-1\n"));
    assert!(printed.contains("chime.wav\n"));
    assert!(printed.contains("sound-player: paplay\n"));
    assert!(printed.contains("sound-min-interval: 3000\n"));
    assert!(printed.contains("coalesce-window: 500\n"));
    assert!(printed.contains("hud: false\n"));
    assert!(printed.contains("hud-timeout: 2000\n"));
    assert!(printed.contains("hud-size: 160\n"));
    assert!(printed.contains("hud-position: bottom-right\n"));
    assert!(printed.contains("rules: 3\n"));
    assert!(printed.contains("rule 1: app-name=\"notify-send\" summary=\"*build*\" => ignore\n"));
    assert!(printed.contains("rule 2: match-urgency=critical => sticky\n"));
    assert!(printed.contains("rule 3: app-name=\"Volume\" => timeout 1200, transient true\n"));

    let missing_run = Command::new(binary)
        .args(["--print-config", "--config"])
        .arg(directory.path().join("absent.scm"))
        .output()
        .expect("run gna --print-config on a missing file");
    let printed = String::from_utf8_lossy(&missing_run.stdout).into_owned();

    assert!(missing_run.status.success());
    assert!(printed.contains("foreground: #f2f0eb\n"));
    assert!(printed.contains(&format!("timeout: {DEFAULT_TIMEOUT_MS}\n")));
    assert!(printed.contains(&format!("max-toasts: {DEFAULT_MAX_TOASTS}\n")));
    assert!(printed.contains("toast-progress: false\n"));
    assert!(printed.contains(&format!("max-history: {DEFAULT_MAX_HISTORY}\n")));
    assert!(printed.contains("persist: true\n"));
    assert!(printed.contains("position: top-right\n"));

    let broken_run = Command::new(binary)
        .args(["--print-config", "--config"])
        .arg(&broken)
        .output()
        .expect("run gna --print-config on a broken file");

    assert_eq!(broken_run.status.code(), Some(2));
    assert!(
        String::from_utf8_lossy(&broken_run.stderr).contains("could not read"),
        "a broken file is reported"
    );
    // The defaults are still printed: they are what the daemon would use.
    assert!(String::from_utf8_lossy(&broken_run.stdout).contains("position: top-right\n"));

    // A command-line stylesheet beats the configured one, and still does when
    // the configuration names its own.
    let cli_css = directory.path().join("cli.css");

    std::fs::write(&cli_css, ".gna-panel { padding: 2px; }\n").expect("write the CLI stylesheet");

    let styled_run = Command::new(binary)
        .args(["--print-config", "--style-css"])
        .arg(&cli_css)
        .args(["--config"])
        .arg(&config)
        .output()
        .expect("run gna --print-config with a stylesheet");

    assert!(styled_run.status.success());
    assert!(
        String::from_utf8_lossy(&styled_run.stdout)
            .contains(&format!("style-css: {}\n", cli_css.display()))
    );

    println!("gna config: ok");
}
