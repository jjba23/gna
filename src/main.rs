// gna -- a notification daemon for the desktop
//
// SPDX-License-Identifier: MIT
// Copyright © Josep Bigorra <jjbigorra@gmail.com>

//! Gná's command line and GTK application.
//!
//! The process is a single-instance GApplication.  A later `gna --show` is
//! forwarded to the running daemon through the command-line signal, so the
//! notification centre has one owner and one history.
//!
//! The daemon configures itself: libguile evaluates
//! `$XDG_CONFIG_HOME/gna/settings.scm` (or `--config PATH`) and the settings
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

use gna::history;
use gna::hud::{self, Hud, HudSurface};
use gna::notifications::{NotificationEvent, NotificationEventSubscription};
use gna::settings::{self, Settings};
use gna::{NotificationCenter, NotificationService, VERSION, control};

const HELP: &str = "\
gna -- a notification daemon for the desktop

Usage: gna [OPTIONS]

  --show             Start the daemon with the notification centre open
  --toggle           Start it and toggle the centre
  --config PATH      Read this Scheme settings file
                     (default: $XDG_CONFIG_HOME/gna/settings.scm)
  --print-config     Print the resolved settings and exit; no display needed
  --style-css FILE   Read extra stylesheet from FILE; beats the configured one
  -h, --help         Show this help
  -V, --version      Show the version

Control the daemon that is already running (no display, no second daemon):

  --dnd on|off|toggle  Set, clear or toggle do-not-disturb
  --dismiss ID         Close one notification
  --close-all          Close every notification
  --restore            Show the newest notification in the corner again
  --count              Print \"total unread\" for the running daemon
  --list               Print the running daemon's notifications as JSON
  --reload             Re-read the settings file in the running daemon

  --hud KIND [LEVEL] [DETAIL]  Show an on-screen HUD for a keybinding:
                     KIND is brightness, volume, microphone, backlight, dnd
                     or any other word, LEVEL is 0-100, mute or unmute,
                     and DETAIL is a line under the name (\"AirPods\").

Gná reads its own settings with libguile.  A file that says nothing gets the
built-in palette, a file that raises is reported and the daemon keeps what it
had, and a save is reloaded while the daemon stays resident.
";

#[derive(Debug, Clone, PartialEq, Eq, Default)]
struct Options {
    show: bool,
    toggle: bool,
    /// The settings file this command line names, if it names one at all: a
    /// forwarded `gna --show` must not take the daemon away from the file it
    /// was started with.
    config: Option<PathBuf>,
    print_config: bool,
    style_css: Option<StyleSheet>,
    /// One command for the daemon that is already running, when the command line
    /// is one of those.  They are answered over D-Bus rather than forwarded
    /// through the application: a `--count` has to print, and an activation
    /// cannot reply.
    control: Option<ControlCommand>,
}

/// The control commands the command line offers, mirroring the control
/// interface one for one.
#[derive(Debug, Clone, PartialEq, Eq)]
enum ControlCommand {
    Dnd(DndMode),
    Dismiss(u32),
    CloseAll,
    Restore,
    Count,
    List,
    Reload,
    /// One HUD, already read from the command line: the control interface
    /// carries it as `ShowHud(s i s b)`.
    Hud(Hud),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DndMode {
    On,
    Off,
    Toggle,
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
    /// Whether the history is written to disk.  Saves are synchronous: the
    /// file is small and a logout must not lose the latest notification.
    static HISTORY_ENABLED: Cell<bool> = const { Cell::new(true) };
    static HISTORY_SUB: RefCell<Option<NotificationEventSubscription>> = const { RefCell::new(None) };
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
        println!("gna {VERSION}");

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

    // A control command talks to the daemon that is already running.  It does
    // not start one and does not open a display connection.
    if let Some(command) = &options.control {
        return run_control(command);
    }

    let application = gtk::Application::builder()
        .application_id("org.jointhefreeworld.gna")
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
                eprintln!("gna: {message}; try --help");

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
    let mut args = arguments.iter().peekable();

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
            "--dnd" => {
                let mode = args
                    .next()
                    .ok_or_else(|| "--dnd needs on, off or toggle".to_owned())?;
                let mode = match mode.as_str() {
                    "on" | "true" | "1" => DndMode::On,
                    "off" | "false" | "0" => DndMode::Off,
                    "toggle" => DndMode::Toggle,
                    other => {
                        return Err(format!("--dnd wants on, off or toggle (got '{other}')"));
                    }
                };

                options.control = Some(ControlCommand::Dnd(mode));
            }
            "--dismiss" => {
                let id = args
                    .next()
                    .ok_or_else(|| "--dismiss needs a notification id".to_owned())?;
                let id = id
                    .parse::<u32>()
                    .map_err(|_| format!("--dismiss wants a whole number (got '{id}')"))?;

                options.control = Some(ControlCommand::Dismiss(id));
            }
            "--close-all" => options.control = Some(ControlCommand::CloseAll),
            "--restore" => options.control = Some(ControlCommand::Restore),
            "--count" => options.control = Some(ControlCommand::Count),
            "--list" => options.control = Some(ControlCommand::List),
            "--reload" => options.control = Some(ControlCommand::Reload),
            // One HUD for a keybinding: `gna --hud volume 40`,
            // `gna --hud microphone mute`, `gna --hud dnd`.
            "--hud" => options.control = Some(ControlCommand::Hud(parse_hud(&mut args)?)),
            "-h" | "--help" | "-V" | "--version" => {}
            other => return Err(format!("unknown option '{other}'")),
        }
    }

    Ok(options)
}

