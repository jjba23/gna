// gna -- a notification daemon for the desktop
//
// SPDX-License-Identifier: MIT
// Copyright © Josep Bigorra <jjbigorra@gmail.com>

//! Gná's own settings: a Scheme file read by this program.
//!
//! A daemon that a shell starts can be handed flags; a daemon that the session
//! starts reads its own Scheme.  This module is that second path, and it needs
//! no other program: libguile evaluates `$XDG_CONFIG_HOME/gna/settings.scm`
//! (or `--config PATH`), `(gna config)` builds the alist, and this module
//! turns it into the types the service and the centre already use.
//!
//! A missing settings file is not an error: it is today's defaults.  A file
//! that raises is reported, and the daemon keeps what it has.  A key this
//! build does not know is ignored, and `#f` means "unset", so a file that
//! names one field leaves every other field at its default.

#[cfg(feature = "guile")]
use std::cell::RefCell;
use std::path::{Path, PathBuf};

#[cfg(feature = "guile")]
use crate::guile::Guile;
use crate::rules::{Pattern, Rule, urgency, urgency_from_number};
use crate::scheme::SchemeValue;
use crate::{Style, SurfaceLayer, ToastPosition, VERSION};

pub use crate::notifications::{DEFAULT_COALESCE_MS, DEFAULT_MAX_HISTORY, MAX_HISTORY_LIMIT};

/// How long a toast lives when a client leaves the decision to the daemon,
/// in milliseconds.  This is the protocol's `-1`, and the value Gná has
/// always answered.
pub const DEFAULT_TIMEOUT_MS: i64 = 10_000;

/// How many transient notices the corner shows at once.
pub const DEFAULT_MAX_TOASTS: usize = 5;

/// How wide one toast is, and how wide the centre is, in pixels.  They are the
/// same by default: a centre and a corner that line up read as one program.
/// This is a maximum, not a wish: the text wraps inside it, an action name too
/// long for its button is ellipsized, and nothing a client sends makes a card
/// wider.
pub const DEFAULT_TOAST_WIDTH: i32 = 440;
pub const DEFAULT_PANEL_WIDTH: i32 = 440;
/// The gap between a surface and the edge of the output.
pub const DEFAULT_MARGIN: i32 = 8;

/// How long a HUD stays on screen when a settings file does not say.  Long
/// enough to read a number you just changed, short enough not to become
/// furniture.
pub const DEFAULT_HUD_TIMEOUT_MS: i64 = 1_400;
/// The square a HUD is drawn in, in pixels.
pub const DEFAULT_HUD_SIZE: i32 = 148;

/// How long between two sounds, when a settings file does not say.  A
/// notification sound is an interruption; five in a second is a nuisance, so
/// one is played and the rest are silent until the interval has passed.
pub const DEFAULT_SOUND_INTERVAL_MS: i64 = 2_000;

/// The longest interval a settings file may ask for.
const MAX_SOUND_INTERVAL_MS: i64 = 60_000;
/// The narrowest and widest a settings file may ask for.  A toast narrower than
/// its icon and a surface wider than most screens are not useful answers.
const MIN_TOAST_WIDTH: i32 = 200;
const MIN_PANEL_WIDTH: i32 = 240;
const MAX_WIDTH: i32 = 1_600;
const MAX_MARGIN: i32 = 64;

/// The most notices a settings file may ask for.
const MAX_TOAST_LIMIT: usize = 64;

/// A HUD is a glance, not a panel: too short and it cannot be read, and a
/// permanently drawn one would be a notification nobody asked to keep.
const MIN_HUD_TIMEOUT_MS: i64 = 200;
const MAX_HUD_TIMEOUT_MS: i64 = 10_000;
/// The smallest square the card can say anything in, and the largest one that
/// is still a HUD rather than a window.
const MIN_HUD_SIZE: i32 = 96;
const MAX_HUD_SIZE: i32 = 400;

/// What one Gná process runs with: the palette, the stylesheet, and the
/// three decisions that used to be constants.
#[derive(Debug, Clone, PartialEq)]
pub struct Settings {
    /// The palette and material, exactly what a surface is painted with.  Its
    /// `css` field holds the *contents* of [`Settings::style_css`].
    pub style: Style,
    /// The stylesheet file the settings named, when they named one.
    pub style_css: Option<PathBuf>,
    /// Whether the centre starts with do-not-disturb engaged.
    pub do_not_disturb: bool,
    /// A toast's lifetime when a client sends `-1`, in milliseconds.  Zero
    /// means "until dismissed".
    pub timeout: i64,
    /// How many toasts the corner shows at once.
    pub max_toasts: usize,
    /// How many notifications the store keeps, oldest dropping first.
    pub max_history: usize,
    /// Whether the history is written to disk and read at startup.
    pub persist: bool,
    /// Which corner the toast stack is anchored to.
    pub position: ToastPosition,
    /// The width of one toast, in pixels.
    pub toast_width: i32,
    /// The width of the centre, in pixels.
    pub panel_width: i32,
    /// The gap between a surface and the edge of the output, in pixels.
    pub margin: i32,
    /// The layer-shell layer both surfaces ask for.
    pub layer: SurfaceLayer,
    /// The connector name of the monitor to draw on, when the settings name
    /// one: `#f` leaves the choice to the compositor.
    pub output: Option<String>,
    /// The sound every notification plays, as the file wrote it: a path, a
    /// name of one of the shipped sounds, or `#f` for silence.
    pub sound: Option<String>,
    /// The sound resolved to a file, when the settings named one that exists.
    pub sound_file: Option<PathBuf>,
    /// The player to run, when the settings name one instead of letting Gná
    /// find the first that is installed.
    pub sound_player: Option<String>,
    /// How long between two sounds, in milliseconds.  Zero sounds every time.
    pub sound_min_interval: i64,
    /// How long two identical notifications fold into one, in milliseconds.
    /// Zero keeps every notification its own.
    pub coalesce_window: i64,
    /// Whether a timed toast draws the thin bar that counts its lifetime down.
    /// Off unless the file asks: a card that is about to leave is not news the
    /// corner has to shout, and the bar is one more moving thing in a stack
    /// that already fades in.
    pub toast_progress: bool,
    /// The rules a notification is measured against before it is stored, in
    /// the order the file wrote them.
    pub rules: Vec<Rule>,
    /// Whether the HUD surface is drawn at all: the brightness/volume card a
    /// keybinding asks for, and the daemon's own do-not-disturb and reload
    /// notices.
    pub hud: bool,
    /// How long a HUD stays on screen, in milliseconds.
    pub hud_timeout: i64,
    /// The square a HUD is drawn in, in pixels.
    pub hud_size: i32,
    /// Where the HUD card sits on the output.
    pub hud_position: ToastPosition,
    /// Values that were readable but unusable, and were therefore ignored.
    pub warnings: Vec<String>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            style: Style::default(),
            style_css: None,
            do_not_disturb: false,
            timeout: DEFAULT_TIMEOUT_MS,
            max_toasts: DEFAULT_MAX_TOASTS,
            max_history: DEFAULT_MAX_HISTORY,
            persist: true,
            position: ToastPosition::default(),
            toast_width: DEFAULT_TOAST_WIDTH,
            panel_width: DEFAULT_PANEL_WIDTH,
            margin: DEFAULT_MARGIN,
            layer: SurfaceLayer::default(),
            output: None,
            sound: None,
            sound_file: None,
            sound_player: None,
            sound_min_interval: DEFAULT_SOUND_INTERVAL_MS,
            coalesce_window: DEFAULT_COALESCE_MS as i64,
            toast_progress: false,
            rules: Vec::new(),
            hud: true,
            hud_timeout: DEFAULT_HUD_TIMEOUT_MS,
            hud_size: DEFAULT_HUD_SIZE,
            hud_position: ToastPosition::TopRight,
            warnings: Vec::new(),
        }
    }
}

