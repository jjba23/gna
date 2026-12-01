// gna -- a notification daemon for the desktop
//
// SPDX-License-Identifier: MIT
// Copyright © Josep Bigorra <jjbigorra@gmail.com>

//! HUDs: the small square card that says what a keybinding just did.
//!
//! A notification is a message from an application.  A HUD is the answer to
//! something *you* did: a brightness key, a volume wheel, a mute, a
//! do-not-disturb toggle.  macOS draws one for brightness and volume, and every
//! phone does the same; the card is the same shape here — an icon, a level and
//! a name, gone in a second.
//!
//! A HUD is not a notification.  It is never stored, never counted as unread,
//! never suppressed by do-not-disturb, and it never plays a sound: the key that
//! changed the volume has already made its own.  A script asks for one over the
//! control interface (`ShowHud`) or with `gna --hud`, and the daemon itself uses
//! one where a notification would be the wrong shape — the do-not-disturb
//! switch and an explicit settings reload.
//!
//! What a HUD says is plain data ([`Hud`], [`HudKind`]) so it is testable
//! without a display; [`HudSurface`] is the one window that draws it.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use gtk::gio;
use gtk::glib;
use gtk::prelude::*;
use gtk4 as gtk;
#[cfg(feature = "layer-shell")]
use gtk4_layer_shell::{KeyboardMode, LayerShell};

use crate::settings::Settings;
use crate::surface;
use crate::{SurfaceLayer, ToastPosition};

/// The padding the generated stylesheet gives the card, in pixels.  The level
/// bar is sized from it before the window has been allocated once.
const HUD_PADDING: i32 = 18;

thread_local! {
    /// The process draws at most one HUD at a time: a second brightness press
    /// updates the card that is already there instead of stacking a new one.
    static CURRENT: RefCell<Option<HudSurface>> = const { RefCell::new(None) };
}

/// What a HUD is about.  The kind decides the icon and the name the card
/// carries; anything a settings file or a script names that is not one of these
/// is still drawn, as a [`HudKind::Generic`] with the caller's own word.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HudKind {
    Brightness,
    Volume,
    Microphone,
    Backlight,
    DoNotDisturb,
    /// Any other word.  The icon is the request's own, and a monogram of the
    /// word takes over when it names none.
    Generic(String),
}

impl HudKind {
    /// The kind a client meant.  The names people actually type for these are
    /// accepted (`sound` for volume, `mic` for microphone), and anything else
    /// becomes a generic HUD rather than an error: a script that shows a
    /// "Recording" HUD is not asking for a permission slip.
    pub fn parse(text: &str) -> Self {
        let trimmed = text.trim();
        let normalised = trimmed.to_lowercase().replace([' ', '_'], "-");

        match normalised.as_str() {
            "brightness" | "bright" | "display-brightness" | "backlight-brightness" => {
                Self::Brightness
            }
            "volume" | "sound" | "audio" | "speaker" => Self::Volume,
            "microphone" | "mic" | "input" => Self::Microphone,
            "backlight" | "keyboard-backlight" | "kbd-backlight" | "keyboard" => Self::Backlight,
            "dnd" | "do-not-disturb" | "donotdisturb" => Self::DoNotDisturb,
            "" => Self::Generic("HUD".to_owned()),
            // Any other word is the card's own name, as the caller wrote it.
            _ => Self::Generic(capitalised(trimmed)),
        }
    }

    /// The word the control interface and the command line spell it with.
    pub fn name(&self) -> String {
        match self {
            Self::Brightness => "brightness".to_owned(),
            Self::Volume => "volume".to_owned(),
            Self::Microphone => "microphone".to_owned(),
            Self::Backlight => "backlight".to_owned(),
            Self::DoNotDisturb => "dnd".to_owned(),
            Self::Generic(name) => name.clone(),
        }
    }

    /// The heading the card shows.
    pub fn label(&self) -> &str {
        match self {
            Self::Brightness => "Brightness",
            Self::Volume => "Volume",
            Self::Microphone => "Microphone",
            Self::Backlight => "Keyboard backlight",
            Self::DoNotDisturb => "Do not disturb",
            Self::Generic(name) => name,
        }
    }
}

/// One HUD, as a client or the daemon asks for it: what it is about, the level
/// it shows (0–100, or nothing for a state rather than an amount), a line of
/// detail, and whether the thing it describes is muted — which for
/// do-not-disturb means "engaged".
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hud {
    pub kind: HudKind,
    pub value: Option<u8>,
    pub detail: Option<String>,
    pub muted: bool,
    /// An icon of the request's own, by theme name or by path.  Without one the
    /// kind decides, and a generic HUD falls back to a monogram.
    pub icon: Option<String>,
}