/// Read one `--hud KIND [LEVEL] [DETAIL]` request.
///
/// The kind is any word Gná knows (`brightness`, `volume`, `microphone`,
/// `backlight`, `dnd`) or any word at all, which becomes a generic card.  The
/// level is a percentage, `mute` or `unmute`; the detail is a free line under
/// the name, and is optional.  A token that starts with `--` is the next flag,
/// not a value, so `gna --hud dnd --count` asks for a HUD and a count.
fn parse_hud<'a, I>(args: &mut std::iter::Peekable<I>) -> Result<Hud, String>
where
    I: Iterator<Item = &'a String>,
{
    let kind = args
        .next()
        .ok_or_else(|| {
            "--hud needs a kind (brightness, volume, microphone, backlight, dnd or any word)"
                .to_owned()
        })?
        .clone();
    let mut value = -1i32;
    let mut muted = false;

    if let Some(level) = args
        .peek()
        .map(|token| token.as_str())
        .filter(|token| !token.starts_with("--"))
    {
        match level {
            "mute" | "muted" => {
                muted = true;
                value = 0;
            }
            "unmute" | "unmuted" => muted = false,
            other => {
                value = other.parse::<i32>().map_err(|_| {
                    format!("--hud wants a level from 0 to 100, mute or unmute (got '{other}')")
                })?;
            }
        }

        args.next();
    }

    let detail = args
        .peek()
        .map(|token| token.as_str())
        .filter(|token| !token.starts_with("--"))
        .map(|token| token.to_owned());

    if detail.is_some() {
        args.next();
    }

    Ok(hud::from_parts(
        &kind,
        value,
        detail.as_deref().unwrap_or_default(),
        muted,
    ))
}

// ---------------------------------------------------------------------------
// Control
// ---------------------------------------------------------------------------