impl Settings {
    /// The settings one alist from `(gna config)` describes.
    ///
    /// Every field starts at `Settings::default`, so a key that is absent, `#f`
    /// or unknown leaves it alone.  A key that is present but unusable is
    /// recorded in [`Settings::warnings`] and also left alone, because a typo
    /// is worth reporting and not worth losing the rest of the file over.
    pub fn from_alist(entries: &[(String, SchemeValue)]) -> Self {
        let mut settings = Self::default();

        for (key, value) in entries {
            // `#f` is the language's "unset"; it is never a warning.
            if *value == SchemeValue::Bool(false) {
                continue;
            }

            match key.as_str() {
                "style-css" => match text(value) {
                    Some(path) => settings.style_css = Some(PathBuf::from(path)),
                    None => settings.warn(key, "a path", value),
                },
                "foreground" => match text(value) {
                    Some(text) => settings.style.foreground = Some(text),
                    None => settings.warn(key, "a colour", value),
                },
                "background" => match text(value) {
                    Some(text) => settings.style.background = Some(text),
                    None => settings.warn(key, "a colour", value),
                },
                "accent" => match text(value) {
                    Some(text) => settings.style.accent = Some(text),
                    None => settings.warn(key, "a colour", value),
                },
                "border-color" => match text(value) {
                    Some(text) => settings.style.border_color = Some(text),
                    None => settings.warn(key, "a colour", value),
                },
                "radius" => match integer(value) {
                    Some(radius) => settings.style.radius = clamp_i32(radius),
                    None => settings.warn(key, "a whole number", value),
                },
                "opacity" => match number(value) {
                    Some(opacity) => settings.style.opacity = opacity.clamp(0.0, 1.0),
                    None => settings.warn(key, "a number", value),
                },
                "top-margin" => match integer(value) {
                    Some(margin) => settings.style.top_margin = clamp_i32(margin),
                    None => settings.warn(key, "a whole number", value),
                },
                "font" => match text(value) {
                    Some(text) => settings.style.font = Some(text),
                    None => settings.warn(key, "a font family", value),
                },
                "font-size" => match text(value) {
                    Some(text) => settings.style.font_size = Some(text),
                    None => settings.warn(key, "a font size", value),
                },
                "do-not-disturb?" => match flag(value) {
                    Some(flag) => settings.do_not_disturb = flag,
                    None => settings.warn(key, "#t or #f", value),
                },
                "timeout" => match integer(value) {
                    Some(timeout) => settings.timeout = timeout.clamp(0, i64::from(i32::MAX)),
                    None => settings.warn(key, "milliseconds", value),
                },
                "max-toasts" => match integer(value) {
                    Some(limit) => {
                        settings.max_toasts =
                            (limit.max(1) as u64).min(MAX_TOAST_LIMIT as u64) as usize;
                    }
                    None => settings.warn(key, "a whole number", value),
                },
                "max-history" => match integer(value) {
                    Some(limit) => {
                        settings.max_history =
                            (limit.max(1) as u64).min(MAX_HISTORY_LIMIT as u64) as usize;
                    }
                    None => settings.warn(key, "a whole number", value),
                },
                // `#f` already means "unset" in this language, so persistence
                // is described by its absence rather than by a positive flag
                // that could never be turned off.
                "ephemeral?" => match flag(value) {
                    Some(flag) => settings.persist = !flag,
                    None => settings.warn(key, "#t or #f", value),
                },
                "position" => match text(value).as_deref().and_then(ToastPosition::parse) {
                    Some(position) => settings.position = position,
                    None => settings.warn(
                        key,
                        "top-right, top-left, top-center, bottom-right, bottom-left or bottom-center",
                        value,
                    ),
                },
                "toast-width" => match integer(value) {
                    Some(width) => {
                        settings.toast_width =
                            width.clamp(i64::from(MIN_TOAST_WIDTH), i64::from(MAX_WIDTH)) as i32;
                    }
                    None => settings.warn(key, "pixels", value),
                },
                "panel-width" => match integer(value) {
                    Some(width) => {
                        settings.panel_width =
                            width.clamp(i64::from(MIN_PANEL_WIDTH), i64::from(MAX_WIDTH)) as i32;
                    }
                    None => settings.warn(key, "pixels", value),
                },
                "margin" => match integer(value) {
                    Some(margin) => settings.margin = margin.clamp(0, i64::from(MAX_MARGIN)) as i32,
                    None => settings.warn(key, "pixels", value),
                },
                "layer" => match text(value).as_deref().and_then(SurfaceLayer::parse) {
                    Some(layer) => settings.layer = layer,
                    None => settings.warn(key, "overlay, top, bottom or background", value),
                },
                "output" => match text(value) {
                    Some(name) if !name.is_empty() => settings.output = Some(name),
                    Some(_) => settings.output = None,
                    None => settings.warn(key, "a connector name", value),
                },
                "sound" => match text(value) {
                    Some(name) if !name.is_empty() => settings.sound = Some(name),
                    Some(_) => settings.sound = None,
                    None => settings.warn(key, "a sound file or a shipped sound name", value),
                },
                "sound-player" => match text(value) {
                    Some(name) if !name.is_empty() => settings.sound_player = Some(name),
                    Some(_) => settings.sound_player = None,
                    None => settings.warn(key, "a player name or a program path", value),
                },
                "sound-min-interval" => match integer(value) {
                    Some(interval) => {
                        settings.sound_min_interval = interval.clamp(0, MAX_SOUND_INTERVAL_MS);
                    }
                    None => settings.warn(key, "milliseconds", value),
                },
                "coalesce-window" => match integer(value) {
                    Some(window) => {
                        settings.coalesce_window = window.clamp(0, MAX_SOUND_INTERVAL_MS);
                    }
                    None => settings.warn(key, "milliseconds", value),
                },
                // The countdown bar under a toast is off unless the file asks
                // for it.  Off is the default, so the switch that turns it on
                // is a positive one: `#f` already means "unset" here, which is
                // the same reason `#:no-hud?` and `#:ephemeral?` are spelled
                // the way they are.
                "toast-progress?" => match flag(value) {
                    Some(flag) => settings.toast_progress = flag,
                    None => settings.warn(key, "#t or #f", value),
                },
                // The HUD is the card a brightness or volume key asks for.  It
                // is on by default, and `#f` already means "unset" here, so the
                // switch that turns it off is a positive one -- the same reason
                // `#:ephemeral?` is spelled that way rather than `#:persist?`.
                "no-hud?" => match flag(value) {
                    Some(flag) => settings.hud = !flag,
                    None => settings.warn(key, "#t or #f", value),
                },
                "hud-timeout" => match integer(value) {
                    Some(timeout) => {
                        settings.hud_timeout = timeout.clamp(MIN_HUD_TIMEOUT_MS, MAX_HUD_TIMEOUT_MS);
                    }
                    None => settings.warn(key, "milliseconds", value),
                },
                "hud-size" => match integer(value) {
                    Some(size) => {
                        settings.hud_size =
                            size.clamp(i64::from(MIN_HUD_SIZE), i64::from(MAX_HUD_SIZE)) as i32;
                    }
                    None => settings.warn(key, "pixels", value),
                },
                "hud-position" => match text(value).as_deref().and_then(ToastPosition::parse) {
                    Some(position) => settings.hud_position = position,
                    None => settings.warn(
                        key,
                        "top-right, top-left, top-center, bottom-right, bottom-left or bottom-center",
                        value,
                    ),
                },
                // Rules are a list of `gna-rule` alists; an entry that is not
                // one is named and skipped, so one bad rule costs one rule.
                "rules" => match value {
                    SchemeValue::List(items) => {
                        for (position, item) in items.iter().enumerate() {
                            match item {
                                SchemeValue::Alist(entries) => {
                                    let (rule, warnings) = rule_from_alist(entries, position + 1);

                                    settings.rules.push(rule);
                                    settings.warnings.extend(warnings);
                                }
                                other => settings.warnings.push(format!(
                                    "'rules' entry {} wants a rule from (gna-rule); ignoring {}",
                                    position + 1,
                                    render_value(other)
                                )),
                            }
                        }
                    }
                    _ => settings.warn("rules", "a list of rules", value),
                },
                // A key this build does not know is the file's business, not an
                // error: a newer configuration must still load.
                _ => {}
            }
        }

        settings
    }

