// chime -- a notification daemon for the desktop
//
// SPDX-License-Identifier: MIT
// Copyright © Josep Bigorra <jjbigorra@gmail.com>

//! Chime's command line and GTK application.

use std::cell::RefCell;
use std::process::ExitCode;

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

thread_local! {
    static SERVICE: RefCell<Option<NotificationService>> = const { RefCell::new(None) };
    static CENTER: RefCell<Option<NotificationCenter>> = const { RefCell::new(None) };
    static HOLD: RefCell<Option<gtk::gio::ApplicationHoldGuard>> = const { RefCell::new(None) };
}

fn main() -> ExitCode {
    let mut show = false;
    let mut toggle = false;
    let mut style = Style::default();
    let mut args = std::env::args().skip(1);

    while let Some(argument) = args.next() {
        match argument.as_str() {
            "--show" => show = true,
            "--toggle" => toggle = true,
            "--style-css" => {
                let Some(path) = args.next() else {
                    return usage_error("--style-css needs a file");
                };

                match std::fs::read_to_string(&path) {
                    Ok(css) => style.css = Some(css),
                    Err(error) => return usage_error(&format!("{path}: {error}")),
                }
            }
            "-h" | "--help" => {
                print!("{HELP}");

                return ExitCode::SUCCESS;
            }
            "-V" | "--version" => {
                println!("chime {}", env!("CARGO_PKG_VERSION"));

                return ExitCode::SUCCESS;
            }
            other => return usage_error(&format!("unknown option '{other}'")),
        }
    }

    let application = gtk::Application::builder()
        .application_id("org.jointhefreeworld.chime")
        .build();

    application.connect_activate(move |application| {
        CENTER.with(|slot| {
            if slot.borrow().is_some() {
                if show {
                    if let Some(center) = slot.borrow().as_ref() {
                        center.show();
                    }
                } else if toggle && let Some(center) = slot.borrow().as_ref() {
                    center.toggle();
                }

                return;
            }

            let service = NotificationService::new();

            service.start();
            NotificationService::install(Some(service.clone()));
            SERVICE.with(|slot| *slot.borrow_mut() = Some(service.clone()));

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
    });

    let _ = application.run();

    ExitCode::SUCCESS
}

fn usage_error(message: &str) -> ExitCode {
    eprintln!("chime: {message}; try --help");

    ExitCode::from(2)
}