/// Run one control command against the daemon that is already running, and
/// print what a script wants from it.  Nothing here starts a daemon: a control
/// command that started one would change the session instead of reading it.
fn run_control(command: &ControlCommand) -> ExitCode {
    match command {
        ControlCommand::Dnd(mode) => {
            let current = match control::call("GetDnd", None) {
                Ok(value) => control::one::<bool>(&value).unwrap_or(false),
                Err(message) => return control_error(&message),
            };
            let wanted = match mode {
                DndMode::On => true,
                DndMode::Off => false,
                DndMode::Toggle => !current,
            };

            match control::call("SetDnd", Some(&(wanted,).to_variant())) {
                Ok(value) => {
                    println!(
                        "do-not-disturb: {}",
                        control::one::<bool>(&value).unwrap_or(wanted)
                    );

                    ExitCode::SUCCESS
                }
                Err(message) => control_error(&message),
            }
        }
        ControlCommand::Dismiss(id) => match control::call("Dismiss", Some(&(*id,).to_variant())) {
            Ok(value) if control::one::<bool>(&value).unwrap_or(false) => ExitCode::SUCCESS,
            Ok(_) => control_error(&format!("no notification {id}")),
            Err(message) => control_error(&message),
        },
        ControlCommand::CloseAll => match control::call("DismissAll", None) {
            Ok(value) => {
                println!("closed {}", control::one::<u32>(&value).unwrap_or(0));

                ExitCode::SUCCESS
            }
            Err(message) => control_error(&message),
        },
        ControlCommand::Restore => match control::call("RestoreLast", None) {
            Ok(value) => match control::one::<u32>(&value).unwrap_or(0) {
                0 => control_error("nothing to restore"),
                id => {
                    println!("{id}");

                    ExitCode::SUCCESS
                }
            },
            Err(message) => control_error(&message),
        },
        ControlCommand::Count => match control::call("Count", None) {
            Ok(value) => match control::one::<(u32, u32)>(&value) {
                Some((total, unread)) => {
                    println!("{total} {unread}");

                    ExitCode::SUCCESS
                }
                None => control_error("the daemon answered with no count"),
            },
            Err(message) => control_error(&message),
        },
        ControlCommand::List => match control::call("GetNotifications", None) {
            Ok(value) => match control::one::<String>(&value) {
                Some(body) => {
                    println!("{body}");

                    ExitCode::SUCCESS
                }
                None => control_error("the daemon answered with no notifications"),
            },
            Err(message) => control_error(&message),
        },
        ControlCommand::Reload => match control::call("Reload", None) {
            Ok(_) => ExitCode::SUCCESS,
            Err(message) => control_error(&message),
        },
        ControlCommand::Hud(hud) => {
            let parameters = (
                hud.kind.name(),
                hud.value.map_or(-1, i32::from),
                hud.detail.clone().unwrap_or_default(),
                hud.muted,
            )
                .to_variant();

            match control::call("ShowHud", Some(&parameters)) {
                // A HUD draws nothing of its own: the daemon's answer is the
                // whole output, and a keybinding wants no output at all.
                Ok(value) if control::one::<bool>(&value).unwrap_or(false) => ExitCode::SUCCESS,
                Ok(_) => control_error("HUDs are off in this session (#:no-hud? #t)"),
                Err(message) => control_error(&message),
            }
        }
    }
}