    /// Read the stylesheet [`Settings::style_css`] names into `style.css`.
    ///
    /// A relative path is relative to the settings file, not to the working
    /// directory: a configuration and its stylesheet travel together.
    #[cfg(feature = "guile")]
    fn resolve_style_css(&mut self, config: &Path) {
        let Some(path) = self.style_css.clone() else {
            self.style.css = None;

            return;
        };
        let path = if path.is_absolute() {
            path
        } else {
            config
                .parent()
                .map(|directory| directory.join(&path))
                .unwrap_or(path)
        };

        match std::fs::read_to_string(&path) {
            Ok(css) => {
                self.style_css = Some(path);
                self.style.css = Some(css);
            }
            Err(error) => {
                self.style.css = None;
                self.warnings
                    .push(format!("could not read {}: {error}", path.display()));
                self.style_css = Some(path);
            }
        }
    }

    /// Resolve `#:sound` and every rule's `#:sound` to a file, the way the
    /// stylesheet is resolved: a bare name is one of the shipped sounds, a
    /// relative path is relative to the settings file, and an absolute path is
    /// itself.  A sound that is not there is a warning and a silence, not a
    /// daemon that refuses to start.
    #[cfg(feature = "guile")]
    fn resolve_sounds(&mut self, config: &Path) {
        if let Some(name) = self.sound.clone() {
            match crate::sound::resolve(&name, Some(config)) {
                Some(path) => self.sound_file = Some(path),
                None => {
                    self.sound_file = None;

                    self.warnings
                        .push(format!("could not find the sound {name}"));
                }
            }
        }

        for (position, rule) in self.rules.iter_mut().enumerate() {
            let Some(name) = rule.sound.clone() else {
                continue;
            };

            match crate::sound::resolve(&name, Some(config)) {
                Some(path) => rule.sound = Some(path.to_string_lossy().into_owned()),
                None => {
                    self.warnings.push(format!(
                        "'rules' entry {}: could not find the sound {name}; the rule stays silent",
                        position + 1
                    ));
                    rule.sound = None;
                }
            }
        }
    }

    /// Replace the stylesheet, path and contents both.  A `--style-css` on the
    /// command line is applied this way, on every load, so it keeps beating the
    /// configured one.
    pub fn set_style_css(&mut self, path: PathBuf, css: String) {
        self.style_css = Some(path);
        self.style.css = Some(css);
    }