impl Hud {
    pub fn new(kind: HudKind) -> Self {
        Self {
            kind,
            value: None,
            detail: None,
            muted: false,
            icon: None,
        }
    }

    /// A HUD for a word of the caller's own: `Hud::generic("Recording")` is the
    /// same request as a client sending the kind `"recording"`.
    pub fn generic(label: &str) -> Self {
        Self::new(HudKind::parse(label))
    }

    /// Add a level.  A value outside 0–100 is brought to the nearest end of the
    /// scale: a HUD that cannot be drawn is worse than one that is wrong by a
    /// percent.
    pub fn with_value(mut self, value: i32) -> Self {
        self.value = Some(value.clamp(0, 100) as u8);

        self
    }

    pub fn with_detail(mut self, detail: &str) -> Self {
        // A detail is a device name as often as it is a word, so it is kept as
        // the caller wrote it, only trimmed.
        let detail = detail.trim();

        if !detail.is_empty() {
            self.detail = Some(detail.to_owned());
        }

        self
    }

    pub fn with_icon(mut self, icon: &str) -> Self {
        let icon = icon.trim();

        if !icon.is_empty() {
            self.icon = Some(icon.to_owned());
        }

        self
    }

    /// Say that the thing this HUD describes is muted -- or, for
    /// do-not-disturb, engaged.  The two are one idea ("this is not going to
    /// interrupt you"), and the kind decides which icon says so and whether
    /// the card shows a bar at all.
    pub fn mute(mut self) -> Self {
        self.muted = true;

        self
    }

    /// The word the card shows where a level would be.  A muted volume or
    /// microphone says "Muted"; a HUD that has no mute at all says nothing,
    /// because "muted" there means "the state it describes is engaged" (which
    /// is what the do-not-disturb card uses it for) and a word would argue with
    /// the detail line.
    pub fn value_text(&self) -> Option<String> {
        if self.muted {
            return match self.kind {
                HudKind::Volume | HudKind::Microphone => Some("Muted".to_owned()),
                _ => None,
            };
        }

        self.value.map(|value| format!("{}%", value.min(100)))
    }

    /// How much of the level bar is filled.  A muted HUD shows no bar: the word
    /// already says everything the empty bar would.
    pub fn level(&self) -> Option<f64> {
        if self.muted {
            return None;
        }

        self.value.map(|value| f64::from(value.min(100)) / 100.0)
    }

    /// The picture the card shows, by icon theme name or as a path; `None` asks
    /// for a monogram of the label, which is what a HUD nobody named an icon
    /// for gets.
    pub fn icon_name(&self) -> Option<String> {
        if let Some(icon) = self.icon.as_deref().filter(|icon| !icon.is_empty()) {
            return Some(icon.to_owned());
        }

        let level = self.value.unwrap_or(100);
        let name = match &self.kind {
            HudKind::Generic(_) => return None,
            HudKind::Brightness => "display-brightness-symbolic",
            HudKind::Volume => match (self.muted, level) {
                (true, _) | (false, 0) => "audio-volume-muted-symbolic",
                (false, 1..=33) => "audio-volume-low-symbolic",
                (false, 34..=66) => "audio-volume-medium-symbolic",
                (false, _) => "audio-volume-high-symbolic",
            },
            HudKind::Microphone => match (self.muted, level) {
                (true, _) | (false, 0) => "microphone-sensitivity-muted-symbolic",
                (false, 1..=33) => "microphone-sensitivity-low-symbolic",
                (false, 34..=66) => "microphone-sensitivity-medium-symbolic",
                (false, _) => "microphone-sensitivity-high-symbolic",
            },
            HudKind::Backlight => "keyboard-brightness-symbolic",
            HudKind::DoNotDisturb => match self.muted {
                true => "notifications-disabled-symbolic",
                false => "preferences-system-notifications-symbolic",
            },
        };

        Some(name.to_owned())
    }
}

/// A HUD from the pieces the control interface and the command line carry: the
/// kind word, a level (`-1` for none), a detail and whether it is muted.  One
/// reader for both, so `gna --hud volume mute` and
/// `gdbus call … ShowHud volume 0 "" true` describe the same card.
pub fn from_parts(kind: &str, value: i32, detail: &str, muted: bool) -> Hud {
    let mut hud = Hud::new(HudKind::parse(kind)).with_detail(detail);

    if value >= 0 {
        hud = hud.with_value(value);
    }

    if muted {
        hud = hud.mute();
    }

    hud
}

