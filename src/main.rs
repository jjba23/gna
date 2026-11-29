// chime -- a notification daemon for the desktop
//
// SPDX-License-Identifier: MIT
// Copyright © Josep Bigorra <jjbigorra@gmail.com>

//! Chime's command line and GTK application.
//!
//! The process is a single-instance GApplication.  A later `chime --show` is
//! forwarded to the running daemon through the command-line signal, so the
//! notification centre has one owner and one history.
//!
//! The daemon configures itself: libguile evaluates
//! `$XDG_CONFIG_HOME/chime/settings.scm` (or `--config PATH`) and the settings
//! it produces decide the palette, the stylesheet and the centre's behaviour.
//! A flag still works and still wins, so an old shell invocation behaves as it
//! did; a save of the file is picked up by a watch, so a running daemon changes
//! its look without a restart.

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use gtk::gio;
use gtk::prelude::*;
use gtk4 as gtk;

use chime::settings::{self, Settings};
use chime::{NotificationCenter, NotificationService, VERSION};

const HELP: &str = "\
chime -- a notification daemon for the desktop

Usage: chime [OPTIONS]

  --show             Start the daemon with the notification centre open
  --toggle           Start it and toggle the centre
  --config PATH      Read this Scheme settings file
                     (default: $XDG_CONFIG_HOME/chime/settings.scm)
  --print-config     Print the resolved settings and exit; no display needed
  --style-css FILE   Read extra stylesheet from FILE; beats the configured one
  -h, --help         Show this help
  -V, --version      Show the version

Chime reads its own settings with libguile.  A file that says nothing gets the
built-in palette, a file that raises is reported and the daemon keeps what it
had, and a save is reloaded while the daemon stays resident.
";

#[derive(Debug, Clone, PartialEq, Eq, Default)]
struct Options {
    show: bool,
    toggle: bool,
    /// The settings file this command line names, if it names one at all: a
    /// forwarded `chime --show` must not take the daemon away from the file it
    /// was started with.
    config: Option<PathBuf>,
    print_config: bool,
    style_css: Option<StyleSheet>,
}

/// A `--style-css` file, read once so a bad path is still the usage error it
/// has always been.
#[derive(Debug, Clone, PartialEq, Eq)]
struct StyleSheet {
    path: PathBuf,
    css: String,
}

thread_local! {
    static SERVICE: RefCell<Option<NotificationService>> = const { RefCell::new(None) };
    static CENTER: RefCell<Option<NotificationCenter>> = const { RefCell::new(None) };
    static HOLD: RefCell<Option<gio::ApplicationHoldGuard>> = const { RefCell::new(None) };
    /// The settings in force.  `None` before the first read, which is the same
    /// as the defaults.
    static SETTINGS: RefCell<Option<Settings>> = const { RefCell::new(None) };
    /// The settings file the daemon reads and watches.
    static CONFIG: RefCell<Option<PathBuf>> = const { RefCell::new(None) };
    /// The file watches, kept alive for as long as the daemon runs: dropping a
    /// monitor is what stops it.
    static CONFIG_WATCH: RefCell<Vec<gio::FileMonitor>> = const { RefCell::new(Vec::new()) };
    /// The paths those watches cover, so a reload does not rebuild them.
    static WATCHED: RefCell<Vec<PathBuf>> = const { RefCell::new(Vec::new()) };
    /// A `--style-css` from any command line, re-applied on every load so it
    /// keeps beating the configured stylesheet.
    static CLI_CSS: RefCell<Option<StyleSheet>> = const { RefCell::new(None) };
    /// The last read failure reported, so one save is not reported per event.
    static LAST_ERROR: RefCell<Option<String>> = const { RefCell::new(None) };
    static PENDING_SHOW: Cell<bool> = const { Cell::new(false) };
    static PENDING_TOGGLE: Cell<bool> = const { Cell::new(false) };
}