/// A control command that could not be answered is not a usage error: the
/// command line was fine, the daemon was not there.
fn control_error(message: &str) -> ExitCode {
    eprintln!("gna: {message}");

    ExitCode::from(1)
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
///
/// Answer whether the file was read: a broken save answers no, which is what
/// the reload HUD and `--print-config` both report.
fn reload_settings() -> bool {
    let Some(path) = CONFIG.with(|current| current.borrow().clone()) else {
        apply_settings(current_settings());

        return false;
    };

    match settings::load(&path) {
        Ok(settings) => {
            LAST_ERROR.with(|last| *last.borrow_mut() = None);

            if apply_settings(settings) {
                eprintln!("gna: settings from {}", path.display());
                // The stylesheet the settings name may be a different file than
                // the one being watched, so the set of watches follows it.
                watch_config();
            }

            true
        }
        Err(message) => {
            report_once(&format!("{message}; keeping the previous settings"));
            apply_settings(current_settings());

            false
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
        eprintln!("gna: {warning}");
    }

    if let Some(service) = SERVICE.with(|slot| slot.borrow().clone()) {
        service.set_default_timeout(settings.timeout);
        service.set_max_history(settings.max_history);
        service.set_rules(settings.rules.clone());
        service.set_sound(settings.sound_file.clone());
        service.set_coalesce_window(settings.coalesce_window.max(0) as u64);
    }

    apply_history_settings(
        &settings,
        SERVICE.with(|slot| slot.borrow().clone()).as_ref(),
    );

    if let Some(center) = CENTER.with(|slot| slot.borrow().clone()) {
        center.apply_settings(&settings);
    }

    if let Some(hud) = HudSurface::current() {
        hud.apply_settings(&settings);
    }

    true
}

// ---------------------------------------------------------------------------
// History
// ---------------------------------------------------------------------------

/// Turn persistence on or off as the settings ask.  Disabling it is a promise
/// about the file that is already there, so the file goes too; enabling it
/// captures what the running daemon is holding instead of waiting for the next
/// notification.
fn apply_history_settings(settings: &Settings, service: Option<&NotificationService>) {
    let enabled = settings.persist;
    let was = HISTORY_ENABLED.replace(enabled);

    if was == enabled {
        return;
    }

    if !enabled {
        let path = settings::history_path();

        match std::fs::remove_file(&path) {
            Ok(()) => eprintln!("gna: persistence is off; removed {}", path.display()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => eprintln!("gna: could not remove {}: {error}", path.display()),
        }

        return;
    }

    if let Some(service) = service {
        persist_history(service);
    }
}

/// Save a change immediately.  A notification daemon is stopped by logout as
/// often as by its own menu; a debounce window is where the last notice of a
/// session would be lost, and the history file is small enough not to need one.
fn persist_history(service: &NotificationService) {
    save_history(service);
}

fn save_history(service: &NotificationService) {
    if !HISTORY_ENABLED.get() {
        return;
    }

    let (notifications, next_id) = service.export_history();
    let path = settings::history_path();

    if let Err(error) = history::save(&path, &notifications, next_id) {
        report_once(&format!("could not save {}: {error}", path.display()));
    }
}

/// A graceful shutdown writes once more; a signal that bypasses GTK cannot
/// run this, which is why every store change already saved above.
fn save_history_now(service: &NotificationService) {
    save_history(service);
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
        eprintln!("gna: {message}");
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
                        "gna: cannot watch {}: {error}; a save needs a restart",
                        path.display()
                    );

                    continue;
                }
            };

        monitor.connect_changed(|_, _, _, _| {
            reload_settings();
        });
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
            eprintln!("gna: {message}");

            broken = true;

            Settings::default()
        }
    };

    if let Some(stylesheet) = options.style_css.clone() {
        settings.set_style_css(stylesheet.path, stylesheet.css);
    }

    for warning in &settings.warnings {
        eprintln!("gna: {warning}");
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
    service.set_max_history(settings.max_history);
    service.set_rules(settings.rules.clone());
    service.set_sound(settings.sound_file.clone());
    service.set_coalesce_window(settings.coalesce_window.max(0) as u64);
    service.set_dnd(settings.do_not_disturb);

    if settings.persist {
        let path = settings::history_path();

        match history::load(&path) {
            Ok(Some(restored)) => {
                let count = restored.notifications.len();

                service.restore_history(restored.notifications, restored.next_id);

                if count > 0 {
                    eprintln!(
                        "gna: restored {count} notifications from {}",
                        path.display()
                    );
                }
            }
            Ok(None) => {}
            Err(message) => {
                eprintln!("gna: {message}; starting with an empty history");
            }
        }
    }

    NotificationService::install(Some(service.clone()));
    SERVICE.with(|slot| *slot.borrow_mut() = Some(service.clone()));

    let center = NotificationCenter::new(application, &service, &settings);

    NotificationCenter::install(Some(center.clone()));
    CENTER.with(|slot| *slot.borrow_mut() = Some(center.clone()));

    // The HUD is the third surface: the square card a brightness or volume key
    // asks for.  It is created once, hidden, and shown on demand -- by a
    // `ShowHud` control call, by `gna --hud`, or by the daemon's own
    // do-not-disturb and reload cards.
    HudSurface::install(Some(HudSurface::new(application, &settings)));

    // The control interface's two application-shaped commands.  They are added
    // here, after the early return above, so a forwarded invocation does not add
    // them a second time.
    let toggle_action = gio::SimpleAction::new(control::TOGGLE_ACTION, None);

    toggle_action.connect_activate(|_, _| {
        if let Some(center) = CENTER.with(|slot| slot.borrow().clone()) {
            center.toggle();
        }
    });
    application.add_action(&toggle_action);

    let reload_action = gio::SimpleAction::new(control::RELOAD_ACTION, None);

    reload_action.connect_activate(|_, _| {
        // A keybinding that re-reads the settings would otherwise be silent.
        // The HUD says what happened: the file was read, or it raised and the
        // daemon kept the settings it had.
        if reload_settings() {
            hud::show(Hud::generic("Settings reloaded").with_icon("emblem-ok-symbolic"));
        } else {
            hud::show(Hud::generic("Settings error").with_icon("dialog-warning-symbolic"));
        }
    });
    application.add_action(&reload_action);

    if show {
        center.show();
    } else if toggle {
        center.toggle();
    }

    apply_history_settings(&settings, Some(&service));

    let save_service = service.clone();
    let subscription = service.on_event(move |event| {
        // Every store mutation ends in Changed; Posted and Closed would only
        // write the same file a second time.
        if matches!(event, NotificationEvent::Changed) {
            persist_history(&save_service);
        }
    });

    HISTORY_SUB.with(|slot| *slot.borrow_mut() = Some(subscription));

    let shutdown_service = service.clone();

    application.connect_shutdown(move |_| save_history_now(&shutdown_service));

    HOLD.with(|slot| *slot.borrow_mut() = Some(application.hold()));
}

