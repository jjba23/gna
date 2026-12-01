//
// SPDX-License-Identifier: MIT
// Copyright © Josep Bigorra <jjbigorra@gmail.com>

//! The windows Gná draws, and where they sit.
//!
//! Three surfaces — the centre, the corner and the HUD — are the same kind of
//! thing: an undecorated window that is a layer surface when the session speaks
//! `wlr-layer-shell` and an ordinary window when it does not.  Creating one,
//! finding the monitor a settings file named, and turning "top-right" into the
//! edge anchors a layer surface wants are the same decisions for all three, so
//! they live here rather than in whichever module happens to be drawing.

use gtk::gdk;
use gtk::prelude::*;
use gtk4 as gtk;
#[cfg(feature = "layer-shell")]
use gtk4_layer_shell::{Edge, Layer, LayerShell};

use crate::widget_id;
#[cfg(feature = "layer-shell")]
use crate::{SurfaceLayer, ToastPosition};

/// A Gná surface: an undecorated window whose own fill is left to the theme
/// rules, with the widget name the generated stylesheet and a compositor's
/// layer rules both key off (`gna-notifications`, `gna-toasts`, `gna-hud`).
pub(crate) fn window(
    application: &gtk::Application,
    name: &str,
    title: &str,
) -> gtk::ApplicationWindow {
    let window = gtk::ApplicationWindow::builder()
        .application(application)
        .title(title)
        .build();

    window.set_widget_name(&widget_id(name));
    window.add_css_class("gna-surface");
    window.set_decorated(false);

    window
}

/// The monitor a settings file named, by connector (`eDP-1`, `HDMI-A-1`).
/// Nothing is answered for a name that is not there: a connector that vanished
/// with a dock is not a reason to draw nowhere, and no monitor at all is the
/// compositor's choice, which is what an unset `#:output` means.
pub(crate) fn monitor_for(output: Option<&str>) -> Option<gdk::Monitor> {
    let name = output?;
    let display = gdk::Display::default()?;
    let monitors = display.monitors();

    for index in 0..monitors.n_items() {
        let Some(monitor) = monitors.item(index).and_downcast::<gdk::Monitor>() else {
            continue;
        };

        if monitor.connector().as_deref() == Some(name) {
            return Some(monitor);
        }
    }

    None
}

pub(crate) fn default_monitor() -> Option<gdk::Monitor> {
    gdk::Display::default()?
        .monitors()
        .item(0)
        .and_downcast::<gdk::Monitor>()
}

pub(crate) fn monitor_height(output: Option<&str>, fallback: i32) -> i32 {
    monitor_for(output)
        .or_else(default_monitor)
        .map(|monitor| monitor.geometry().height())
        .unwrap_or(fallback)
}

#[cfg(feature = "layer-shell")]
pub(crate) fn layer_of(layer: SurfaceLayer) -> Layer {
    match layer {
        SurfaceLayer::Background => Layer::Background,
        SurfaceLayer::Bottom => Layer::Bottom,
        SurfaceLayer::Top => Layer::Top,
        SurfaceLayer::Overlay => Layer::Overlay,
    }
}

/// The edge anchors and margins that put a surface where `position` says.  A
/// centred position anchors one horizontal edge and no other, which is how a
/// layer surface asks the compositor to centre it.  `top_margin` is the extra
/// gap a top-anchored surface keeps for whatever bar the session draws.
#[cfg(feature = "layer-shell")]
pub(crate) fn place(
    window: &gtk::ApplicationWindow,
    position: ToastPosition,
    margin: i32,
    top_margin: i32,
) {
    let top = position.is_top();
    let bar = if top { margin + top_margin } else { margin };

    window.set_anchor(Edge::Top, top);
    window.set_anchor(Edge::Bottom, !top);
    window.set_anchor(Edge::Left, position.is_left());
    window.set_anchor(Edge::Right, position.is_right());
    window.set_margin(Edge::Top, if top { bar } else { margin });
    window.set_margin(Edge::Bottom, if top { margin } else { bar });
    window.set_margin(Edge::Left, margin);
    window.set_margin(Edge::Right, margin);
}