fn main() -> ExitCode {
    let arguments: Vec<String> = std::env::args().skip(1).collect();

    if arguments
        .iter()
        .any(|argument| argument == "-h" || argument == "--help")
    {
        print!("{HELP}");

        return ExitCode::SUCCESS;
    }

    if arguments
        .iter()
        .any(|argument| argument == "-V" || argument == "--version")
    {
        println!("chime {VERSION}");

        return ExitCode::SUCCESS;
    }

    let options = match parse_options(&arguments) {
        Ok(options) => options,
        Err(message) => return usage_error(&message),
    };

    // `--print-config` answers from the same reader the daemon uses, and
    // returns before GTK is started: it needs no display and no bus.
    if options.print_config {
        return print_config(&options);
    }

    let application = gtk::Application::builder()
        .application_id("org.jointhefreeworld.chime")
        .flags(gio::ApplicationFlags::HANDLES_COMMAND_LINE)
        .build();

    application.connect_command_line(|application, command_line| {
        let arguments: Vec<String> = command_line
            .arguments()
            .into_iter()
            .skip(1)
            .map(|argument| argument.to_string_lossy().into_owned())
            .collect();

        let options = match parse_options(&arguments) {
            Ok(options) => options,
            Err(message) => {
                eprintln!("chime: {message}; try --help");

                return 2.into();
            }
        };

        PENDING_SHOW.with(|pending| pending.set(options.show));
        PENDING_TOGGLE.with(|pending| pending.set(options.toggle));

        // The stylesheet override goes in first so that the read below already
        // applies it.
        if let Some(stylesheet) = options.style_css.clone() {
            CLI_CSS.with(|slot| *slot.borrow_mut() = Some(stylesheet));
        }

        // A later invocation may name another settings file; the daemon then
        // reads and watches that one instead.  An invocation that names none
        // keeps the file the daemon was started with.
        let switched = use_config(&named_config(&options));

        // The file did not change, but a stylesheet on this command line did.
        if options.style_css.is_some() && !switched {
            reload_settings();
        }

        application.activate();

        0.into()
    });

    application.connect_activate(activate);

    let _ = application.run();

    ExitCode::SUCCESS
}

fn parse_options(arguments: &[String]) -> Result<Options, String> {
    let mut options = Options::default();
    let mut args = arguments.iter();

    while let Some(argument) = args.next() {
        match argument.as_str() {
            "--show" => options.show = true,
            "--toggle" => options.toggle = true,
            "--print-config" => options.print_config = true,
            "--config" => {
                let path = args
                    .next()
                    .ok_or_else(|| "--config needs a path".to_owned())?;

                options.config = Some(PathBuf::from(path));
            }
            "--style-css" => {
                let path = args
                    .next()
                    .ok_or_else(|| "--style-css needs a file".to_owned())?;
                let css =
                    std::fs::read_to_string(path).map_err(|error| format!("{path}: {error}"))?;

                options.style_css = Some(StyleSheet {
                    path: PathBuf::from(path),
                    css,
                });
            }
            "-h" | "--help" | "-V" | "--version" => {}
            other => return Err(format!("unknown option '{other}'")),
        }
    }

    Ok(options)
}

// ---------------------------------------------------------------------------
// Settings
// ---------------------------------------------------------------------------

/// The settings file a command line asks for: the one it names, or the one the
/// daemon is already reading, or the default.
fn named_config(options: &Options) -> PathBuf {
    if let Some(path) = options.config.clone() {
        return path;
    }

    CONFIG
        .with(|current| current.borrow().clone())
        .unwrap_or_else(settings::default_config_path)
}

/// The settings in force, or the defaults before the first read.
fn current_settings() -> Settings {
    SETTINGS
        .with(|slot| slot.borrow().clone())
        .unwrap_or_default()
}

/// Point the daemon at `path` and watch it.  Answer whether this switched the
/// file, because a caller with a new stylesheet has to reload the old one.
fn use_config(path: &Path) -> bool {
    let switched = CONFIG.with(|current| {
        let mut current = current.borrow_mut();

        if current.as_deref() == Some(path) {
            return false;
        }

        *current = Some(path.to_owned());

        true
    });

    if switched {
        reload_settings();
        watch_config();
    }

    switched
}

/// Read the settings file and apply it.  A file that cannot be read is
/// reported and what the daemon already had stays in force, so a half-written
/// save never takes the look -- or the notifications -- away.
fn reload_settings() {
    let Some(path) = CONFIG.with(|current| current.borrow().clone()) else {
        apply_settings(current_settings());

        return;
    };

    match settings::load(&path) {
        Ok(settings) => {
            LAST_ERROR.with(|last| *last.borrow_mut() = None);

            if apply_settings(settings) {
                eprintln!("chime: settings from {}", path.display());
                // The stylesheet the settings name may be a different file than
                // the one being watched, so the set of watches follows it.
                watch_config();
            }
        }
        Err(message) => {
            report_once(&format!("{message}; keeping the previous settings"));
            apply_settings(current_settings());
        }
    }
}

