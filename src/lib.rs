// chime -- a notification daemon for the desktop
//
// SPDX-License-Identifier: MIT
// Copyright © Josep Bigorra <jjbigorra@gmail.com>

//! A standalone notification service and centre.
//!
//! Chime owns `org.freedesktop.Notifications`, the history, grouping, the
//! toast stack and the centre surface.  It takes its palette on the command
//! line and has no dependency on a shell or a bar crate.

use gtk::prelude::*;
use gtk4 as gtk;

pub mod center;
pub mod format;
pub mod notifications;

pub use center::NotificationCenter;
pub use notifications::NotificationService;

/// The small palette a notification surface needs.  It is deliberately not a
/// bar record: Chime only paints its own windows.
#[derive(Debug, Clone, PartialEq)]
pub struct Style {
    pub foreground: Option<String>,
    pub background: Option<String>,
    pub accent: Option<String>,
    pub border_color: Option<String>,
    pub radius: i32,
    pub opacity: f64,
    pub top_margin: i32,
    pub font: Option<String>,
    pub font_size: Option<String>,
    pub css: Option<String>,
}

impl Default for Style {
    fn default() -> Self {
        Self {
            foreground: Some("#f2f0eb".to_owned()),
            background: Some("#181b22".to_owned()),
            accent: Some("#7aa2f7".to_owned()),
            border_color: None,
            radius: 14,
            opacity: 0.96,
            top_margin: 12,
            font: None,
            font_size: None,
            css: None,
        }
    }
}

pub fn widget_id(name: &str) -> String {
    format!("chime-{name}")
}

/// The generated stylesheet for one Chime surface.
pub fn css(widget_id: &str, style: &Style, root_class: &str, extra: Option<&str>) -> String {
    let foreground = style.foreground.as_deref().unwrap_or("#f2f0eb");
    let background = style.background.as_deref().unwrap_or("#181b22");
    let accent = style.accent.as_deref().unwrap_or("#7aa2f7");
    let border = style
        .border_color
        .as_deref()
        .unwrap_or("rgba(255, 255, 255, 0.10)");
    let radius = style.radius.max(0);
    let font = style
        .font
        .as_deref()
        .map(|font| format!("font-family: \"{font}\";"))
        .unwrap_or_default();
    let font_size = style
        .font_size
        .as_deref()
        .map(|size| format!("font-size: {size};"))
        .unwrap_or_default();
    let extra = extra.unwrap_or("");

    format!(
        "window#{widget_id} {{ background-color: transparent; }}\n\
         window#{widget_id} .{root_class} {{\n\
           color: {foreground};\n\
           background-color: {background};\n\
           border: 1px solid {border};\n\
           border-radius: {radius}px;\n\
           {font}\n\
           {font_size}\n\
         }}\n\
         .chime-panel-button {{ padding: 4px; min-width: 24px; min-height: 24px;\n\
           border: none; border-radius: 8px; background: transparent; box-shadow: none; }}\n\
         .chime-panel-button:hover {{ background: alpha({accent}, 0.18); }}\n\
         .chime-panel-button:checked {{ background: alpha({accent}, 0.28); }}\n\
         {extra}\n"
    )
}

/// Whether this display can carry a layer-shell surface.
pub fn layer_shell_available() -> bool {
    let Some(display) = gtk::gdk::Display::default() else {
        return false;
    };

    display.backend().is_wayland() && gtk4_layer_shell::is_supported()
}

/// Remove a GLib source by id.  A source that already fired is a no-op.
pub(crate) fn remove_source(source: gtk::glib::SourceId) {
    source.remove();
}
