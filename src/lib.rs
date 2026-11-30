// gna -- a notification daemon for the desktop
//
// SPDX-License-Identifier: MIT
// Copyright © Josep Bigorra <jjbigorra@gmail.com>

//! A standalone notification service and centre.
//!
//! Gná owns `org.freedesktop.Notifications`, the history, grouping, the
//! toast stack and the centre surface.  It reads its own Scheme settings with
//! libguile, and has no dependency on a shell or a bar crate.

use gtk::prelude::*;
use gtk4 as gtk;

pub mod center;
pub mod format;
pub mod guile;
pub mod history;
pub mod notifications;
pub mod settings;

pub use center::NotificationCenter;
pub use notifications::NotificationService;

/// The version this build reports, to a client and to `--version`.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// The small palette a notification surface needs.  It is deliberately not a
/// bar record: Gná only paints its own windows.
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
            opacity: 1.0,
            top_margin: 12,
            font: None,
            font_size: None,
            css: None,
        }
    }
}

/// Which corner of the output the toast stack is anchored to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ToastPosition {
    #[default]
    TopRight,
    TopLeft,
    BottomRight,
    BottomLeft,
}

impl ToastPosition {
    /// The four spellings a settings file may use.  A symbol and a string read
    /// the same way, because `'top-right` and `"top-right"` are one decision.
    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "top-right" | "top_right" | "topright" => Some(Self::TopRight),
            "top-left" | "top_left" | "topleft" => Some(Self::TopLeft),
            "bottom-right" | "bottom_right" | "bottomright" => Some(Self::BottomRight),
            "bottom-left" | "bottom_left" | "bottomleft" => Some(Self::BottomLeft),
            _ => None,
        }
    }

    /// The canonical spelling, as `--print-config` writes it.
    pub fn name(self) -> &'static str {
        match self {
            Self::TopRight => "top-right",
            Self::TopLeft => "top-left",
            Self::BottomRight => "bottom-right",
            Self::BottomLeft => "bottom-left",
        }
    }

    pub fn is_top(self) -> bool {
        matches!(self, Self::TopRight | Self::TopLeft)
    }

    pub fn is_right(self) -> bool {
        matches!(self, Self::TopRight | Self::BottomRight)
    }
}

pub fn widget_id(name: &str) -> String {
    format!("gna-{name}")
}

/// The palette every generated rule and the hand-written sheet share, as the
/// four names GTK resolves while parsing a stylesheet.
pub fn css_tokens(style: &Style) -> String {
    let (foreground, background, accent, border) = palette(style);

    format!(
        "@define-color gna_fg {foreground};\n\
         @define-color gna_bg {background};\n\
         @define-color gna_accent {accent};\n\
         @define-color gna_border {border};\n"
    )
}

fn palette(style: &Style) -> (&str, &str, &str, &str) {
    let foreground = style.foreground.as_deref().unwrap_or("#f2f0eb");
    let background = style.background.as_deref().unwrap_or("#181b22");
    let accent = style.accent.as_deref().unwrap_or("#7aa2f7");
    let border = style
        .border_color
        .as_deref()
        .unwrap_or("rgba(255, 255, 255, 0.10)");

    (foreground, background, accent, border)
}

/// The generated rules for one surface, without the named colours: the centre
/// assembles its whole sheet once so a user stylesheet can come last.
pub(crate) fn css_rules(
    widget_id: &str,
    style: &Style,
    root_class: &str,
    extra: Option<&str>,
) -> String {
    let (foreground, background, accent, border) = palette(style);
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

    // An opacity below one is the surface's own translucency, so it is applied
    // to the card's colour: a compositor blurs a layer surface's whole
    // geometry, and a see-through window would blur the wrong rectangle.
    let opacity = style.opacity.clamp(0.0, 1.0);
    let fill = if opacity < 1.0 {
        format!("background-color: alpha({background}, {opacity:.3});")
    } else {
        format!("background-color: {background};")
    };

    format!(
        "window#{widget_id} {{ background-color: transparent; }}\n\
         window#{widget_id} .{root_class} {{\n\
           color: {foreground};\n\
           {fill}\n\
           background-image: linear-gradient(155deg, alpha({accent}, 0.09), alpha({accent}, 0.0) 46%);\n\
           border: 1px solid {border};\n\
           border-radius: {radius}px;\n\
           {font}\n\
           {font_size}\n\
         }}\n\
         .gna-panel-button {{ padding: 4px; min-width: 24px; min-height: 24px;\n\
           border: none; border-radius: 8px; background: transparent; box-shadow: none; }}\n\
         .gna-panel-button:hover {{ background: alpha({accent}, 0.18); }}\n\
         .gna-panel-button:checked {{ background: alpha({accent}, 0.28); }}\n\
         {extra}\n"
    )
}

/// The generated stylesheet for one Gná surface.
pub fn css(widget_id: &str, style: &Style, root_class: &str, extra: Option<&str>) -> String {
    format!(
        "{}{}",
        css_tokens(style),
        css_rules(widget_id, style, root_class, extra)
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

#[cfg(test)]
mod tests {
    use super::{Style, ToastPosition, css};

    #[test]
    fn a_position_reads_from_a_symbol_or_a_string() {
        for (text, expected) in [
            ("top-right", ToastPosition::TopRight),
            ("top-left", ToastPosition::TopLeft),
            ("bottom-right", ToastPosition::BottomRight),
            ("bottom-left", ToastPosition::BottomLeft),
        ] {
            assert_eq!(ToastPosition::parse(text), Some(expected));
            assert_eq!(expected.name(), text);
        }

        assert_eq!(ToastPosition::parse("middle"), None);
    }

    #[test]
    fn the_default_style_paints_the_same_colours() {
        let sheet = css("gna-notifications", &Style::default(), "gna-panel", None);

        assert!(sheet.contains("background-color: #181b22;"));
        assert!(sheet.contains("border-radius: 14px;"));
        assert!(sheet.contains("window#gna-notifications .gna-panel"));
        assert!(sheet.contains("@define-color gna_accent #7aa2f7;"));
        assert!(sheet.contains("linear-gradient(155deg, alpha(#7aa2f7, 0.09)"));
    }

    #[test]
    fn a_translucent_style_folds_opacity_into_the_colour() {
        let style = Style {
            opacity: 0.5,
            ..Style::default()
        };
        let sheet = css("gna-panel", &style, "gna-panel", None);

        assert!(sheet.contains("alpha(#181b22, 0.500)"));
    }
}
