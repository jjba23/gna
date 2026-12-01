// gna -- a notification daemon for the desktop
//
// SPDX-License-Identifier: MIT
// Copyright © Josep Bigorra <jjbigorra@gmail.com>

//! A standalone notification service and centre.
//!
//! Gná owns `org.freedesktop.Notifications`, the history, grouping, the
//! toast stack and the centre surface.  It reads its own Scheme settings with
//! libguile, and has no dependency on a shell or a bar crate.

#[cfg(feature = "layer-shell")]
use gtk::prelude::*;
use gtk4 as gtk;

pub mod center;
pub mod control;
pub mod format;
#[cfg(feature = "guile")]
pub mod guile;
pub mod history;
pub mod hud;
pub mod notifications;
pub mod rules;
pub mod scheme;
pub mod settings;
pub mod sound;
pub mod stylesheet;
mod surface;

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

/// Where on the output the toast stack sits.  The four corners are anchored to
/// two edges; the two centred positions are anchored to one, which is how a
/// layer surface asks a compositor to centre it on the other axis.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ToastPosition {
    #[default]
    TopRight,
    TopLeft,
    TopCenter,
    BottomRight,
    BottomLeft,
    BottomCenter,
}

impl ToastPosition {
    /// The spellings a settings file may use.  A symbol and a string read the
    /// same way, because `'top-right` and `"top-right"` are one decision.
    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "top-right" | "top_right" | "topright" => Some(Self::TopRight),
            "top-left" | "top_left" | "topleft" => Some(Self::TopLeft),
            "top-center" | "top_center" | "topcenter" | "top-centre" | "top_centre" => {
                Some(Self::TopCenter)
            }
            "bottom-right" | "bottom_right" | "bottomright" => Some(Self::BottomRight),
            "bottom-left" | "bottom_left" | "bottomleft" => Some(Self::BottomLeft),
            "bottom-center" | "bottom_center" | "bottomcenter" | "bottom-centre"
            | "bottom_centre" => Some(Self::BottomCenter),
            _ => None,
        }
    }

    /// The canonical spelling, as `--print-config` writes it.
    pub fn name(self) -> &'static str {
        match self {
            Self::TopRight => "top-right",
            Self::TopLeft => "top-left",
            Self::TopCenter => "top-center",
            Self::BottomRight => "bottom-right",
            Self::BottomLeft => "bottom-left",
            Self::BottomCenter => "bottom-center",
        }
    }

    pub fn is_top(self) -> bool {
        matches!(self, Self::TopRight | Self::TopLeft | Self::TopCenter)
    }

    pub fn is_right(self) -> bool {
        matches!(self, Self::TopRight | Self::BottomRight)
    }

    pub fn is_left(self) -> bool {
        matches!(self, Self::TopLeft | Self::BottomLeft)
    }

    /// Neither side anchored: the compositor centres the surface on the
    /// horizontal axis.
    pub fn is_centered(self) -> bool {
        matches!(self, Self::TopCenter | Self::BottomCenter)
    }
}

/// Which layer-shell layer the surfaces ask for.  A layer is a promise about
/// what may cover what: a notification over a fullscreen window is `overlay`,
/// and a decorative one that should stay under a bar is `top` or `bottom`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SurfaceLayer {
    Background,
    Bottom,
    Top,
    #[default]
    Overlay,
}

impl SurfaceLayer {
    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "background" => Some(Self::Background),
            "bottom" => Some(Self::Bottom),
            "top" => Some(Self::Top),
            "overlay" => Some(Self::Overlay),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Background => "background",
            Self::Bottom => "bottom",
            Self::Top => "top",
            Self::Overlay => "overlay",
        }
    }
}

pub fn widget_id(name: &str) -> String {
    format!("gna-{name}")
}

/// Whether this display can carry a layer-shell surface.  A build without the
/// `layer-shell` feature always answers no, and both windows then fall back to
/// what the session's window manager does with an ordinary window.
#[cfg(feature = "layer-shell")]
pub fn layer_shell_available() -> bool {
    let Some(display) = gtk::gdk::Display::default() else {
        return false;
    };

    display.backend().is_wayland() && gtk4_layer_shell::is_supported()
}

#[cfg(not(feature = "layer-shell"))]
pub fn layer_shell_available() -> bool {
    false
}

/// Remove a GLib source by id.  A source that already fired is a no-op.
pub(crate) fn remove_source(source: gtk::glib::SourceId) {
    source.remove();
}

#[cfg(test)]
mod tests {
    use super::{Style, SurfaceLayer, ToastPosition};

    #[test]
    fn a_position_reads_from_a_symbol_or_a_string() {
        for (text, expected) in [
            ("top-right", ToastPosition::TopRight),
            ("top-left", ToastPosition::TopLeft),
            ("top-center", ToastPosition::TopCenter),
            ("bottom-right", ToastPosition::BottomRight),
            ("bottom-left", ToastPosition::BottomLeft),
            ("bottom-center", ToastPosition::BottomCenter),
        ] {
            assert_eq!(ToastPosition::parse(text), Some(expected));
            assert_eq!(expected.name(), text);
        }

        assert_eq!(ToastPosition::parse("middle"), None);
        assert_eq!(
            ToastPosition::parse("top_centre"),
            Some(ToastPosition::TopCenter)
        );
    }

    #[test]
    fn a_position_says_which_edges_it_anchors() {
        assert!(ToastPosition::TopCenter.is_top());
        assert!(ToastPosition::TopCenter.is_centered());
        assert!(!ToastPosition::TopCenter.is_left());
        assert!(!ToastPosition::TopCenter.is_right());
        assert!(ToastPosition::BottomLeft.is_left());
        assert!(!ToastPosition::BottomLeft.is_centered());
    }

    #[test]
    fn a_layer_reads_from_a_symbol_or_a_string() {
        for (text, expected) in [
            ("background", SurfaceLayer::Background),
            ("bottom", SurfaceLayer::Bottom),
            ("top", SurfaceLayer::Top),
            ("overlay", SurfaceLayer::Overlay),
        ] {
            assert_eq!(SurfaceLayer::parse(text), Some(expected));
            assert_eq!(expected.name(), text);
        }

        assert_eq!(SurfaceLayer::parse("below"), None);
    }

    #[test]
    fn the_default_style_is_a_rounded_surface_with_a_top_bar_gap() {
        let style = Style::default();

        assert_eq!(style.radius, 14);
        assert_eq!(style.top_margin, 12);
        assert_eq!(ToastPosition::default(), ToastPosition::TopRight);
        assert_eq!(SurfaceLayer::default(), SurfaceLayer::Overlay);
    }
}