/// The HUD the daemon draws for its own news, where a notification would be the
/// wrong shape: a do-not-disturb switch you cannot see the state of is a switch
/// you cannot trust.
pub fn for_do_not_disturb(engaged: bool) -> Hud {
    let hud = Hud::new(HudKind::DoNotDisturb).with_detail(if engaged { "On" } else { "Off" });

    if engaged { hud.mute() } else { hud }
}

/// Ask the process for a HUD.  Answer whether one was drawn: a session with
/// `#:no-hud? #t`, or a process that never created the surface, says no.
pub fn show(hud: Hud) -> bool {
    HudSurface::current().is_some_and(|surface| surface.present(&hud))
}

/// The one HUD window in this process.
#[derive(Clone)]
pub struct HudSurface {
    inner: Rc<RefCell<State>>,
}

struct State {
    window: gtk::ApplicationWindow,
    card: gtk::Box,
    icon: gtk::CenterBox,
    value: gtk::Label,
    track: gtk::Box,
    fill: gtk::Box,
    label: gtk::Label,
    detail: gtk::Label,
    /// The timer that takes the card away again.
    source: Option<glib::SourceId>,
    enabled: bool,
    timeout_ms: i64,
    size: i32,
    position: ToastPosition,
    margin: i32,
    top_margin: i32,
    layer: SurfaceLayer,
    output: Option<String>,
    layered: bool,
    /// What the card is showing, so a settings reload can repaint it.
    painted: Option<Hud>,
}

impl HudSurface {
    /// Build the window, hidden.  A HUD is drawn on the same monitor, in the
    /// same layer and with the same margins as the corner; it is the same
    /// session furniture, so it follows the same settings.
    pub fn new(application: &gtk::Application, settings: &Settings) -> Self {
        let window = surface::window(application, "hud", "Gná HUD");
        let card = gtk::Box::new(gtk::Orientation::Vertical, 0);
        let content = gtk::Box::new(gtk::Orientation::Vertical, 7);
        let icon = gtk::CenterBox::new();
        let value = gtk::Label::new(None);
        let track = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        let fill = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        let label = gtk::Label::new(None);
        let detail = gtk::Label::new(None);

        card.add_css_class("gna-hud");

        // The card is a fixed square; what it says is centred inside it, so a
        // HUD with no detail is not a HUD with everything pushed to the top.
        content.set_halign(gtk::Align::Center);
        content.set_valign(gtk::Align::Center);

        icon.add_css_class("gna-hud-icon");
        icon.set_halign(gtk::Align::Center);
        icon.set_valign(gtk::Align::Center);

        value.add_css_class("gna-hud-value");
        value.set_halign(gtk::Align::Center);

        track.add_css_class("gna-hud-bar");
        track.set_hexpand(true);
        fill.add_css_class("gna-hud-bar-fill");
        fill.set_halign(gtk::Align::Start);
        fill.set_valign(gtk::Align::Fill);
        track.append(&fill);

        label.add_css_class("gna-hud-label");
        label.set_halign(gtk::Align::Center);
        label.set_ellipsize(gtk::pango::EllipsizeMode::End);
        label.set_max_width_chars(16);

        detail.add_css_class("gna-hud-detail");
        detail.set_halign(gtk::Align::Center);
        detail.set_ellipsize(gtk::pango::EllipsizeMode::End);
        detail.set_max_width_chars(18);
        detail.set_visible(false);

        content.append(&icon);
        content.append(&value);
        content.append(&track);
        content.append(&label);
        content.append(&detail);
        card.append(&content);
        window.set_child(Some(&card));

        let layered = crate::layer_shell_available();

        window.set_resizable(false);

        if layered {
            #[cfg(feature = "layer-shell")]
            {
                window.init_layer_shell();
                window.set_namespace(Some("gna-hud"));
                window.set_exclusive_zone(0);
                // A HUD is feedback, not a window: it never takes the keyboard
                // away from what you were doing.
                window.set_keyboard_mode(KeyboardMode::None);
            }
        } else {
            window.set_default_size(settings.hud_size, settings.hud_size);
        }

        let surface = Self {
            inner: Rc::new(RefCell::new(State {
                window,
                card,
                icon,
                value,
                track,
                fill,
                label,
                detail,
                source: None,
                enabled: settings.hud,
                timeout_ms: settings.hud_timeout,
                size: settings.hud_size,
                position: settings.hud_position,
                margin: settings.margin,
                top_margin: settings.style.top_margin,
                layer: settings.layer,
                output: settings.output.clone(),
                layered,
                painted: None,
            })),
        };

        surface.apply_settings(settings);

        // A layer surface has to be mapped once before it can be anchored and
        // mapped again later; every Gná surface is presented hidden for exactly
        // that reason.
        let window = surface.inner.borrow().window.clone();

        window.present();
        window.set_visible(false);

        surface
    }

