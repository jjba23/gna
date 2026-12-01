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
pub mod control;
pub mod format;
pub mod guile;
pub mod history;
pub mod notifications;
pub mod rules;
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

/// The colour a surface is filled with: `#:background`, with `#:opacity`
/// folded into its alpha, as the GTK colour expression a rule can carry.
pub fn surface_fill(style: &Style) -> String {
    let background = palette(style).1;
    let opacity = style.opacity.clamp(0.0, 1.0);

    if opacity < 1.0 {
        format!("alpha({background}, {opacity:.3})")
    } else {
        background.to_owned()
    }
}

/// The palette every generated rule and the hand-written sheet share, as the
/// names GTK resolves while parsing a stylesheet.  `gna_surface` is the one a
/// stylesheet should paint with: it already carries `#:opacity`.
pub fn css_tokens(style: &Style) -> String {
    let (foreground, background, accent, border) = palette(style);
    let surface = surface_fill(style);

    format!(
        "@define-color gna_fg {foreground};\n\
         @define-color gna_bg {background};\n\
         @define-color gna_surface {surface};\n\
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

/// The rules that keep a window itself invisible.
///
/// Every visible edge belongs to a rounded surface inside the window, so a
/// window that painted a fill of its own would show as a hard rectangle behind
/// the corners -- and the theme's window shadow, drawn around the whole
/// geometry, would show as a band around them.  The layer surface is the
/// window: whatever it paints is the shape a compositor blurs.
pub(crate) fn css_window_rules(widget_id: &str) -> String {
    format!(
        "window#{widget_id},\n\
         window#{widget_id}.background,\n\
         window#{widget_id}.csd,\n\
         window#{widget_id}.solid-csd,\n\
         window#{widget_id} > decoration {{\n\
           background-color: transparent;\n\
           background-image: none;\n\
           border: none;\n\
           box-shadow: none;\n\
           outline: none;\n\
         }}\n"
    )
}

/// The radii the surfaces are drawn with, each derived from `#:radius` so a
/// square setting squares the whole window and a round one rounds it.  Written
/// once per sheet: the same values apply to both surfaces.
pub(crate) fn css_radius_rules(style: &Style) -> String {
    let radius = style.radius.max(0);
    // A card sits inside its surface, a control inside a card: each step is a
    // little smaller, and a square setting keeps none of them rounded.
    let card = (radius - 2).max(0);
    let control = (radius - 4).clamp(0, 10);

    format!(
        ".gna-card {{ border-radius: {card}px; }}\n\
         .gna-icon-tile {{ border-radius: {control}px; }}\n\
         .gna-search,\n\
         .gna-panel-button {{ border-radius: {control}px; }}\n"
    )
}

/// The rule that paints one rounded surface: the fill (with `#:opacity` already
/// folded in), the accent wash over it, the border and the corner radius.
///
/// The selector is the surface's own class and nothing more, so a stylesheet
/// the user appends -- which comes later in the sheet -- can override any of
/// it.  A surface is what is on screen: the window and, for the corner, the
/// stack around the cards stay transparent.
pub(crate) fn css_surface_rules(style: &Style, surface_class: &str, extra: Option<&str>) -> String {
    let (foreground, _, accent, border) = palette(style);
    let radius = style.radius.max(0);
    let fill = surface_fill(style);
    let font = style
        .font
        .as_deref()
        .map(|font| format!("font-family: \"{font}\";\n"))
        .unwrap_or_default();
    let font_size = style
        .font_size
        .as_deref()
        .map(|size| format!("font-size: {size};\n"))
        .unwrap_or_default();
    let extra = extra.unwrap_or("");

    format!(
        ".{surface_class} {{\n\
           color: {foreground};\n\
           background-color: {fill};\n\
           background-image: linear-gradient(155deg, alpha({accent}, 0.10), alpha({accent}, 0.0) 52%);\n\
           border: 1px solid {border};\n\
           border-radius: {radius}px;\n\
           box-shadow: inset 0 1px 0 alpha({foreground}, 0.05);\n\
           {font}\
           {font_size}\
         }}\n\
         {extra}\n"
    )
}

/// The generated stylesheet for one Gná surface.
pub fn css(widget_id: &str, style: &Style, surface_class: &str, extra: Option<&str>) -> String {
    format!(
        "{}{}{}{}",
        css_tokens(style),
        css_window_rules(widget_id),
        css_radius_rules(style),
        css_surface_rules(style, surface_class, extra)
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

        assert!(sheet.contains(".gna-panel {"));
        assert!(sheet.contains("background-color: #181b22;"));
        assert!(sheet.contains("border-radius: 14px;"));
        assert!(sheet.contains("@define-color gna_accent #7aa2f7;"));
        assert!(sheet.contains("@define-color gna_surface #181b22;"));
        assert!(sheet.contains("linear-gradient(155deg, alpha(#7aa2f7, 0.10)"));
    }

    #[test]
    fn the_window_never_paints_a_rectangle_of_its_own() {
        let sheet = css("gna-toasts", &Style::default(), "gna-toast", None);

        // The theme's window fill, its client-side decoration and its shadow
        // are all part of the window geometry: any of them would outline the
        // transparent corners of the surface with a hard rectangle.
        for selector in [
            "window#gna-toasts,",
            "window#gna-toasts.background,",
            "window#gna-toasts.csd,",
            "window#gna-toasts.solid-csd,",
            "window#gna-toasts > decoration {",
        ] {
            assert!(sheet.contains(selector), "missing {selector}");
        }

        assert!(sheet.contains("background-color: transparent;"));
        assert!(sheet.contains("box-shadow: none;"));
    }

    #[test]
    fn a_translucent_style_folds_opacity_into_the_colour() {
        let style = Style {
            opacity: 0.5,
            ..Style::default()
        };
        let sheet = css("gna-panel", &style, "gna-panel", None);

        assert!(sheet.contains("background-color: alpha(#181b22, 0.500);"));
        assert!(sheet.contains("@define-color gna_surface alpha(#181b22, 0.500);"));
    }

    #[test]
    fn the_radius_rounds_every_layer_of_the_window() {
        let rounded = css(
            "gna-panel",
            &Style {
                radius: 24,
                ..Style::default()
            },
            "gna-panel",
            None,
        );

        assert!(rounded.contains("border-radius: 24px;"));
        assert!(rounded.contains(".gna-card { border-radius: 22px; }"));
        assert!(rounded.contains(".gna-search,\n.gna-panel-button { border-radius: 10px; }"));

        let square = css(
            "gna-panel",
            &Style {
                radius: 0,
                ..Style::default()
            },
            "gna-panel",
            None,
        );

        assert!(square.contains("border-radius: 0px;"));
        assert!(!square.contains("border-radius: 1"));
    }
}