    /// The settings as `--print-config` writes them: one key per line, in the
    /// order a settings file would read them, with `-` for "unset".  The rules
    /// follow the settings: a count, then one line each, because "which rule
    /// matched?" is the question a bug report has to answer.
    pub fn render(&self, config: &Path) -> String {
        let show = |value: &Option<String>| value.clone().unwrap_or_else(|| "-".to_owned());
        let mut rendered = format!(
            "gna {VERSION} settings\n\
             config: {}\n\
             style-css: {}\n\
             foreground: {}\n\
             background: {}\n\
             accent: {}\n\
             border-color: {}\n\
             radius: {}\n\
             opacity: {}\n\
             top-margin: {}\n\
             font: {}\n\
             font-size: {}\n\
             do-not-disturb: {}\n\
             timeout: {}\n\
             max-toasts: {}\n\
             max-history: {}\n\
             persist: {}\n\
             history-file: {}\n\
             position: {}\n\
             toast-width: {}\n\
             panel-width: {}\n\
             margin: {}\n\
             layer: {}\n\
             output: {}\n\
             sound: {}\n\
             sound-player: {}\n\
             sound-min-interval: {}\n\
             coalesce-window: {}\n\
             toast-progress: {}\n\
             hud: {}\n\
             hud-timeout: {}\n\
             hud-size: {}\n\
             hud-position: {}\n\
             rules: {}\n",
            config.display(),
            self.style_css
                .as_ref()
                .map(|path| path.display().to_string())
                .unwrap_or_else(|| "-".to_owned()),
            show(&self.style.foreground),
            show(&self.style.background),
            show(&self.style.accent),
            show(&self.style.border_color),
            self.style.radius,
            self.style.opacity,
            self.style.top_margin,
            show(&self.style.font),
            show(&self.style.font_size),
            self.do_not_disturb,
            self.timeout,
            self.max_toasts,
            self.max_history,
            self.persist,
            if self.persist {
                history_path().display().to_string()
            } else {
                "-".to_owned()
            },
            self.position.name(),
            self.toast_width,
            self.panel_width,
            self.margin,
            self.layer.name(),
            self.output.as_deref().unwrap_or("-"),
            show(
                &self
                    .sound_file
                    .as_ref()
                    .map(|path| path.display().to_string())
                    .or_else(|| self.sound.clone()),
            ),
            show(&self.sound_player),
            self.sound_min_interval,
            self.coalesce_window,
            self.toast_progress,
            self.hud,
            self.hud_timeout,
            self.hud_size,
            self.hud_position.name(),
            self.rules.len(),
        );

        for (position, rule) in self.rules.iter().enumerate() {
            rendered.push_str(&format!("rule {}: {}\n", position + 1, rule.describe()));
        }

        rendered
    }

    fn warn(&mut self, key: &str, expected: &str, value: &SchemeValue) {
        self.warnings.push(format!(
            "'{key}' wants {expected}; using the default instead of {}",
            render_value(value)
        ));
    }
}

fn text(value: &SchemeValue) -> Option<String> {
    match value {
        SchemeValue::Text(text) | SchemeValue::Symbol(text) => Some(text.clone()),
        _ => None,
    }
}

/// One `(gna-rule ...)` alist as a [`Rule`], with the warnings a value it could
/// not use produced.  `position` is the rule's place in the file, so a warning
/// names the rule a reader has to look at.
fn rule_from_alist(entries: &[(String, SchemeValue)], position: usize) -> (Rule, Vec<String>) {
    let mut rule = Rule::default();
    let mut warnings = Vec::new();

    for (key, value) in entries {
        // `#f` is "unset", so a rule that names no criterion matches anything
        // and a rule that names no decision changes nothing.
        if *value == SchemeValue::Bool(false) {
            continue;
        }

        match key.as_str() {
            "app-name" => rule.app_name = pattern_from(key, value, position, &mut warnings),
            "desktop-entry" => {
                rule.desktop_entry = pattern_from(key, value, position, &mut warnings);
            }
            "summary" => rule.summary = pattern_from(key, value, position, &mut warnings),
            "body" => rule.body = pattern_from(key, value, position, &mut warnings),
            "category" => rule.category = pattern_from(key, value, position, &mut warnings),
            "match-urgency" => match urgency_value(value) {
                Some(urgency) => rule.match_urgency = Some(urgency),
                None => warn_rule(
                    key,
                    value,
                    position,
                    "low, normal, critical or 0-2",
                    &mut warnings,
                ),
            },
            "match-transient?" => match flag(value) {
                Some(flag) => rule.match_transient = Some(flag),
                None => warn_rule(key, value, position, "#t or #f", &mut warnings),
            },
            "match-actionable?" => match flag(value) {
                Some(flag) => rule.match_actionable = Some(flag),
                None => warn_rule(key, value, position, "#t or #f", &mut warnings),
            },
            "ignore?" => match flag(value) {
                Some(flag) => rule.ignore = flag,
                None => warn_rule(key, value, position, "#t or #f", &mut warnings),
            },
            "sticky?" => match flag(value) {
                Some(flag) => rule.sticky = flag,
                None => warn_rule(key, value, position, "#t or #f", &mut warnings),
            },
            "timeout" => match integer(value) {
                Some(timeout) => rule.timeout = Some(timeout.clamp(0, i64::from(i32::MAX)) as i32),
                None => warn_rule(key, value, position, "milliseconds", &mut warnings),
            },
            "urgency" => match urgency_value(value) {
                Some(urgency) => rule.set_urgency = Some(urgency),
                None => warn_rule(
                    key,
                    value,
                    position,
                    "low, normal, critical or 0-2",
                    &mut warnings,
                ),
            },
            "transient?" => match flag(value) {
                Some(transient) => rule.set_transient = Some(transient),
                None => warn_rule(key, value, position, "#t or #f", &mut warnings),
            },
            "sound" => match text(value) {
                Some(sound) if !sound.is_empty() => rule.sound = Some(sound),
                Some(_) => rule.mute = true,
                None => warn_rule(
                    key,
                    value,
                    position,
                    "a sound file or a shipped sound name",
                    &mut warnings,
                ),
            },
            "mute?" => match flag(value) {
                Some(flag) => rule.mute = flag,
                None => warn_rule(key, value, position, "#t or #f", &mut warnings),
            },
            // A key this build does not know is the file's business.
            _ => {}
        }
    }

    (rule, warnings)
}

fn pattern_from(
    key: &str,
    value: &SchemeValue,
    position: usize,
    warnings: &mut Vec<String>,
) -> Option<Pattern> {
    match text(value) {
        Some(text) => Some(Pattern::new(&text)),
        None => {
            warn_rule(key, value, position, "text", warnings);

            None
        }
    }
}

fn warn_rule(
    key: &str,
    value: &SchemeValue,
    position: usize,
    expected: &str,
    warnings: &mut Vec<String>,
) {
    warnings.push(format!(
        "'rules' entry {position}: '{key}' wants {expected}; ignoring {}",
        render_value(value)
    ));
}

fn urgency_value(value: &SchemeValue) -> Option<u8> {
    match value {
        SchemeValue::Symbol(text) | SchemeValue::Text(text) => urgency(text),
        SchemeValue::Integer(number) => Some(urgency_from_number(*number)),
        SchemeValue::Number(number) if number.is_finite() => {
            Some(urgency_from_number(number.round() as i64))
        }
        _ => None,
    }
}

fn integer(value: &SchemeValue) -> Option<i64> {
    match value {
        SchemeValue::Integer(number) => Some(*number),
        SchemeValue::Number(number) if number.is_finite() => Some(number.round() as i64),
        _ => None,
    }
}