    pub fn current() -> Option<Self> {
        CURRENT.with(|current| current.borrow().clone())
    }

    pub fn install(surface: Option<Self>) {
        CURRENT.with(|current| *current.borrow_mut() = surface);
    }

    /// Apply everything a settings file decides about the HUD: whether it is
    /// drawn at all, how big and how long it lives, and where it sits.
    pub fn apply_settings(&self, settings: &Settings) {
        let painted = {
            let mut state = self.inner.borrow_mut();
            let size = settings.hud_size;

            state.enabled = settings.hud;
            state.timeout_ms = settings.hud_timeout;
            state.size = size;
            state.position = settings.hud_position;
            state.margin = settings.margin;
            state.top_margin = settings.style.top_margin;
            state.layer = settings.layer;
            state.output = settings.output.clone();

            state.card.set_size_request(size, size);
            state
                .track
                .set_size_request((size - 2 * HUD_PADDING).max(40), -1);
            state
                .icon
                .set_size_request((size / 3).max(28), (size / 3).max(28));
            state.painted.clone()
        };

        self.place();

        // A reload while a HUD is on screen repaints it at the new size, so the
        // card that is up is always the card the settings describe.
        if let Some(hud) = painted {
            self.paint(&hud);
        }
    }

    /// Show `hud`, replace whatever the card was saying, and start the clock
    /// that takes it away.
    pub fn present(&self, hud: &Hud) -> bool {
        let (window, card, enabled) = {
            let state = self.inner.borrow();

            (state.window.clone(), state.card.clone(), state.enabled)
        };

        if !enabled {
            return false;
        }

        self.paint(hud);
        self.restart();

        // Re-adding the class is what restarts the fade: a held brightness key
        // updates the same card, and only a card that was away fades in.
        card.remove_css_class("gna-hud-new");
        card.add_css_class("gna-hud-new");
        window.set_visible(true);

        true
    }

    pub fn hide(&self) {
        let (window, source) = {
            let mut state = self.inner.borrow_mut();

            (state.window.clone(), state.source.take())
        };

        if let Some(source) = source {
            crate::remove_source(source);
        }

        window.set_visible(false);
    }

    fn paint(&self, hud: &Hud) {
        let (icon_holder, value, track, fill, label, detail, card, size) = {
            let mut state = self.inner.borrow_mut();

            state.painted = Some(hud.clone());

            (
                state.icon.clone(),
                state.value.clone(),
                state.track.clone(),
                state.fill.clone(),
                state.label.clone(),
                state.detail.clone(),
                state.card.clone(),
                state.size,
            )
        };
        let pixel = (size / 4).max(22);
        let picture: gtk::Widget = match hud.icon_name() {
            Some(icon) => picture(&icon, pixel).upcast(),
            None => monogram(hud.kind.label(), pixel).upcast(),
        };

        icon_holder.set_center_widget(Some(&picture));

        match hud.value_text() {
            Some(text) => {
                value.set_text(&text);
                value.set_visible(true);
            }
            None => value.set_visible(false),
        }

        match hud.level() {
            Some(fraction) => {
                let width = match track.width() {
                    0 => (size - 2 * HUD_PADDING).max(40),
                    width => width,
                };

                fill.set_size_request((f64::from(width) * fraction).round() as i32, -1);
                track.set_visible(true);
            }
            None => track.set_visible(false),
        }

        label.set_text(hud.kind.label());

        match hud.detail.as_deref() {
            Some(detail_text) => {
                detail.set_text(detail_text);
                detail.set_visible(true);
            }
            None => detail.set_visible(false),
        }

        if hud.muted {
            card.add_css_class("muted");
        } else {
            card.remove_css_class("muted");
        }
    }