/// Put `settings` in force: report what could not be used, then hand the parts
/// to the service and the centre that own them.  Answer whether anything
/// actually changed: a file watch reports one save as several events, and only
/// the first of them is worth a repaint or a log line.
fn apply_settings(mut settings: Settings) -> bool {
    if let Some(stylesheet) = CLI_CSS.with(|slot| slot.borrow().clone()) {
        settings.set_style_css(stylesheet.path, stylesheet.css);
    }

    // Reported only when the settings actually change, so one save does not
    // repeat the same warning per file event.
    let warnings = std::mem::take(&mut settings.warnings);
    let changed = SETTINGS.with(|slot| {
        let mut slot = slot.borrow_mut();

        if slot.as_ref() == Some(&settings) {
            return false;
        }

        *slot = Some(settings.clone());

        true
    });

    if !changed {
        return false;
    }

    for warning in warnings {
        eprintln!("chime: {warning}");
    }

    if let Some(service) = SERVICE.with(|slot| slot.borrow().clone()) {
        service.set_default_timeout(settings.timeout);
    }

    if let Some(center) = CENTER.with(|slot| slot.borrow().clone()) {
        center.apply_settings(&settings);
    }

    true
}

/// Report a message that arrives once per file event once.  A save reaches the
/// watch as several notifications, and the same error three times is noise.
fn report_once(message: &str) {
    let repeated = LAST_ERROR.with(|last| {
        let mut last = last.borrow_mut();

        if last.as_deref() == Some(message) {
            return true;
        }

        *last = Some(message.to_owned());

        false
    });

    if !repeated {
        eprintln!("chime: {message}");
    }
}

/// Watch the settings file and the stylesheet it names.  A save that lands as a
/// rename still arrives as a change to the file, and a broken save is reported
/// by the read that follows it.
///
/// The set of watches is only rebuilt when it actually changes: a reload
/// usually arrives from one of these monitors, and churning them on every save
/// would make each event a new event.
fn watch_config() {
    let mut paths: Vec<PathBuf> = Vec::new();

    if let Some(path) = CONFIG.with(|current| current.borrow().clone()) {
        paths.push(path);
    }

    if let Some(stylesheet) = current_settings().style_css
        && !paths.contains(&stylesheet)
    {
        paths.push(stylesheet);
    }

    paths.retain(|path| path.is_file());

    if WATCHED.with(|watched| *watched.borrow() == paths) {
        return;
    }

    let mut monitors = Vec::new();

    for path in &paths {
        let file = gio::File::for_path(path);
        let monitor =
            match file.monitor_file(gio::FileMonitorFlags::NONE, None::<&gio::Cancellable>) {
                Ok(monitor) => monitor,
                Err(error) => {
                    eprintln!(
                        "chime: cannot watch {}: {error}; a save needs a restart",
                        path.display()
                    );

                    continue;
                }
            };

        monitor.connect_changed(|_, _, _, _| reload_settings());
        monitors.push(monitor);
    }

    CONFIG_WATCH.with(|slot| *slot.borrow_mut() = monitors);
    WATCHED.with(|watched| *watched.borrow_mut() = paths);
}

/// The `--print-config` half: the settings the daemon would run with, one key
/// per line, from the file, a style file and the defaults in that order.
fn print_config(options: &Options) -> ExitCode {
    let config = named_config(options);
    let mut broken = false;
    let mut settings = match settings::load(&config) {
        Ok(settings) => settings,
        Err(message) => {
            eprintln!("chime: {message}");

            broken = true;

            Settings::default()
        }
    };

    if let Some(stylesheet) = options.style_css.clone() {
        settings.set_style_css(stylesheet.path, stylesheet.css);
    }

    for warning in &settings.warnings {
        eprintln!("chime: {warning}");
    }

    print!("{}", settings.render(&config));

    if broken {
        ExitCode::from(2)
    } else {
        ExitCode::SUCCESS
    }
}

// ---------------------------------------------------------------------------
// The daemon
// ---------------------------------------------------------------------------

fn activate(application: &gtk::Application) {
    let show = PENDING_SHOW.with(|pending| pending.replace(false));
    let toggle = PENDING_TOGGLE.with(|pending| pending.replace(false));

    let existing = CENTER.with(|slot| slot.borrow().clone());

    if let Some(center) = existing {
        if show {
            center.show();
        } else if toggle {
            center.toggle();
        }

        return;
    }

    let settings = current_settings();
    let service = NotificationService::new();

    service.start();
    service.set_default_timeout(settings.timeout);
    service.set_dnd(settings.do_not_disturb);
    NotificationService::install(Some(service.clone()));
    SERVICE.with(|slot| *slot.borrow_mut() = Some(service.clone()));

    let center = NotificationCenter::new(application, &service, &settings);

    NotificationCenter::install(Some(center.clone()));
    CENTER.with(|slot| *slot.borrow_mut() = Some(center.clone()));

    if show {
        center.show();
    } else if toggle {
        center.toggle();
    }

    HOLD.with(|slot| *slot.borrow_mut() = Some(application.hold()));
}

fn usage_error(message: &str) -> ExitCode {
    eprintln!("chime: {message}; try --help");

    ExitCode::from(2)
}