fn number(value: &SchemeValue) -> Option<f64> {
    match value {
        SchemeValue::Integer(number) => Some(*number as f64),
        SchemeValue::Number(number) if number.is_finite() => Some(*number),
        _ => None,
    }
}

fn flag(value: &SchemeValue) -> Option<bool> {
    match value {
        SchemeValue::Bool(flag) => Some(*flag),
        _ => None,
    }
}

fn clamp_i32(value: i64) -> i32 {
    value.clamp(0, i64::from(i32::MAX)) as i32
}

/// How a value reads in a warning, so the message quotes the file.
fn render_value(value: &SchemeValue) -> String {
    match value {
        SchemeValue::Bool(flag) => (if *flag { "#t" } else { "#f" }).to_owned(),
        SchemeValue::Integer(number) => number.to_string(),
        SchemeValue::Number(number) => number.to_string(),
        SchemeValue::Text(text) => format!("\"{text}\""),
        SchemeValue::Symbol(symbol) => format!("'{symbol}"),
        SchemeValue::List(_) => "(a list)".to_owned(),
        SchemeValue::Alist(_) => "(an alist)".to_owned(),
        SchemeValue::Other => "(an unsupported value)".to_owned(),
    }
}

// ---------------------------------------------------------------------------
// A build without the settings language
// ---------------------------------------------------------------------------

/// A build without Guile has no settings file to read, and says so where the
/// rest of the program is not looking: `install` succeeds, so a daemon started
/// without the feature runs on the built-in defaults instead of refusing to
/// start over a language it does not carry.
#[cfg(not(feature = "guile"))]
pub fn install() -> Result<(), String> {
    Ok(())
}

/// The settings a build without Guile runs with: the defaults, plus one warning
/// that a file the user asked for was not read.  A missing file is the
/// defaults with nothing to say, exactly as with Guile.
#[cfg(not(feature = "guile"))]
pub fn load(config: &Path) -> Result<Settings, String> {
    let mut settings = Settings::default();

    if config.is_file() {
        settings.warnings.push(format!(
            "{} was not read: this build has no Guile, so the built-in defaults are in force",
            config.display()
        ));
    }

    Ok(settings)
}

// ---------------------------------------------------------------------------
// The runtime
// ---------------------------------------------------------------------------

/// Guile is global and thread-affine, so the process keeps exactly one runtime
/// and reuses it: every reload evaluates into the same interpreter.
#[cfg(feature = "guile")]
enum Slot {
    Unstarted,
    Ready(Guile),
    Failed(String),
}

#[cfg(feature = "guile")]
thread_local! {
    static RUNTIME: RefCell<Slot> = const { RefCell::new(Slot::Unstarted) };
}

/// Start Guile once, with `(gna config)` on its load path.  Later calls are
/// no-ops, including the failed one: a runtime that did not start is not worth
/// starting twice.
#[cfg(feature = "guile")]
pub fn install() -> Result<(), String> {
    RUNTIME.with(|slot| {
        let mut slot = slot.borrow_mut();

        if matches!(*slot, Slot::Unstarted) {
            *slot = match Guile::init(&scheme_paths()) {
                Ok(guile) => Slot::Ready(guile),
                Err(error) => Slot::Failed(format!("could not start Guile: {error}")),
            };
        }

        match &*slot {
            Slot::Ready(_) => Ok(()),
            Slot::Failed(message) => Err(message.clone()),
            Slot::Unstarted => Err("Guile was not started".to_owned()),
        }
    })
}

/// Read `config` and return the settings it describes.
///
/// A file that does not exist is the defaults, not a failure.  A file that
/// raises, or that answers something other than an alist, is a failure the
/// caller reports while it keeps whatever it was using.
#[cfg(feature = "guile")]
pub fn load(config: &Path) -> Result<Settings, String> {
    if !config.is_file() {
        return Ok(Settings::default());
    }

    install()?;

    RUNTIME.with(|slot| {
        let slot = slot.borrow();
        let Slot::Ready(guile) = &*slot else {
            return Err("Guile is not running".to_owned());
        };

        guile
            .load(config)
            .map_err(|error| format!("could not read {}: {error}", config.display()))?;

        let value = guile.settings().map_err(|error| {
            format!(
                "could not read the settings {} describe: {error}",
                config.display()
            )
        })?;
        let entries = match value {
            SchemeValue::Alist(entries) => entries,
            // `(gna-settings)` answers `'()` before anything was configured,
            // and an empty alist reads the same way: the defaults.
            SchemeValue::List(items) if items.is_empty() => Vec::new(),
            other => {
                return Err(format!(
                    "(gna-settings) answered {} instead of an alist",
                    crate::scheme::describe(&other)
                ));
            }
        };

        let mut settings = Settings::from_alist(&entries);

        settings.resolve_style_css(config);
        settings.resolve_sounds(config);

        Ok(settings)
    })
}

/// The settings file a daemon reads when no path is given.
pub fn default_config_path() -> PathBuf {
    config_directory().join("gna/settings.scm")
}

/// `$XDG_CONFIG_HOME`, or `~/.config` when it is unset.
pub fn config_directory() -> PathBuf {
    if let Some(directory) = std::env::var_os("XDG_CONFIG_HOME").filter(|value| !value.is_empty()) {
        return PathBuf::from(directory);
    }

    if let Some(home) = std::env::var_os("HOME").filter(|value| !value.is_empty()) {
        return PathBuf::from(home).join(".config");
    }

    PathBuf::from(".")
}

/// `$XDG_STATE_HOME`, or `~/.local/state` when it is unset.  Notification
/// history is state, not configuration: it is written by the daemon, not by
/// the user, and losing it must never cost a setting.
pub fn state_directory() -> PathBuf {
    if let Some(directory) = std::env::var_os("XDG_STATE_HOME").filter(|value| !value.is_empty()) {
        return PathBuf::from(directory);
    }

    if let Some(home) = std::env::var_os("HOME").filter(|value| !value.is_empty()) {
        return PathBuf::from(home).join(".local/state");
    }

    PathBuf::from(".")
}

/// Where the history lives unless `#:ephemeral?` is on.
pub fn history_path() -> PathBuf {
    state_directory().join("gna/history.ini")
}