    fn restart(&self) {
        let timeout = {
            let mut state = self.inner.borrow_mut();
            let previous = state.source.take();

            if let Some(source) = previous {
                crate::remove_source(source);
            }

            state.timeout_ms
        };

        if timeout <= 0 {
            return;
        }

        let weak = Rc::downgrade(&self.inner);
        let source =
            glib::timeout_add_local_once(Duration::from_millis(timeout as u64), move || {
                if let Some(inner) = weak.upgrade() {
                    let surface = HudSurface { inner };

                    // This source is the one that just fired; forgetting it before
                    // hiding is what keeps the removal a no-op.
                    surface.inner.borrow_mut().source = None;
                    surface.hide();
                }
            });

        self.inner.borrow_mut().source = Some(source);
    }

    fn place(&self) {
        let (layered, window, position, margin, top_margin, layer, output) = {
            let state = self.inner.borrow();

            (
                state.layered,
                state.window.clone(),
                state.position,
                state.margin,
                state.top_margin,
                state.layer,
                state.output.clone(),
            )
        };

        if !layered {
            return;
        }

        #[cfg(feature = "layer-shell")]
        {
            window.set_layer(surface::layer_of(layer));
            let monitor = surface::monitor_for(output.as_deref());

            window.set_monitor(monitor.as_ref());
            surface::place(&window, position, margin, top_margin);
        }

        #[cfg(not(feature = "layer-shell"))]
        {
            let _ = (window, position, margin, top_margin, layer, output);
        }
    }
}

impl Drop for State {
    fn drop(&mut self) {
        if let Some(source) = self.source.take() {
            crate::remove_source(source);
        }

        self.window.destroy();
    }
}

/// One icon for the card: a theme name, a path, or a `file://` URI.  A name the
/// theme does not have paints nothing rather than a broken-image glyph.
fn picture(icon: &str, pixel: i32) -> gtk::Image {
    let image = if let Some(path) = icon
        .starts_with("file://")
        .then(|| gio::File::for_uri(icon).path())
        .flatten()
    {
        gtk::Image::from_file(path)
    } else if std::path::Path::new(icon).is_absolute() {
        gtk::Image::from_file(icon)
    } else {
        gtk::Image::from_icon_name(icon)
    };

    image.set_pixel_size(pixel);

    image
}

/// The letter a HUD nobody chose an icon for shows.
fn monogram(label: &str, pixel: i32) -> gtk::Label {
    let letter = label
        .chars()
        .find(|character| !character.is_whitespace())
        .map(|character| character.to_uppercase().to_string())
        .unwrap_or_else(|| "?".to_owned());
    let label = gtk::Label::new(None);

    label.add_css_class("gna-hud-monogram");
    label.set_markup(&format!(
        "<span size=\"{}\">{}</span>",
        (f64::from(pixel) * 1.1 * 1024.0) as i32,
        crate::format::markup_escape(&letter)
    ));
    label.set_halign(gtk::Align::Center);
    label.set_valign(gtk::Align::Center);

    label
}

