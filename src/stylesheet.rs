//
// SPDX-License-Identifier: MIT
// Copyright © Josep Bigorra <jjbigorra@gmail.com>

//! The stylesheet Gná generates from a [`Style`]: tokens, window rules, the
//! rounded surfaces, the radii and the stock rules of every class.
//!
//! It is one module because it is one artefact: a stylesheet provider parses a
//! sheet, not a program, so everything that decides what a surface looks like is
//! written here, in the order the sheet is assembled.  A user stylesheet is
//! appended last and wins, which is why the generated surfaces use plain class
//! selectors rather than id-qualified ones.

use crate::Style;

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

/// The toast surface is transparent: the cards are the surfaces, so the stack
/// itself must not paint a second panel behind them.  It is the outer edge of
/// the layer surface, and a fill here would be a rectangle around every card's
/// rounded corners.
pub(crate) const TOAST_SURFACE_CSS: &str = "
    window#gna-toasts .gna-toast-stack {
        background-color: transparent;
        background-image: none;
        border: none;
        box-shadow: none;
        outline: none;
    }
";

pub(crate) const BASE_CSS: &str = "
    /* The window is a frame, not a surface: every visible edge belongs to a
       rounded card inside it.  A window that painted a fill of its own would
       show as a hard rectangle behind the corners, and the theme's window
       shadow would show as a band around them. */
    window.gna-surface {
        background-color: transparent;
        background-image: none;
        border: none;
        box-shadow: none;
        outline: none;
    }
    .gna-panel {
        padding: 0;
    }
    .gna-panel-header {
        padding: 18px 18px 12px;
        border-bottom: 1px solid alpha(@gna_fg, 0.07);
    }
    .gna-panel-title {
        font-weight: 800;
        font-size: 1.3em;
        letter-spacing: 0.2px;
    }
    .gna-panel-subtitle {
        opacity: 0.58;
        font-size: 0.82em;
    }
    .gna-panel-button {
        padding: 4px;
        min-width: 26px;
        min-height: 26px;
        border: none;
        color: alpha(@gna_fg, 0.7);
        background: transparent;
        box-shadow: none;
        transition: background 150ms ease, color 150ms ease;
    }
    .gna-panel-button:hover {
        color: @gna_fg;
        background: alpha(@gna_fg, 0.10);
    }
    .gna-dnd:checked {
        background: alpha(@gna_accent, 0.22);
        color: @gna_accent;
    }
    .gna-search {
        min-height: 36px;
        padding: 0 11px;
        border: 1px solid alpha(@gna_fg, 0.07);
        outline: none;
        box-shadow: none;
        background: alpha(@gna_fg, 0.045);
        transition: background 150ms ease, border-color 150ms ease;
    }
    .gna-search > text {
        outline: none;
        box-shadow: none;
    }
    .gna-search:focus-within {
        outline: none;
        box-shadow: none;
        border-color: alpha(@gna_accent, 0.5);
        background: alpha(@gna_fg, 0.07);
    }
    .gna-chips {
        background: transparent;
        border: none;
    }
    .gna-chips scrollbar {
        opacity: 0;
        min-width: 0;
        min-height: 0;
    }
    .gna-chips-box {
        padding: 1px;
    }
    .gna-chip {
        padding: 3px 10px;
        min-height: 24px;
        border-radius: 999px;
        border: 1px solid alpha(@gna_fg, 0.10);
        color: @gna_fg;
        background: alpha(@gna_fg, 0.045);
        box-shadow: none;
        transition: background 150ms ease, border-color 150ms ease, color 150ms ease;
    }
    .gna-chip:hover {
        background: alpha(@gna_fg, 0.09);
    }
    .gna-chip.active {
        background: alpha(@gna_accent, 0.18);
        border-color: alpha(@gna_accent, 0.42);
        color: @gna_accent;
    }
    .gna-chip-name {
        font-size: 0.8em;
        font-weight: 600;
    }
    .gna-chip-count {
        font-size: 0.72em;
        opacity: 0.55;
    }
    .gna-chip.active .gna-chip-count {
        opacity: 0.9;
    }
    .gna-notification-groups {
        padding: 14px 14px 18px;
    }
    .gna-group-header {
        padding: 2px 4px;
        border-radius: 10px;
        transition: background 150ms ease;
    }
    .gna-group-header:hover {
        background: alpha(@gna_fg, 0.035);
    }
    .gna-group-title {
        font-weight: 700;
        font-size: 0.8em;
        letter-spacing: 0.55px;
        opacity: 0.92;
    }
    .gna-group-count {
        font-size: 0.72em;
        min-width: 0;
        padding: 1px 7px;
        border-radius: 999px;
        background: alpha(@gna_fg, 0.07);
        opacity: 0.7;
    }
    .gna-group-count.unread {
        color: @gna_accent;
        background: alpha(@gna_accent, 0.16);
        opacity: 1;
    }
    .gna-group-chevron {
        opacity: 0.35;
    }
    .gna-group-clear {
        opacity: 0.22;
        min-width: 22px;
        min-height: 22px;
        padding: 2px;
        color: alpha(@gna_fg, 0.8);
        transition: opacity 150ms ease, background 150ms ease;
    }
    .gna-group:hover .gna-group-clear {
        opacity: 0.7;
    }
    .gna-group-clear:hover {
        opacity: 1;
        background: alpha(@gna_fg, 0.10);
    }
    .gna-icon-tile {
        background: alpha(@gna_fg, 0.065);
        border: 1px solid alpha(@gna_fg, 0.05);
    }
    .gna-monogram {
        color: @gna_accent;
        font-weight: 800;
    }
    .gna-card {
        padding: 11px 13px;
        background: alpha(@gna_fg, 0.045);
        border: 1px solid alpha(@gna_fg, 0.05);
        transition: background 150ms ease, border-color 150ms ease;
    }
    /* Only the centre's cards light up when hovered: a toast is a surface of
       its own, and repainting its fill would undo the settings' colour. */
    .gna-notification-groups .gna-card:hover {
        background: alpha(@gna_fg, 0.075);
        border-color: alpha(@gna_fg, 0.10);
    }
    /* The unread and critical edges are inset shadows rather than a wider left
       border: GTK draws a one-sided border straight through a rounded corner,
       which is exactly the square patch this avoids. */
    .gna-notification.unread {
        box-shadow: inset 2px 0 0 alpha(@gna_accent, 0.65);
    }
    .gna-notification.critical {
        box-shadow: inset 3px 0 0 #e5484d;
    }
    .gna-notification.critical .gna-icon-tile {
        background: alpha(#e5484d, 0.16);
        border-color: alpha(#e5484d, 0.28);
    }
    .gna-notification.low {
        opacity: 0.88;
    }
    .gna-notification-summary {
        font-weight: 650;
        font-size: 0.96em;
    }
    .gna-notification-body {
        opacity: 0.8;
        font-size: 0.9em;
    }
    .gna-card-app {
        font-size: 0.66em;
        font-weight: 800;
        letter-spacing: 0.9px;
        opacity: 0.45;
    }
    .gna-notification-time {
        opacity: 0.5;
        font-size: 0.78em;
    }
    .gna-card-close {
        min-width: 22px;
        min-height: 22px;
        padding: 2px;
        border-radius: 7px;
        color: alpha(@gna_fg, 0.55);
        opacity: 1;
    }
    .gna-notification:hover .gna-card-close {
        color: @gna_fg;
    }
    .gna-card-close:hover {
        background: alpha(@gna_fg, 0.12);
    }
    /* How many identical notifications one card stands for. */
    .gna-repeat-count {
        font-size: 0.74em;
        font-weight: 700;
        padding: 1px 7px;
        border-radius: 999px;
        background: alpha(@gna_accent, 0.18);
        color: @gna_accent;
    }
    .gna-unread-dot {
        min-width: 7px;
        min-height: 7px;
        border-radius: 999px;
        background: @gna_accent;
    }
    .gna-notification-action {
        padding: 3px 10px;
        min-height: 22px;
        border-radius: 8px;
        border: 1px solid alpha(@gna_fg, 0.10);
        color: @gna_fg;
        background: alpha(@gna_fg, 0.06);
        box-shadow: none;
        font-size: 0.82em;
        transition: background 150ms ease, border-color 150ms ease;
    }
    .gna-notification-action:hover {
        background: alpha(@gna_fg, 0.13);
    }
    .gna-notification-action.primary {
        background: alpha(@gna_accent, 0.18);
        border-color: alpha(@gna_accent, 0.35);
        color: @gna_accent;
    }
    .gna-notification-action.primary:hover {
        background: alpha(@gna_accent, 0.28);
    }
    .gna-panel-empty {
        padding: 42px 18px;
    }
    .gna-empty-badge {
        border-radius: 999px;
        background: alpha(@gna_accent, 0.10);
        border: 1px solid alpha(@gna_accent, 0.20);
        box-shadow: 0 0 46px alpha(@gna_accent, 0.10);
    }
    .gna-panel-empty-icon {
        opacity: 0.7;
        color: @gna_accent;
    }
    .gna-panel-empty-title {
        font-weight: 700;
        font-size: 1.02em;
    }
    .gna-panel-empty-hint {
        opacity: 0.45;
        font-size: 0.85em;
    }
    .gna-toast-stack {
        padding: 0;
        border: none;
    }
    /* A toast is a surface in its own right: the generated rule paints its
       fill, border and radius, and the stack around it stays transparent so
       the layer surface is exactly the cards a compositor blurs. */
    .gna-toast {
        padding: 12px 14px;
    }
    /* The HUD is the small square card a brightness or volume key asks for:
       an icon, a level and a name, centred in a square that is a surface of
       its own.  It is not a toast -- it never stacks, never waits for a click
       and never carries a close button. */
    .gna-hud {
        padding: 18px;
    }
    .gna-hud-icon {
        opacity: 0.92;
        color: @gna_fg;
    }
    .gna-hud-monogram {
        color: @gna_accent;
        font-weight: 800;
    }
    .gna-hud-value {
        font-weight: 800;
        font-size: 1.6em;
        letter-spacing: -0.3px;
    }
    .gna-hud-bar {
        min-height: 8px;
        padding: 0;
        border: none;
        border-radius: 999px;
        background: alpha(@gna_fg, 0.10);
    }
    .gna-hud-bar-fill {
        min-height: 8px;
        padding: 0;
        border: none;
        border-radius: 999px;
        background: @gna_accent;
    }
    /* A muted HUD says the word instead of drawing a fraction, and the accent
       gives way to the quiet foreground colour. */
    .gna-hud.muted .gna-hud-value {
        color: alpha(@gna_fg, 0.75);
    }
    .gna-hud-label {
        font-size: 0.82em;
        font-weight: 600;
        opacity: 0.62;
    }
    .gna-hud-detail {
        font-size: 0.74em;
        opacity: 0.42;
    }
    /* Only a HUD that was away fades in; one that a held key keeps updating
       stays still, so a brightness sweep does not blink. */
    .gna-hud-new {
        animation: gna-hud-in 160ms ease-out;
    }
    @keyframes gna-hud-in {
        from {
            opacity: 0;
        }
        to {
            opacity: 1;
        }
    }
    /* Only a toast that has just arrived fades in; the class is added for one
       rebuild and never again, so the ones already in the corner stay still. */
    .gna-toast-new {
        animation: gna-toast-in 220ms ease-out;
    }
    .gna-toast:hover {
        border-color: alpha(@gna_fg, 0.18);
        background-image: linear-gradient(155deg, alpha(@gna_fg, 0.05), alpha(@gna_fg, 0.0) 60%);
    }
    .gna-toast.unread {
        box-shadow: inset 3px 0 0 @gna_accent;
    }
    .gna-toast.critical {
        box-shadow: inset 3px 0 0 #e5484d;
    }
    .gna-toast .gna-card-close {
        color: alpha(@gna_fg, 0.75);
    }
    .gna-toast .gna-card-close:hover {
        color: @gna_fg;
    }
    .gna-toast-progress {
        min-height: 3px;
        padding: 0;
        border: none;
        border-radius: 999px;
        background: alpha(@gna_accent, 0.14);
    }
    /* The client's own `value` hint: a progress bar the application drives,
       with the countdown's thinner track below it when both are present. */
    .gna-progress {
        min-height: 4px;
        border-radius: 999px;
        background: alpha(@gna_fg, 0.10);
    }
    .gna-progress-fill {
        min-height: 4px;
        border-radius: 999px;
        background: @gna_accent;
    }
    .gna-notification.critical .gna-progress-fill {
        background: #e5484d;
    }
    .gna-toast-progress-fill {
        min-height: 3px;
        padding: 0;
        border: none;
        border-radius: 999px;
        background: @gna_accent;
    }
    .gna-toast.critical .gna-toast-progress-fill {
        background: #e5484d;
    }
    @keyframes gna-toast-in {
        from {
            opacity: 0;
        }
        to {
            opacity: 1;
        }
    }
";

#[cfg(test)]
mod tests {
    use super::css;
    use crate::Style;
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
