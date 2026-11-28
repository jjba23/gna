// chime -- a notification daemon for the desktop
//
// SPDX-License-Identifier: MIT
// Copyright © Josep Bigorra <jjbigorra@gmail.com>

//! Chime's command line and GTK application.
//!
//! The process is a single-instance GApplication.  A later `chime --show` is
//! forwarded to the running daemon through the command-line signal, so the
//! notification centre has one owner and one history.

use std::cell::{Cell, RefCell};
use std::process::ExitCode;

use gtk::gio;
use gtk::prelude::*;
use gtk4 as gtk;

use chime::{NotificationCenter, NotificationService, Style};

const HELP: &str = "\
chime -- a notification daemon for the desktop

Usage: chime [OPTIONS]

  --show      Start the daemon with the notification centre open
  --toggle    Start it and toggle the centre
  --style-css FILE
              Read extra stylesheet from FILE
  -h, --help  Show this help
  -V, --version
              Show the version
";

#[derive(Debug, Default)]
struct Options {
    show: bool,
    toggle: bool,
    style_css: Option<String>,
}

thread_local! {
    static SERVICE: RefCell<Option<NotificationService>> = const { RefCell::new(None) };
    static CENTER: RefCell<Option<NotificationCenter>> = const { RefCell::new(None) };
    static HOLD: RefCell<Option<gio::ApplicationHoldGuard>> = const { RefCell::new(None) };
    static STYLE: RefCell<Option<Style>> = const { RefCell::new(None) };
    static PENDING_SHOW: Cell<bool> = const { Cell::new(false) };
    static PENDING_TOGGLE: Cell<bool> = const { Cell::new(false) };
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();

    match parse_options(&args) {
        Ok(options) if options.show || options.toggle || options.style_css.is_some() => {
            // The flags are also handled by the command-line signal below;
            // parsing here only rejects a bad invocation before GTK starts.
            let _ = options;
        }
        Ok(_) => {}
        Err(message) => return usage_error(&message),
    }

    if args.iter().any(|arg| arg == "-h" || arg == "--help") {
        print!("{HELP}");

        return ExitCode::SUCCESS;
    }

    if args.iter().any(|arg| arg == "-V" || arg == "--version") {
        println!("chime {}", env!("CARGO_PKG_VERSION"));

        return ExitCode::SUCCESS;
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

        match parse_options(&arguments) {
            Ok(options) => {
                PENDING_SHOW.with(|pending| pending.set(options.show));
                PENDING_TOGGLE.with(|pending| pending.set(options.toggle));

                if let Some(css) = options.style_css {
                    STYLE.with(|style| {
                        let mut style = style.borrow_mut();

                        if style.is_none() {
                            *style = Some(Style {
                                css: Some(css),
                                ..Style::default()
                            });
                        }
                    });
                }

                application.activate();

                0.into()
            }
            Err(message) => {
                eprintln!("chime: {message}; try --help");

                2.into()
            }
        }
    });

    application.connect_activate(|application| {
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

        let service = NotificationService::new();

        service.start();
        NotificationService::install(Some(service.clone()));
        SERVICE.with(|slot| *slot.borrow_mut() = Some(service.clone()));

        let style = STYLE.with(|style| style.borrow().clone().unwrap_or_default());
        let center = NotificationCenter::new(application, &service, &style);

        NotificationCenter::install(Some(center.clone()));
        CENTER.with(|slot| *slot.borrow_mut() = Some(center.clone()));

        if show {
            center.show();
        } else if toggle {
            center.toggle();
        }

        HOLD.with(|slot| *slot.borrow_mut() = Some(application.hold()));
    });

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
            "--style-css" => {
                let Some(path) = args.next() else {
                    return Err("--style-css needs a file".to_owned());
                };

                options.style_css = Some(
                    std::fs::read_to_string(path).map_err(|error| format!("{path}: {error}"))?,
                );
            }
            "-h" | "--help" | "-V" | "--version" => {}
            other => return Err(format!("unknown option '{other}'")),
        }
    }

    Ok(options)
}

fn usage_error(message: &str) -> ExitCode {
    eprintln!("chime: {message}; try --help");

    ExitCode::from(2)
}