fn capitalised(text: &str) -> String {
    let mut characters = text.chars();

    match characters.next() {
        Some(first) => first.to_uppercase().collect::<String>() + characters.as_str(),
        None => "HUD".to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::{Hud, HudKind, for_do_not_disturb, from_parts};

    #[test]
    fn a_kind_reads_the_names_people_write() {
        for text in ["brightness", "Bright", "display-brightness"] {
            assert_eq!(HudKind::parse(text), HudKind::Brightness);
        }

        for text in ["volume", "sound", "audio", "speaker"] {
            assert_eq!(HudKind::parse(text), HudKind::Volume);
        }

        assert_eq!(HudKind::parse("mic"), HudKind::Microphone);
        assert_eq!(HudKind::parse("keyboard-backlight"), HudKind::Backlight);
        assert_eq!(HudKind::parse("Do Not Disturb"), HudKind::DoNotDisturb);
    }

    #[test]
    fn any_other_word_is_a_hud_of_its_own() {
        let kind = HudKind::parse("recording");

        assert_eq!(kind, HudKind::Generic("Recording".to_owned()));
        assert_eq!(kind.label(), "Recording");
        assert_eq!(kind.name(), "Recording");
        assert_eq!(HudKind::parse(""), HudKind::Generic("HUD".to_owned()));
        assert_eq!(
            HudKind::parse("  media "),
            HudKind::Generic("Media".to_owned())
        );
    }

    #[test]
    fn a_hud_speaks_the_control_interface_vocabulary() {
        for (kind, name) in [
            (HudKind::Brightness, "brightness"),
            (HudKind::Volume, "volume"),
            (HudKind::Microphone, "microphone"),
            (HudKind::Backlight, "backlight"),
            (HudKind::DoNotDisturb, "dnd"),
        ] {
            assert_eq!(kind.name(), name);
            assert_eq!(HudKind::parse(name), kind);
        }
    }

    #[test]
    fn the_level_is_a_percentage_and_a_fraction() {
        let hud = Hud::new(HudKind::Volume).with_value(40);

        assert_eq!(hud.value_text().as_deref(), Some("40%"));
        assert_eq!(hud.level(), Some(0.4));

        // A level outside the scale is the nearest end of it.
        assert_eq!(
            Hud::new(HudKind::Volume)
                .with_value(140)
                .value_text()
                .as_deref(),
            Some("100%")
        );
        assert_eq!(
            Hud::new(HudKind::Volume)
                .with_value(-3)
                .value_text()
                .as_deref(),
            Some("0%")
        );
        // No level at all is a state, not an amount.
        assert_eq!(Hud::new(HudKind::DoNotDisturb).value_text(), None);
        assert_eq!(Hud::new(HudKind::DoNotDisturb).level(), None);
    }

    #[test]
    fn muting_says_so_and_takes_the_bar_away() {
        let hud = Hud::new(HudKind::Microphone).with_value(60).mute();

        assert_eq!(hud.value_text().as_deref(), Some("Muted"));
        assert_eq!(hud.level(), None);
        assert_eq!(
            hud.icon_name().as_deref(),
            Some("microphone-sensitivity-muted-symbolic")
        );

        // A kind with no mute of its own says nothing rather than "Off": for
        // the do-not-disturb card, "muted" means engaged, and the detail line
        // already says which state that is.
        assert_eq!(Hud::new(HudKind::Brightness).mute().value_text(), None);
        assert_eq!(Hud::new(HudKind::DoNotDisturb).mute().value_text(), None);
    }

    #[test]
    fn the_icon_follows_the_kind_and_the_level() {
        assert_eq!(
            Hud::new(HudKind::Brightness).icon_name().as_deref(),
            Some("display-brightness-symbolic")
        );
        assert_eq!(
            Hud::new(HudKind::Volume)
                .with_value(10)
                .icon_name()
                .as_deref(),
            Some("audio-volume-low-symbolic")
        );
        assert_eq!(
            Hud::new(HudKind::Volume)
                .with_value(50)
                .icon_name()
                .as_deref(),
            Some("audio-volume-medium-symbolic")
        );
        assert_eq!(
            Hud::new(HudKind::Volume)
                .with_value(90)
                .icon_name()
                .as_deref(),
            Some("audio-volume-high-symbolic")
        );
        assert_eq!(
            Hud::new(HudKind::Volume)
                .with_value(0)
                .icon_name()
                .as_deref(),
            Some("audio-volume-muted-symbolic")
        );
        assert_eq!(
            Hud::new(HudKind::Backlight).icon_name().as_deref(),
            Some("keyboard-brightness-symbolic")
        );
        // A generic HUD has no icon of its own: the card draws a monogram.
        assert_eq!(Hud::generic("recording").icon_name(), None);
        // ... unless the request brings one.
        assert_eq!(
            Hud::generic("recording")
                .with_icon("media-record-symbolic")
                .icon_name()
                .as_deref(),
            Some("media-record-symbolic")
        );
    }

    #[test]
    fn the_pieces_the_control_interface_carries_make_the_same_card() {
        let volume = from_parts("sound", 40, "", false);

        assert_eq!(volume.kind, HudKind::Volume);
        assert_eq!(volume.value, Some(40));
        assert!(!volume.muted);

        let muted = from_parts("volume", 0, " AirPods ", true);

        assert_eq!(muted.value, Some(0));
        assert!(muted.muted);
        assert_eq!(muted.detail.as_deref(), Some("AirPods"));

        // -1 is "no level": a state, not an amount.
        let state = from_parts("dnd", -1, "", false);

        assert_eq!(state.value, None);
        assert!(!state.muted);
        assert_eq!(state.detail, None);
    }

    #[test]
    fn the_do_not_disturb_hud_says_which_state_it_is_in() {
        let on = for_do_not_disturb(true);

        assert_eq!(on.detail.as_deref(), Some("On"));
        assert!(on.muted);
        assert_eq!(
            on.icon_name().as_deref(),
            Some("notifications-disabled-symbolic")
        );

        let off = for_do_not_disturb(false);

        assert_eq!(off.detail.as_deref(), Some("Off"));
        assert!(!off.muted);
        assert_eq!(
            off.icon_name().as_deref(),
            Some("preferences-system-notifications-symbolic")
        );
    }
}