#[cfg(feature = "guile")]
/// The directories `(gna config)` may live in, most specific first.
///
/// Only paths the user or the installer chose: a packaged daemon must not load
/// whatever happens to sit beside the caller, so the working directory is never
/// a candidate.
pub fn scheme_paths() -> Vec<PathBuf> {
    let mut candidates = Vec::new();

    if let Some(directory) = std::env::var_os("GNA_SCHEME_DIR").filter(|value| !value.is_empty()) {
        candidates.push(PathBuf::from(directory));
    }

    if let Ok(executable) = std::env::current_exe()
        && let Some(bin) = executable.parent()
        && let Some(prefix) = bin.parent()
    {
        candidates.push(prefix.join("share/guile/site/3.0"));
    }

    // A development build finds the checkout's own Scheme, which is where the
    // language is written; a packaged build never has this path.
    #[cfg(debug_assertions)]
    candidates.push(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("scheme"));

    candidates.push(PathBuf::from("/usr/share/guile/site/3.0"));

    let mut paths = Vec::new();

    for candidate in candidates {
        let directory = std::fs::canonicalize(&candidate).unwrap_or(candidate);

        if directory.is_dir() && !paths.contains(&directory) {
            paths.push(directory);
        }
    }

    paths
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_default_config_path_is_under_the_config_directory() {
        let path = default_config_path();

        assert!(path.ends_with("gna/settings.scm"));
    }

    #[test]
    fn the_defaults_are_todays_behaviour() {
        let settings = Settings::default();

        assert_eq!(settings.style.foreground.as_deref(), Some("#f2f0eb"));
        assert_eq!(settings.style.background.as_deref(), Some("#181b22"));
        assert_eq!(settings.style.accent.as_deref(), Some("#7aa2f7"));
        assert_eq!(settings.style.border_color, None);
        assert_eq!(settings.style.radius, 14);
        assert_eq!(settings.style.opacity, 1.0);
        assert_eq!(settings.style.top_margin, 12);
        assert_eq!(settings.style.font, None);
        assert_eq!(settings.style.css, None);
        assert_eq!(settings.style_css, None);
        assert!(!settings.do_not_disturb);
        assert_eq!(settings.timeout, DEFAULT_TIMEOUT_MS);
        assert_eq!(settings.max_toasts, DEFAULT_MAX_TOASTS);
        assert_eq!(settings.max_history, DEFAULT_MAX_HISTORY);
        assert!(settings.persist);
        assert!(!settings.toast_progress);
        assert_eq!(settings.position, ToastPosition::TopRight);
        assert!(settings.rules.is_empty());
        assert!(settings.warnings.is_empty());
    }

    #[test]
    fn a_rule_is_read_and_keeps_the_order_of_the_file() {
        let entries = vec![(
            "rules".to_owned(),
            SchemeValue::List(vec![
                SchemeValue::Alist(vec![
                    ("app-name".to_owned(), SchemeValue::Text("Build".to_owned())),
                    ("summary".to_owned(), SchemeValue::Text("*fail*".to_owned())),
                    ("ignore?".to_owned(), SchemeValue::Bool(true)),
                ]),
                SchemeValue::Alist(vec![
                    (
                        "match-urgency".to_owned(),
                        SchemeValue::Symbol("critical".to_owned()),
                    ),
                    ("timeout".to_owned(), SchemeValue::Integer(0)),
                    ("urgency".to_owned(), SchemeValue::Integer(2)),
                    ("sticky?".to_owned(), SchemeValue::Bool(true)),
                ]),
            ]),
        )];
        let settings = Settings::from_alist(&entries);

        assert!(settings.warnings.is_empty(), "{:?}", settings.warnings);
        assert_eq!(settings.rules.len(), 2);
        assert_eq!(
            settings.rules[0]
                .app_name
                .as_ref()
                .map(|pattern| pattern.source()),
            Some("Build")
        );
        assert!(settings.rules[0].ignore);
        assert_eq!(settings.rules[1].match_urgency, Some(2));
        assert_eq!(settings.rules[1].timeout, Some(0));
        assert_eq!(settings.rules[1].set_urgency, Some(2));
        assert!(settings.rules[1].sticky);
    }

    #[test]
    fn a_bad_rule_costs_one_value_and_not_the_rule() {
        let entries = vec![(
            "rules".to_owned(),
            SchemeValue::List(vec![
                SchemeValue::Alist(vec![
                    ("app-name".to_owned(), SchemeValue::Integer(4)),
                    ("ignore?".to_owned(), SchemeValue::Bool(true)),
                ]),
                SchemeValue::Text("not a rule".to_owned()),
            ]),
        )];
        let settings = Settings::from_alist(&entries);

        assert_eq!(settings.rules.len(), 1);
        assert!(
            settings.rules[0].ignore,
            "the rest of the rule still applies"
        );
        assert!(settings.rules[0].app_name.is_none());
        assert_eq!(settings.warnings.len(), 2);
        assert!(settings.warnings[0].contains("'rules' entry 1"));
        assert!(settings.warnings[0].contains("'app-name'"));
        assert!(settings.warnings[1].contains("entry 2"));
    }

    #[test]
    fn a_rule_list_this_language_cannot_read_is_a_warning() {
        let settings = Settings::from_alist(&[(
            "rules".to_owned(),
            SchemeValue::Alist(vec![("app-name".to_owned(), SchemeValue::Integer(1))]),
        )]);

        assert!(settings.rules.is_empty());
        assert_eq!(settings.warnings.len(), 1);
        assert!(settings.warnings[0].contains("'rules'"));
    }

    #[test]
    fn print_config_writes_the_layout() {
        let settings = Settings {
            toast_width: 520,
            panel_width: 300,
            margin: 16,
            layer: SurfaceLayer::Bottom,
            output: Some("HDMI-A-1".to_owned()),
            position: ToastPosition::TopCenter,
            ..Settings::default()
        };
        let rendered = settings.render(Path::new("/tmp/settings.scm"));

        assert!(rendered.contains("position: top-center\n"));
        assert!(rendered.contains("toast-width: 520\n"));
        assert!(rendered.contains("panel-width: 300\n"));
        assert!(rendered.contains("margin: 16\n"));
        assert!(rendered.contains("layer: bottom\n"));
        assert!(rendered.contains("output: HDMI-A-1\n"));
    }

    #[test]
    fn print_config_lists_each_rule() {
        let settings = Settings {
            rules: vec![crate::rules::Rule {
                app_name: Some(crate::rules::Pattern::new("Build")),
                ignore: true,
                ..crate::rules::Rule::default()
            }],
            ..Settings::default()
        };
        let rendered = settings.render(Path::new("/tmp/settings.scm"));

        assert!(rendered.contains("rules: 1\n"));
        assert!(rendered.contains("rule 1: app-name=\"Build\" => ignore\n"));
    }

    #[test]
    fn hud_settings_are_read_and_clamped() {
        let settings = Settings::from_alist(&[
            ("no-hud?".to_owned(), SchemeValue::Bool(true)),
            ("hud-timeout".to_owned(), SchemeValue::Integer(2_500)),
            ("hud-size".to_owned(), SchemeValue::Integer(200)),
            (
                "hud-position".to_owned(),
                SchemeValue::Symbol("bottom-left".to_owned()),
            ),
        ]);

        assert!(settings.warnings.is_empty(), "{:?}", settings.warnings);
        assert!(!settings.hud);
        assert_eq!(settings.hud_timeout, 2_500);
        assert_eq!(settings.hud_size, 200);
        assert_eq!(settings.hud_position, ToastPosition::BottomLeft);

        // A HUD that lives for a millisecond or covers the screen is not a HUD.
        let clamped = Settings::from_alist(&[
            ("hud-timeout".to_owned(), SchemeValue::Integer(1)),
            ("hud-size".to_owned(), SchemeValue::Integer(99_999)),
        ]);

        assert_eq!(clamped.hud_timeout, 200);
        assert_eq!(clamped.hud_size, 400);

        let unusable = Settings::from_alist(&[
            ("no-hud?".to_owned(), SchemeValue::Text("yes".to_owned())),
            (
                "hud-position".to_owned(),
                SchemeValue::Symbol("middle".to_owned()),
            ),
        ]);

        assert!(unusable.hud, "an unusable value leaves the default");
        assert_eq!(unusable.hud_position, ToastPosition::TopRight);
        assert_eq!(unusable.warnings.len(), 2);
    }

    #[test]
    fn print_config_writes_the_hud() {
        let settings = Settings {
            hud: false,
            hud_timeout: 900,
            hud_size: 120,
            hud_position: ToastPosition::TopCenter,
            ..Settings::default()
        };
        let rendered = settings.render(Path::new("/tmp/settings.scm"));

        assert!(rendered.contains("hud: false\n"));
        assert!(rendered.contains("hud-timeout: 900\n"));
        assert!(rendered.contains("hud-size: 120\n"));
        assert!(rendered.contains("hud-position: top-center\n"));
    }

    #[test]
    fn the_hud_is_on_by_default() {
        let settings = Settings::default();

        assert!(settings.hud);
        assert_eq!(settings.hud_timeout, DEFAULT_HUD_TIMEOUT_MS);
        assert_eq!(settings.hud_size, DEFAULT_HUD_SIZE);
        assert_eq!(settings.hud_position, ToastPosition::TopRight);
    }

    #[test]
    fn the_history_path_is_under_the_state_directory() {
        assert!(history_path().ends_with("gna/history.ini"));
    }

    #[test]
    fn the_layout_defaults_are_todays_surfaces() {
        let settings = Settings::default();

        assert_eq!(settings.toast_width, DEFAULT_TOAST_WIDTH);
        assert_eq!(settings.panel_width, DEFAULT_PANEL_WIDTH);
        assert_eq!(settings.margin, DEFAULT_MARGIN);
        assert_eq!(settings.layer, SurfaceLayer::Overlay);
        assert_eq!(settings.output, None);
    }

    #[test]
    fn the_layout_is_read_and_clamped() {
        let entries = vec![
            ("toast-width".to_owned(), SchemeValue::Integer(520)),
            ("panel-width".to_owned(), SchemeValue::Integer(600)),
            ("margin".to_owned(), SchemeValue::Integer(20)),
            ("layer".to_owned(), SchemeValue::Symbol("top".to_owned())),
            ("output".to_owned(), SchemeValue::Text("eDP-1".to_owned())),
            (
                "position".to_owned(),
                SchemeValue::Symbol("bottom-center".to_owned()),
            ),
        ];
        let settings = Settings::from_alist(&entries);

        assert!(settings.warnings.is_empty(), "{:?}", settings.warnings);
        assert_eq!(settings.toast_width, 520);
        assert_eq!(settings.panel_width, 600);
        assert_eq!(settings.margin, 20);
        assert_eq!(settings.layer, SurfaceLayer::Top);
        assert_eq!(settings.output.as_deref(), Some("eDP-1"));
        assert_eq!(settings.position, ToastPosition::BottomCenter);

        let clamped = Settings::from_alist(&[
            ("toast-width".to_owned(), SchemeValue::Integer(1)),
            ("panel-width".to_owned(), SchemeValue::Integer(99_999)),
            ("margin".to_owned(), SchemeValue::Integer(-4)),
        ]);

        assert_eq!(clamped.toast_width, 200);
        assert_eq!(clamped.panel_width, 1_600);
        assert_eq!(clamped.margin, 0);

        let unusable = Settings::from_alist(&[
            ("layer".to_owned(), SchemeValue::Text("below".to_owned())),
            ("output".to_owned(), SchemeValue::Integer(1)),
            ("margin".to_owned(), SchemeValue::Text("wide".to_owned())),
        ]);

        assert_eq!(unusable.layer, SurfaceLayer::Overlay);
        assert_eq!(unusable.output, None);
        assert_eq!(unusable.margin, DEFAULT_MARGIN);
        assert_eq!(unusable.warnings.len(), 3);
    }

    #[test]
    fn sound_settings_are_read_and_clamped() {
        let settings = Settings::from_alist(&[
            ("sound".to_owned(), SchemeValue::Text("chime".to_owned())),
            (
                "sound-player".to_owned(),
                SchemeValue::Text("paplay".to_owned()),
            ),
            ("sound-min-interval".to_owned(), SchemeValue::Integer(500)),
            ("coalesce-window".to_owned(), SchemeValue::Integer(250)),
        ]);

        assert!(settings.warnings.is_empty(), "{:?}", settings.warnings);
        assert_eq!(settings.sound.as_deref(), Some("chime"));
        assert_eq!(settings.sound_player.as_deref(), Some("paplay"));
        assert_eq!(settings.sound_min_interval, 500);
        assert_eq!(settings.coalesce_window, 250);

        let clamped = Settings::from_alist(&[
            ("sound-min-interval".to_owned(), SchemeValue::Integer(-10)),
            ("coalesce-window".to_owned(), SchemeValue::Integer(999_999)),
        ]);

        assert_eq!(clamped.sound_min_interval, 0);
        assert_eq!(clamped.coalesce_window, 60_000);

        let unusable = Settings::from_alist(&[
            ("sound".to_owned(), SchemeValue::Integer(1)),
            (
                "coalesce-window".to_owned(),
                SchemeValue::Text("soon".to_owned()),
            ),
        ]);

        assert_eq!(unusable.sound, None);
        assert_eq!(unusable.coalesce_window, DEFAULT_COALESCE_MS as i64);
        assert_eq!(unusable.warnings.len(), 2);
    }

    #[test]
    fn a_rule_can_name_a_sound_or_mute() {
        let settings = Settings::from_alist(&[(
            "rules".to_owned(),
            SchemeValue::List(vec![
                SchemeValue::Alist(vec![
                    ("app-name".to_owned(), SchemeValue::Text("Mail".to_owned())),
                    ("sound".to_owned(), SchemeValue::Text("bell".to_owned())),
                ]),
                SchemeValue::Alist(vec![
                    ("app-name".to_owned(), SchemeValue::Text("Chat".to_owned())),
                    ("mute?".to_owned(), SchemeValue::Bool(true)),
                ]),
            ]),
        )]);

        assert_eq!(settings.rules[0].sound.as_deref(), Some("bell"));
        assert!(!settings.rules[0].mute);
        assert!(settings.rules[1].mute);
    }

    #[test]
    fn print_config_writes_the_sound() {
        let settings = Settings {
            sound: Some("chime".to_owned()),
            sound_file: Some(PathBuf::from("/usr/share/gna/sounds/chime.wav")),
            sound_player: Some("paplay".to_owned()),
            sound_min_interval: 3000,
            coalesce_window: 500,
            ..Settings::default()
        };
        let rendered = settings.render(Path::new("/tmp/settings.scm"));

        assert!(rendered.contains("sound: /usr/share/gna/sounds/chime.wav\n"));
        assert!(rendered.contains("sound-player: paplay\n"));
        assert!(rendered.contains("sound-min-interval: 3000\n"));
        assert!(rendered.contains("coalesce-window: 500\n"));
    }

    #[test]
    fn the_toast_countdown_is_off_unless_the_file_asks_for_it() {
        // Off is the default, and `#f` already means "unset", so the switch is
        // a positive one: `#:toast-progress? #t` is the only way to a bar.
        assert!(!Settings::default().toast_progress);
        assert!(!Settings::from_alist(&[]).toast_progress);

        let asked =
            Settings::from_alist(&[("toast-progress?".to_owned(), SchemeValue::Bool(true))]);

        assert!(asked.toast_progress);
        assert!(asked.warnings.is_empty(), "{:?}", asked.warnings);

        let unusable = Settings::from_alist(&[(
            "toast-progress?".to_owned(),
            SchemeValue::Text("yes".to_owned()),
        )]);

        assert!(
            !unusable.toast_progress,
            "an unusable value leaves the default"
        );
        assert_eq!(unusable.warnings.len(), 1);
        assert!(unusable.warnings[0].contains("'toast-progress?'"));
    }

    #[test]
    fn print_config_writes_the_toast_countdown() {
        let on = Settings {
            toast_progress: true,
            ..Settings::default()
        };

        assert!(
            on.render(Path::new("/tmp/settings.scm"))
                .contains("toast-progress: true\n")
        );
        assert!(
            Settings::default()
                .render(Path::new("/tmp/settings.scm"))
                .contains("toast-progress: false\n")
        );
    }

    #[test]
    fn an_empty_output_leaves_the_choice_to_the_compositor() {
        let settings =
            Settings::from_alist(&[("output".to_owned(), SchemeValue::Text(String::new()))]);

        assert_eq!(settings.output, None);
        assert!(settings.warnings.is_empty());
    }

    #[test]
    fn history_settings_are_read_and_clamped() {
        let entries = vec![
            ("max-history".to_owned(), SchemeValue::Integer(12)),
            ("ephemeral?".to_owned(), SchemeValue::Bool(true)),
        ];
        let settings = Settings::from_alist(&entries);

        assert_eq!(settings.max_history, 12);
        assert!(!settings.persist);

        let clamped = Settings::from_alist(&[
            ("max-history".to_owned(), SchemeValue::Integer(0)),
            ("ephemeral?".to_owned(), SchemeValue::Text("yes".to_owned())),
        ]);

        assert_eq!(clamped.max_history, 1);
        assert!(clamped.persist, "an unusable value leaves the default");
        assert_eq!(clamped.warnings.len(), 1);
        assert!(clamped.warnings[0].contains("'ephemeral?'"));
    }

    #[cfg(feature = "guile")]
    #[test]
    fn the_scheme_paths_never_include_the_working_directory() {
        for path in scheme_paths() {
            assert!(path.is_absolute(), "{} is relative", path.display());
        }
    }

    #[test]
    fn an_empty_alist_is_the_defaults() {
        assert_eq!(Settings::from_alist(&[]), Settings::default());
    }

    #[test]
    fn a_key_that_is_false_leaves_the_default() {
        let entries = vec![
            ("foreground".to_owned(), SchemeValue::Bool(false)),
            ("max-toasts".to_owned(), SchemeValue::Integer(3)),
        ];
        let settings = Settings::from_alist(&entries);

        assert_eq!(settings.style.foreground.as_deref(), Some("#f2f0eb"));
        assert_eq!(settings.max_toasts, 3);
    }

    #[test]
    fn an_unknown_key_is_ignored() {
        let entries = vec![("future-field".to_owned(), SchemeValue::Integer(1))];
        let settings = Settings::from_alist(&entries);

        assert_eq!(settings, Settings::default());
    }

    #[test]
    fn a_wrong_value_is_a_warning_and_not_a_failure() {
        let entries = vec![
            (
                "position".to_owned(),
                SchemeValue::Symbol("middle".to_owned()),
            ),
            ("radius".to_owned(), SchemeValue::Text("big".to_owned())),
            ("accent".to_owned(), SchemeValue::Text("#ff0000".to_owned())),
        ];
        let settings = Settings::from_alist(&entries);

        assert_eq!(settings.position, ToastPosition::TopRight);
        assert_eq!(settings.style.radius, 14);
        assert_eq!(settings.style.accent.as_deref(), Some("#ff0000"));
        assert_eq!(settings.warnings.len(), 2);
        assert!(settings.warnings[0].contains("'position'"));
        assert!(settings.warnings[1].contains("'radius'"));
    }

    #[test]
    fn limits_are_clamped_to_something_drawable() {
        let entries = vec![
            ("max-toasts".to_owned(), SchemeValue::Integer(0)),
            ("timeout".to_owned(), SchemeValue::Integer(-5)),
            ("opacity".to_owned(), SchemeValue::Number(4.0)),
            ("radius".to_owned(), SchemeValue::Integer(-3)),
        ];
        let settings = Settings::from_alist(&entries);

        assert_eq!(settings.max_toasts, 1);
        assert_eq!(settings.timeout, 0);
        assert_eq!(settings.style.opacity, 1.0);
        assert_eq!(settings.style.radius, 0);
    }
}