fn usage_error(message: &str) -> ExitCode {
    eprintln!("gna: {message}; try --help");

    ExitCode::from(2)
}

#[cfg(test)]
mod tests {
    use super::{ControlCommand, DndMode, parse_options};
    use gna::hud::{Hud, HudKind};

    fn arguments(tokens: &[&str]) -> Vec<String> {
        tokens.iter().map(|token| (*token).to_owned()).collect()
    }

    fn hud(tokens: &[&str]) -> Hud {
        match parse_options(&arguments(tokens))
            .expect("the flags parse")
            .control
        {
            Some(ControlCommand::Hud(hud)) => hud,
            other => panic!("expected one HUD, got {other:?}"),
        }
    }

    #[test]
    fn a_hud_flag_reads_its_kind_level_and_detail() {
        assert_eq!(
            hud(&["--hud", "volume", "40"]),
            Hud::new(HudKind::Volume).with_value(40)
        );
        assert_eq!(
            hud(&["--hud", "microphone", "mute"]),
            Hud::new(HudKind::Microphone).with_value(0).mute()
        );
        assert_eq!(hud(&["--hud", "dnd"]), Hud::new(HudKind::DoNotDisturb));
        assert_eq!(
            hud(&["--hud", "brightness", "10", "eDP-1"]),
            Hud::new(HudKind::Brightness)
                .with_value(10)
                .with_detail("eDP-1")
        );
        // Any word at all is a card of its own.
        assert_eq!(
            hud(&["--hud", "recording", "0"]),
            Hud::new(HudKind::Generic("Recording".to_owned())).with_value(0)
        );
    }

    #[test]
    fn a_hud_flag_does_not_swallow_the_next_flag() {
        let options =
            parse_options(&arguments(&["--hud", "volume", "40", "--list"])).expect("parse");

        assert_eq!(options.control, Some(ControlCommand::List));
        // A detail follows a level, so the grammar stays unambiguous.
        assert_eq!(
            parse_options(&arguments(&["--hud", "volume", "40", "AirPods"]))
                .expect("parse")
                .control,
            Some(ControlCommand::Hud(
                Hud::new(HudKind::Volume)
                    .with_value(40)
                    .with_detail("AirPods")
            ))
        );
        // Without a level there is nothing for a detail to follow.
        assert_eq!(
            parse_options(&arguments(&["--hud", "dnd"]))
                .expect("parse")
                .control,
            Some(ControlCommand::Hud(Hud::new(HudKind::DoNotDisturb)))
        );
    }

    #[test]
    fn a_hud_flag_that_makes_no_sense_is_a_usage_error() {
        assert!(parse_options(&arguments(&["--hud"])).is_err());
        assert!(parse_options(&arguments(&["--hud", "volume", "loud"])).is_err());
    }

    #[test]
    fn the_other_control_flags_still_parse() {
        assert_eq!(
            parse_options(&arguments(&["--dnd", "toggle"]))
                .expect("parse")
                .control,
            Some(ControlCommand::Dnd(DndMode::Toggle))
        );
        assert_eq!(
            parse_options(&arguments(&["--count"]))
                .expect("parse")
                .control,
            Some(ControlCommand::Count)
        );
    }
}
