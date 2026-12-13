// gna -- a notification daemon for the desktop
//
// SPDX-License-Identifier: MIT
// Copyright © Josep Bigorra <jjbigorra@gmail.com>

//! The notification centre and its toast stack.
//!
//! The centre groups history by application, newest activity first, and the
//! corner shows at most [`TOAST_LIMIT`] transient notices.  Grouping, filtering,
//! relative times and the queue rules are plain data so they are testable without
//! a display; the GTK half only builds the widgets those rules select.
//!
//! Two pieces of state belong to the centre rather than the service.  A
//! notification is *unread* until the centre closes, which is what the dot and
//! the header count report.  A toast *pauses* while the pointer is over it —
//! reading a notification should never race its timer — and, when the settings
//! ask for one, a thin progress bar at its foot shows how much of the lifetime
//! is left.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gtk::gdk;
use gtk::gio;
use gtk::glib;
use gtk::prelude::*;
use gtk4 as gtk;
#[cfg(feature = "layer-shell")]
use gtk4_layer_shell::{Edge, KeyboardMode, LayerShell};

use crate::Style;
use crate::format;
use crate::hud;
use crate::notifications::{
    Action, Notification, NotificationEvent, NotificationEventSubscription, NotificationService,
};
use crate::settings::Settings;
use crate::settings::{DEFAULT_MARGIN, DEFAULT_PANEL_WIDTH, DEFAULT_TOAST_WIDTH};
use crate::stylesheet::{
    BASE_CSS, TOAST_SURFACE_CSS, css_radius_rules, css_surface_rules, css_tokens, css_window_rules,
};
use crate::surface;
use crate::{SurfaceLayer, ToastPosition, widget_id};

/// How many toasts the corner shows when a settings file does not say.
pub const TOAST_LIMIT: usize = 5;
const TOAST_TICK: Duration = Duration::from_millis(100);
const TIME_REFRESH: Duration = Duration::from_secs(30);

thread_local! {
    /// One centre belongs to the daemon, not to a bar.  Modules open it through
    /// the thread-local handle.
    static CURRENT: RefCell<Option<NotificationCenter>> = const { RefCell::new(None) };
}

/// The application name a notification is grouped under.  The protocol allows
/// an empty name; the centre gives those a readable heading.
pub fn group_app(notification: &Notification) -> &str {
    if notification.app_name.is_empty() {
        "Notifications"
    } else {
        &notification.app_name
    }
}

/// One application's column in the centre, with its newest notification first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Group {
    pub app: String,
    pub icon: String,
    pub notifications: Vec<Notification>,
}

/// Group an oldest-first snapshot by application.  Within a group the newest
/// notification comes first; between groups, the application that spoke most
/// recently comes first too.  A centre is a feed, not an address book.
pub fn group_notifications(snapshot: &[Notification]) -> Vec<Group> {
    let mut groups: Vec<Group> = Vec::new();

    for notification in snapshot {
        let app = group_app(notification);

        if let Some(group) = groups.iter_mut().find(|group| group.app == app) {
            group.notifications.insert(0, notification.clone());

            if !notification.icon().is_empty() {
                group.icon = notification.icon().to_owned();
            }
        } else {
            groups.push(Group {
                app: app.to_owned(),
                icon: notification.icon().to_owned(),
                notifications: vec![notification.clone()],
            });
        }
    }

    groups.sort_by(|left, right| {
        let left = left
            .notifications
            .first()
            .map(|notification| notification.timestamp_us)
            .unwrap_or(0);
        let right = right
            .notifications
            .first()
            .map(|notification| notification.timestamp_us)
            .unwrap_or(0);

        right.cmp(&left)
    });

    groups
}

/// The centre's feed: persistent notifications, filtered by application and by
/// a text query.  Transient notices live only in the corner; the centre keeps
/// what a client asked to be kept.
pub fn visible_groups(
    snapshot: &[Notification],
    application: Option<&str>,
    query: &str,
) -> Vec<Group> {
    let query = query.trim().to_lowercase();
    let visible: Vec<Notification> = snapshot
        .iter()
        .filter(|notification| !notification.transient)
        .filter(|notification| {
            application.is_none_or(|application| group_app(notification) == application)
        })
        .filter(|notification| {
            query.is_empty()
                || [
                    &notification.app_name,
                    &notification.summary,
                    &notification.body,
                ]
                .iter()
                .any(|text| text.to_lowercase().contains(&query))
        })
        .cloned()
        .collect();

    group_notifications(&visible)
}

/// Every application chip the centre can show, in feed order, with how many
/// persistent notifications it holds.
pub fn app_filters(snapshot: &[Notification]) -> Vec<(String, usize)> {
    let visible: Vec<Notification> = snapshot
        .iter()
        .filter(|notification| !notification.transient)
        .cloned()
        .collect();

    group_notifications(&visible)
        .into_iter()
        .map(|group| (group.app, group.notifications.len()))
        .collect()
}

/// The header's one-line summary.
pub fn panel_summary(total: usize, unread: usize) -> String {
    match (total, unread) {
        (0, _) => "Nothing new".to_owned(),
        (1, 0) => "1 notification".to_owned(),
        (1, _) => "1 notification · 1 unread".to_owned(),
        (total, 0) => format!("{total} notifications"),
        (total, unread) => format!("{total} notifications · {unread} unread"),
    }
}

/// While a search or an application chip narrows the feed, the header says
/// what is on screen instead of pretending the whole history is showing.
pub fn filtered_summary(visible: usize, total: usize) -> String {
    match (visible, total) {
        // An empty centre is not a failed search.  The header and the empty
        // state must agree that there is simply nothing here yet.
        (_, 0) => "".to_owned(),
        (0, _) => "No matches".to_owned(),
        (visible, total) if visible == total => "".to_owned(),
        (1, total) => format!("1 of {total} notifications"),
        (visible, total) => format!("{visible} of {total} notifications"),
    }
}

/// The local `HH:MM` stamp shown on a panel card.  The store keeps
/// microseconds, like the service.
pub fn relative_time(timestamp_us: i64, now_us: i64) -> String {
    if timestamp_us <= 0 {
        return String::new();
    }

    let seconds = ((now_us - timestamp_us) / 1_000_000).max(0);

    match seconds {
        0..=59 => "now".to_owned(),
        60..=3_599 => format!("{}m", seconds / 60),
        3_600..=86_399 => format!("{}h", seconds / 3_600),
        86_400..=604_799 => format!("{}d", seconds / 86_400),
        _ => glib::DateTime::from_unix_local(timestamp_us / 1_000_000)
            .ok()
            .and_then(|stamp| stamp.format("%e %b").ok())
            .map(|stamp| stamp.trim().to_owned())
            .unwrap_or_default(),
    }
}

pub fn time_label(timestamp_us: i64) -> String {
    relative_time(timestamp_us, glib::real_time())
}

/// The absolute stamp a card shows when hovered, for when "3h" is not enough.
pub fn full_time_label(timestamp_us: i64) -> String {
    glib::DateTime::from_unix_local(timestamp_us / 1_000_000)
        .ok()
        .and_then(|stamp| stamp.format("%Y-%m-%d %H:%M").ok())
        .map(|stamp| stamp.to_string())
        .unwrap_or_default()
}

/// A body is markup only when Pango accepts it.  Only `b`, `i` and `u` keep
/// their meaning; every other tag is removed and its text escaped.  A
/// notification is D-Bus input from any session client, and Pango's `span`
/// attributes can spoof shell UI or exhaust the renderer with huge sizes.
pub fn body_markup(body: &str) -> Option<String> {
    if body.is_empty() {
        return None;
    }

    let mut output = String::new();
    let mut rest = body;
    let mut saw_tag = false;
    let mut open = Vec::new();

    while let Some(start) = rest.find('<') {
        output.push_str(&format::markup_escape(&rest[..start]));

        let end = rest[start..].find('>')?;
        let tag = rest[start + 1..start + end].to_ascii_lowercase();

        match tag.as_str() {
            "b" | "i" | "u" => {
                open.push(tag.chars().next().expect("one-character tag"));
                output.push('<');
                output.push_str(&tag);
                output.push('>');
            }
            "/b" | "/i" | "/u" => {
                let expected = tag.chars().nth(1).expect("closing tag name");

                if open.pop() != Some(expected) {
                    return None;
                }

                output.push('<');
                output.push_str(&tag);
                output.push('>');
            }
            _ => {}
        }

        saw_tag = true;
        rest = &rest[start + end + 1..];
    }

    if !open.is_empty() {
        return None;
    }

    output.push_str(&format::markup_escape(rest));

    if saw_tag {
        Some(output)
    } else {
        gtk::pango::parse_markup(body, '\0')
            .ok()
            .map(|_| body.to_owned())
    }
}

/// The newest-first ids the toast stack is showing.  Posting an id that is
/// already present moves it to the front; the oldest id falls off at the limit.
/// The limit is the settings file's `#:max-toasts`, so a reload may shrink the
/// stack and report what no longer fits.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToastQueue {
    ids: Vec<u32>,
    limit: usize,
}

impl Default for ToastQueue {
    fn default() -> Self {
        Self {
            ids: Vec::new(),
            limit: TOAST_LIMIT,
        }
    }
}

impl ToastQueue {
    pub fn ids(&self) -> &[u32] {
        &self.ids
    }

    pub fn len(&self) -> usize {
        self.ids.len()
    }

    pub fn is_empty(&self) -> bool {
        self.ids.is_empty()
    }

    pub fn limit(&self) -> usize {
        self.limit
    }

    /// Set the limit and answer the ids that no longer fit, oldest first.  A
    /// limit of zero would mean a stack that can never be shown, so the
    /// smallest limit is one.
    pub fn set_limit(&mut self, limit: usize) -> Vec<u32> {
        self.limit = limit.max(1);

        if self.ids.len() > self.limit {
            self.ids.split_off(self.limit)
        } else {
            Vec::new()
        }
    }

    /// Add a notification and return the id that no longer fits, if any.
    pub fn posted(&mut self, id: u32) -> Option<u32> {
        self.ids.retain(|candidate| *candidate != id);
        self.ids.insert(0, id);

        if self.ids.len() > self.limit {
            self.ids.pop()
        } else {
            None
        }
    }

    pub fn remove(&mut self, id: u32) -> bool {
        let before = self.ids.len();

        self.ids.retain(|candidate| *candidate != id);

        self.ids.len() != before
    }

    pub fn clear(&mut self) {
        self.ids.clear();
    }
}

/// The order the corner draws a queue in: the newest notice sits nearest the
/// screen's edge, so a stack anchored to the bottom is drawn back to front.  A
/// rebuild leans on this: the cards that stay keep their relative order, which
/// is what lets the ones already in place be left exactly where they are.
fn toast_order(ids: &[u32], position: ToastPosition) -> Vec<u32> {
    if position.is_top() {
        ids.to_vec()
    } else {
        ids.iter().rev().copied().collect()
    }
}

/// The shell's notification centre and toast stack.
#[derive(Clone)]
pub struct NotificationCenter {
    inner: Rc<RefCell<State>>,
}

struct State {
    panel_window: gtk::ApplicationWindow,
    groups: gtk::Box,
    chips: gtk::Box,
    search: gtk::SearchEntry,
    dnd: gtk::ToggleButton,
    clear: gtk::Button,
    close: gtk::Button,
    summary: gtk::Label,
    toast_stack: gtk::Box,
    toast_window: gtk::ApplicationWindow,
    service: NotificationService,
    toasts: ToastQueue,
    timers: HashMap<u32, ToastTimer>,
    progress: HashMap<u32, LifetimeBar>,
    /// The cards the corner is drawing, and the notification each one was
    /// built from.  A card whose notification has not changed is kept as it
    /// is, which is what keeps the stack from blinking and the surface from
    /// resizing for nothing.
    drawn: HashMap<u32, DrawnToast>,
    /// Whether a timed toast draws the bar that counts its lifetime down.  Off
    /// unless the settings ask for it.
    toast_progress: bool,
    collapsed: HashSet<String>,
    filter: Option<String>,
    query: String,
    /// The cards' time labels, so a visible centre can age them in place
    /// without rebuilding the scroller and losing its position.
    stamps: Vec<(i64, gtk::Label)>,
    time_source: Option<glib::SourceId>,
    scroller: gtk::ScrolledWindow,
    empty_holder: gtk::CenterBox,
    query_source: Option<glib::SourceId>,
    css: Option<gtk::CssProvider>,
    events: Option<NotificationEventSubscription>,
    updating_dnd: bool,
    position: ToastPosition,
    /// The widths and the screen margin the settings asked for: layout, not
    /// palette, so they are the centre's own state rather than the style's.
    toast_width: i32,
    panel_width: i32,
    margin: i32,
    layer: SurfaceLayer,
    output: Option<String>,
    /// How sounds are played: the player the settings named (or nothing, for
    /// the first one installed), the least time between two of them, and when
    /// the last one ran.
    sound_player: Option<String>,
    sound_interval: Duration,
    last_sound: Option<Instant>,
    /// Whether the windows have become layer surfaces yet: until they have,
    /// anchoring and margins would only produce warnings.
    layered: bool,
    /// The do-not-disturb state the HUD has already announced, so the card is
    /// drawn when the switch moves and not on every store change.
    last_dnd: bool,
}

/// One toast's lifetime.  `remaining_ms` is authoritative while paused and is
/// the value captured at the last start while running; `started` is when the
/// current timed source began.  Pausing subtracts the elapsed part, resuming
/// starts a fresh source from what is left.
struct ToastTimer {
    total_ms: i64,
    remaining_ms: i64,
    started: Option<Instant>,
    source: Option<glib::SourceId>,
}

impl ToastTimer {
    fn new(total_ms: i64) -> Self {
        Self {
            total_ms,
            remaining_ms: total_ms,
            started: None,
            source: None,
        }
    }

    fn remaining_now(&self) -> i64 {
        match self.started {
            Some(started) => (self.remaining_ms - started.elapsed().as_millis() as i64).max(0),
            None => self.remaining_ms,
        }
    }

    fn fraction(&self) -> f64 {
        if self.total_ms <= 0 {
            return 1.0;
        }

        (self.remaining_now() as f64 / self.total_ms as f64).clamp(0.0, 1.0)
    }
}

/// One card the corner is drawing, with what it was built from.  A rebuild
/// compares the notification and the countdown it carries, so a card that
/// still says the same thing is left alone: remaking it would restart its
/// fade, drop the countdown the pointer is holding still, and resize the
/// surface a compositor blurs for no reason.
struct DrawnToast {
    notification: Notification,
    /// Whether the card carries the lifetime bar the settings ask for.
    bar: bool,
    card: gtk::Widget,
}

impl NotificationCenter {
    pub fn new(
        application: &gtk::Application,
        service: &NotificationService,
        settings: &Settings,
    ) -> Self {
        let panel_window = surface::window(application, "notifications", "Gná notifications");
        let panel = gtk::Box::new(gtk::Orientation::Vertical, 0);
        let header = gtk::Box::new(gtk::Orientation::Vertical, 10);
        let top = gtk::Box::new(gtk::Orientation::Horizontal, 10);
        let heading = gtk::Box::new(gtk::Orientation::Vertical, 1);
        let title = gtk::Label::new(Some("Notifications"));
        let summary = gtk::Label::new(None);
        let actions = gtk::Box::new(gtk::Orientation::Horizontal, 2);
        let dnd = gtk::ToggleButton::new();
        let clear = panel_button("user-trash-symbolic", "Clear all notifications");
        let close = panel_button("window-close-symbolic", "Close the centre");
        let search = gtk::SearchEntry::new();
        let chips = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        let chips_scroller = gtk::ScrolledWindow::new();
        let scroller = gtk::ScrolledWindow::new();
        let groups = gtk::Box::new(gtk::Orientation::Vertical, 16);
        let body = gtk::Box::new(gtk::Orientation::Vertical, 0);
        let empty_holder = gtk::CenterBox::new();

        panel.add_css_class("gna-panel");
        panel.set_size_request(DEFAULT_PANEL_WIDTH, -1);
        header.add_css_class("gna-panel-header");
        title.add_css_class("gna-panel-title");
        title.set_xalign(0.0);
        summary.add_css_class("gna-panel-subtitle");
        summary.set_xalign(0.0);
        summary.set_ellipsize(gtk::pango::EllipsizeMode::End);
        heading.set_hexpand(true);
        heading.set_valign(gtk::Align::Center);
        heading.append(&title);
        heading.append(&summary);

        let dnd_image = gtk::Image::from_icon_name("notifications-disabled-symbolic");
        dnd_image.set_pixel_size(15);
        dnd.set_child(Some(&dnd_image));
        dnd.add_css_class("gna-panel-button");
        dnd.add_css_class("gna-dnd");
        dnd.set_tooltip_text(Some("Do not disturb"));
        dnd.set_valign(gtk::Align::Center);
        // A click is an action, not a keyboard stop: leaving the header icons
        // focused painted a blue patch over an otherwise quiet empty panel.
        dnd.set_focus_on_click(false);
        clear.set_focus_on_click(false);
        close.set_focus_on_click(false);

        actions.set_valign(gtk::Align::Center);
        actions.add_css_class("gna-header-actions");
        actions.append(&dnd);
        actions.append(&clear);
        actions.append(&close);

        top.append(&heading);
        top.append(&actions);

        search.add_css_class("gna-search");
        search.set_placeholder_text(Some("Search notifications"));
        search.set_hexpand(true);

        chips.add_css_class("gna-chips-box");
        chips_scroller.add_css_class("gna-chips");
        chips_scroller.set_policy(gtk::PolicyType::External, gtk::PolicyType::Never);
        chips_scroller.set_propagate_natural_height(true);
        chips_scroller.set_vexpand(false);
        chips_scroller.set_child(Some(&chips));

        header.append(&top);
        header.append(&search);
        header.append(&chips_scroller);

        groups.add_css_class("gna-notification-groups");
        scroller.add_css_class("gna-panel-scroller");
        scroller.set_child(Some(&groups));
        scroller.set_vexpand(true);
        scroller.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);

        // The empty state is a sibling of the scroller, not its child: a
        // scrolled child only has its natural height, so valign: center there
        // meant "center in a short box at the top", not "center in the panel".
        empty_holder.set_vexpand(true);
        empty_holder.set_hexpand(true);
        empty_holder.set_visible(false);
        body.set_vexpand(true);
        body.append(&scroller);
        body.append(&empty_holder);

        panel.append(&header);
        panel.append(&body);
        panel_window.set_child(Some(&panel));

        let toast_window = surface::window(application, "toasts", "Gná toasts");
        let toast_stack = gtk::Box::new(gtk::Orientation::Vertical, 8);

        toast_stack.add_css_class("gna-toast-stack");
        toast_stack.set_size_request(DEFAULT_TOAST_WIDTH, -1);
        toast_window.set_child(Some(&toast_stack));

        let inner = Rc::new(RefCell::new(State {
            panel_window,
            groups,
            chips,
            search,
            dnd,
            clear,
            close,
            summary,
            toast_stack,
            toast_window,
            service: service.clone(),
            toasts: ToastQueue::default(),
            timers: HashMap::new(),
            progress: HashMap::new(),
            drawn: HashMap::new(),
            toast_progress: settings.toast_progress,
            collapsed: HashSet::new(),
            filter: None,
            query: String::new(),
            stamps: Vec::new(),
            time_source: None,
            scroller,
            empty_holder,
            query_source: None,
            css: None,
            events: None,
            updating_dnd: false,
            position: ToastPosition::default(),
            toast_width: DEFAULT_TOAST_WIDTH,
            panel_width: DEFAULT_PANEL_WIDTH,
            margin: DEFAULT_MARGIN,
            layer: SurfaceLayer::default(),
            output: None,
            sound_player: None,
            sound_interval: Duration::from_millis(
                crate::settings::DEFAULT_SOUND_INTERVAL_MS as u64,
            ),
            last_sound: None,
            layered: false,
            last_dnd: service.has_dnd(),
        }));
        let center = Self { inner };

        center.apply_settings(settings);
        center.configure_surfaces(&settings.style);
        center.connect_controls();
        center.sync();

        let weak = Rc::downgrade(&center.inner);
        let events = service.on_event(move |event| {
            let Some(inner) = weak.upgrade() else {
                return;
            };

            NotificationCenter { inner }.handle_event(event);
        });

        center.inner.borrow_mut().events = Some(events);
        center
    }

    pub fn current() -> Option<Self> {
        CURRENT.with(|current| current.borrow().clone())
    }

    pub fn install(center: Option<Self>) {
        CURRENT.with(|current| *current.borrow_mut() = center);
    }

    pub fn show_current() {
        if let Some(center) = Self::current() {
            center.show();
        }
    }

    pub fn hide_current() {
        if let Some(center) = Self::current() {
            center.hide();
        }
    }

    pub fn toggle_current() {
        if let Some(center) = Self::current() {
            center.toggle();
        }
    }

    pub fn is_visible_current() -> bool {
        Self::current().is_some_and(|center| center.is_visible())
    }

    pub fn show(&self) {
        self.clear_toasts();
        self.rebuild_panel();

        let (window, search) = {
            let state = self.inner.borrow();

            (state.panel_window.clone(), state.search.clone())
        };

        window.present();
        self.start_time_refresh();

        // The panel asks for the keyboard on demand; focusing the search entry
        // is what makes the centre usable from a keybinding straight away.
        let _ = glib::idle_add_local_once(move || {
            search.grab_focus();
        });
    }

    pub fn hide(&self) {
        self.stop_time_refresh();
        self.inner.borrow().panel_window.set_visible(false);
        self.reset_filters();

        let service = self.inner.borrow().service.clone();

        // What has been looked at is no longer new.  Marking on close keeps the
        // unread marks useful while the panel is open.
        service.mark_all_read();
    }

    pub fn toggle(&self) {
        if self.is_visible() {
            self.hide();
        } else {
            self.show();
        }
    }

    pub fn is_visible(&self) -> bool {
        self.inner.borrow().panel_window.is_visible()
    }

    fn start_time_refresh(&self) {
        self.stop_time_refresh();

        let weak = Rc::downgrade(&self.inner);
        let source = glib::timeout_add_local(TIME_REFRESH, move || {
            let Some(inner) = weak.upgrade() else {
                return glib::ControlFlow::Break;
            };
            let center = NotificationCenter { inner };

            if !center.is_visible() {
                return glib::ControlFlow::Break;
            }

            center.refresh_times();

            glib::ControlFlow::Continue
        });

        self.inner.borrow_mut().time_source = Some(source);
    }

    fn stop_time_refresh(&self) {
        if let Some(source) = self.inner.borrow_mut().time_source.take() {
            crate::remove_source(source);
        }
    }

    fn refresh_times(&self) {
        let stamps = self.inner.borrow().stamps.clone();

        for (timestamp, label) in stamps {
            label.set_text(&time_label(timestamp));
            label.set_tooltip_text(Some(&full_time_label(timestamp)));
        }
    }

    /// Apply everything a settings file decided that the centre owns: the
    /// palette and stylesheet, where the stack sits, and how many notices it
    /// may hold.  This is what a save of the settings file runs, so the daemon
    /// never has to be restarted to change how it looks.
    pub fn apply_settings(&self, settings: &Settings) {
        self.install_style(&settings.style);

        let (dropped, countdown_changed) = {
            let mut state = self.inner.borrow_mut();

            state.position = settings.position;
            state.toast_width = settings.toast_width;
            state.panel_width = settings.panel_width;
            state.margin = settings.margin;
            state.layer = settings.layer;
            state.output = settings.output.clone();
            state.sound_player = settings.sound_player.clone();
            state.sound_interval = Duration::from_millis(settings.sound_min_interval.max(0) as u64);

            let countdown_changed = state.toast_progress != settings.toast_progress;

            state.toast_progress = settings.toast_progress;

            (
                state.toasts.set_limit(settings.max_toasts),
                countdown_changed,
            )
        };

        let mut transients = Vec::new();

        for id in dropped {
            self.cancel_timer(id);

            if self
                .find(id)
                .is_some_and(|notification| notification.transient)
            {
                transients.push(id);
            }
        }

        // Reducing max-toasts is the same eviction as a new toast pushing out
        // an old one: a transient record with no corner has to go too.
        if !transients.is_empty() {
            let service = self.inner.borrow().service.clone();

            service.close_many(&transients);
        }

        // Sizes are layout too, and a reload changes them in place.
        {
            let state = self.inner.borrow();

            state
                .panel_window
                .set_size_request(settings.panel_width, -1);
            state.toast_stack.set_size_request(settings.toast_width, -1);
        }

        self.apply_surfaces(&settings.style);
        self.rebuild_toasts();

        // Turning the countdown on or off changes how a toast's clock runs: a
        // bar needs a tick to move, and a toast without one only needs to know
        // when it is over.  The clocks that are running get a source of the
        // right shape; a toast the pointer is holding still keeps the time it
        // has left and is picked up when the pointer leaves.
        if countdown_changed {
            let running: Vec<u32> = self
                .inner
                .borrow()
                .timers
                .iter()
                .filter(|(_, timer)| timer.started.is_some())
                .map(|(id, _)| *id)
                .collect();

            for id in running {
                self.pause_timer(id);
                self.resume_timer(id);
            }
        }

        let state = self.inner.borrow();

        state.groups.queue_draw();
        state.toast_stack.queue_draw();
        state.toast_window.queue_draw();
    }

    /// Put both windows where the settings say: the layer they ask for, the
    /// monitor they name, the edges they anchor and the margins they keep.
    ///
    /// Called at startup, once the layer surfaces exist, and again on every
    /// settings reload: a save changes where the stack sits without a restart.
    /// A build without layer shell, or a session without the protocol, has
    /// nothing to anchor, so this is a no-op until `layered` is true.
    fn apply_surfaces(&self, style: &Style) {
        let (layered, panel, toast, position, margin, layer, output) = {
            let state = self.inner.borrow();

            (
                state.layered,
                state.panel_window.clone(),
                state.toast_window.clone(),
                state.position,
                state.margin,
                state.layer,
                state.output.clone(),
            )
        };

        if !layered {
            return;
        }

        #[cfg(feature = "layer-shell")]
        {
            let wanted = surface::layer_of(layer);

            panel.set_layer(wanted);
            toast.set_layer(wanted);

            // No monitor named means the compositor decides which output the
            // surface belongs on, which is the behaviour every other setting
            // had before there was an `#:output`.
            let monitor = surface::monitor_for(output.as_deref());

            panel.set_monitor(monitor.as_ref());
            toast.set_monitor(monitor.as_ref());

            // The centre is a side panel: it keeps the side the corner is on,
            // so a session whose notices live on the left gets a left panel.
            let right = !position.is_left();

            panel.set_anchor(Edge::Left, !right);
            panel.set_anchor(Edge::Right, right);
            panel.set_anchor(Edge::Top, true);
            panel.set_anchor(Edge::Bottom, true);
            panel.set_margin(Edge::Top, margin);
            panel.set_margin(Edge::Bottom, margin);
            panel.set_margin(Edge::Left, margin);
            panel.set_margin(Edge::Right, margin);

            surface::place(&toast, position, margin, style.top_margin);

            let height = surface::monitor_height(output.as_deref(), 800);

            panel.set_default_size(
                self.inner.borrow().panel_width,
                (height - 2 * margin).max(240),
            );
        }

        #[cfg(not(feature = "layer-shell"))]
        {
            let _ = (style, panel, toast, position, margin, layer, output);
        }
    }

    fn configure_surfaces(&self, style: &Style) {
        let (panel, toast) = {
            let state = self.inner.borrow();

            (state.panel_window.clone(), state.toast_window.clone())
        };
        let layered = crate::layer_shell_available();

        panel.set_resizable(true);
        toast.set_resizable(true);

        if layered {
            #[cfg(feature = "layer-shell")]
            {
                panel.init_layer_shell();
                panel.set_namespace(Some("gna-notifications"));
                panel.set_exclusive_zone(0);
                // The centre has a search field and a keyboard shortcut, so it
                // asks for the keyboard when it has focus; the toast stack never
                // does.
                panel.set_keyboard_mode(KeyboardMode::OnDemand);

                toast.init_layer_shell();
                toast.set_namespace(Some("gna-toasts"));
                toast.set_exclusive_zone(0);
                toast.set_keyboard_mode(KeyboardMode::None);
            }
        } else {
            let output = self.inner.borrow().output.clone();
            let width = self.inner.borrow().panel_width;
            let toast_width = self.inner.borrow().toast_width;
            let height = surface::monitor_height(output.as_deref(), 800);

            // A normal window has to stop somewhere; leave room for whatever
            // panel or dock the session has, and let the scroller do the rest.
            panel.set_default_size(width, (height - 80).clamp(420, 840));
            // The stack is as tall as its cards; a fixed height would clip the
            // third toast on an X11 session with no layer shell.
            toast.set_default_size(toast_width, -1);
        }

        // From here on the toast window may be anchored and margined.
        self.inner.borrow_mut().layered = layered;
        self.apply_surfaces(style);

        panel.present();
        panel.set_visible(false);
        toast.present();
        toast.set_visible(false);
    }

    fn connect_controls(&self) {
        let state = self.inner.borrow();
        let service = state.service.clone();
        let weak = Rc::downgrade(&self.inner);

        state.dnd.connect_toggled(move |button| {
            let active = button.is_active();
            let Some(inner) = weak.upgrade() else {
                return;
            };

            if inner.borrow().updating_dnd {
                return;
            }

            let service = inner.borrow().service.clone();

            service.set_dnd(active);
        });

        let clear_service = service.clone();

        state
            .clear
            .connect_clicked(move |_| clear_service.close_all());

        let weak = Rc::downgrade(&self.inner);

        state.close.connect_clicked(move |_| {
            if let Some(inner) = weak.upgrade() {
                NotificationCenter { inner }.hide();
            }
        });

        let weak = Rc::downgrade(&self.inner);

        state.search.connect_search_changed(move |entry| {
            let Some(inner) = weak.upgrade() else {
                return;
            };
            let center = NotificationCenter { inner };

            center.schedule_query(entry.text().to_string());
        });

        let window = state.panel_window.clone();
        let keys = gtk::EventControllerKey::new();
        let weak = Rc::downgrade(&self.inner);

        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        keys.connect_key_pressed(move |_, key, _, _| {
            if key != gdk::Key::Escape {
                return glib::Propagation::Proceed;
            }

            let Some(inner) = weak.upgrade() else {
                return glib::Propagation::Proceed;
            };
            let center = NotificationCenter { inner };
            let has_query = !center.inner.borrow().query.is_empty();

            if has_query {
                center.clear_query();
            } else {
                center.hide();
            }

            glib::Propagation::Stop
        });

        window.add_controller(keys);
    }

    fn handle_event(&self, event: NotificationEvent) {
        match event {
            NotificationEvent::Changed => self.sync(),
            NotificationEvent::Posted(id) => self.posted(id),
            NotificationEvent::Closed(id) => self.closed(id),
        }
    }

    fn sync(&self) {
        // A hidden panel is rebuilt by show(); rebuilding it here as well made
        // closing the centre pay for every card twice.
        if self.is_visible() {
            self.rebuild_panel();
        }

        self.rebuild_toasts();

        let dnd = self.inner.borrow().service.has_dnd();
        // Setting the button is a report, not an intention: `set_active` emits
        // `toggled` synchronously, and that handler reads the state this
        // function was holding.  The flag says "the daemon is talking", and the
        // borrow is dropped before the signal so the handler can read it.
        let button = {
            let mut state = self.inner.borrow_mut();

            state.updating_dnd = true;
            state.dnd.clone()
        };

        button.set_active(dnd);
        self.inner.borrow_mut().updating_dnd = false;

        // A do-not-disturb switch you cannot see the state of is a switch you
        // cannot trust, so the change is answered with a HUD.  It does not
        // matter where the toggle came from -- the centre's button, a
        // keybinding on `gna --dnd toggle`, or a script calling `SetDnd` --
        // and it is deliberately not a notification: the state is not history.
        let changed = {
            let mut state = self.inner.borrow_mut();

            if state.last_dnd == dnd {
                false
            } else {
                state.last_dnd = dnd;

                true
            }
        };

        if changed {
            hud::show(hud::for_do_not_disturb(dnd));
        }

        // Turning do-not-disturb on dismisses what is already waiting in the
        // corner; the history keeps it.
        if dnd && !self.inner.borrow().toasts.is_empty() {
            self.clear_toasts();
        }
    }

    fn posted(&self, id: u32) {
        // The sound follows the notification, not the surface: a notice that
        // arrives while the centre is open still tells you it arrived, and a
        // burst of them still makes one sound.
        self.play_sound(id);

        if self.is_visible() {
            self.rebuild_panel();
            // The centre does not show transient notices, and no toast was
            // posted for the panel to replace, so this one has no surface left.
            self.close_transient(id);

            return;
        }

        let Some(notification) = self.find(id) else {
            return;
        };
        let dropped = self.inner.borrow_mut().toasts.posted(id);

        if let Some(dropped) = dropped {
            self.cancel_timer(dropped);
            self.close_transient(dropped);
        }

        self.start_timer(&notification);
        self.rebuild_toasts();
    }

    /// Play the sound a notification carries, if the last one was long enough
    /// ago.  The interval is what keeps a burst from becoming a rattle; the
    /// store has already decided *whether* this notification sounds at all.
    fn play_sound(&self, id: u32) {
        let (file, player, interval, last) = {
            let state = self.inner.borrow();
            let Some(notification) = state.service.notification(id) else {
                return;
            };

            (
                notification.sound,
                state.sound_player.clone(),
                state.sound_interval,
                state.last_sound,
            )
        };
        let Some(file) = file else {
            return;
        };

        let now = Instant::now();

        if !crate::sound::due(last, now, interval) {
            return;
        }

        // The clock starts before the spawn: a player that fails must not turn
        // into one error per notification.
        self.inner.borrow_mut().last_sound = Some(now);

        if let Err(message) = crate::sound::play(&file, player.as_deref()) {
            eprintln!("gna: {message}");
        }
    }

    fn close_transient(&self, id: u32) {
        if self
            .find(id)
            .is_some_and(|notification| notification.transient)
        {
            let service = self.inner.borrow().service.clone();

            service.close(id);
        }
    }

    fn closed(&self, id: u32) {
        let removed = self.inner.borrow_mut().toasts.remove(id);

        self.cancel_timer(id);

        // A batch close emits one Closed per id after clearing the queue; only
        // the close that actually changed the visible stack asks for a rebuild.
        if removed {
            self.rebuild_toasts();
        }
    }

    fn find(&self, id: u32) -> Option<Notification> {
        self.inner
            .borrow()
            .service
            .snapshot()
            .into_iter()
            .find(|notification| notification.id == id)
    }

    /// Typing rebuilds the feed once, after the typing pauses.  The cards are
    /// ordinary widgets, so a rebuild per keystroke is what made a full history
    /// feel slow; 120 ms is short enough to feel immediate and long enough to
    /// collect a word.
    fn schedule_query(&self, query: String) {
        self.inner.borrow_mut().query = query;
        self.cancel_query_source();

        let weak = Rc::downgrade(&self.inner);
        let source = glib::timeout_add_local_once(Duration::from_millis(120), move || {
            let Some(inner) = weak.upgrade() else {
                return;
            };
            let center = NotificationCenter { inner };

            center.inner.borrow_mut().query_source = None;
            center.rebuild_panel();
        });

        self.inner.borrow_mut().query_source = Some(source);
    }

    fn cancel_query_source(&self) {
        if let Some(source) = self.inner.borrow_mut().query_source.take() {
            crate::remove_source(source);
        }
    }

    fn clear_query(&self) {
        let search = self.inner.borrow().search.clone();

        self.cancel_query_source();
        self.inner.borrow_mut().query.clear();
        search.set_text("");
        // set_text emits search-changed synchronously; cancel the rebuild it
        // scheduled and do the one rebuild this action actually needs.
        self.cancel_query_source();
        self.rebuild_panel();
    }

    fn reset_filters(&self) {
        let search = self.inner.borrow().search.clone();

        self.cancel_query_source();

        {
            let mut state = self.inner.borrow_mut();

            state.filter = None;
            state.query.clear();
        }

        search.set_text("");
        self.cancel_query_source();
    }

    fn rebuild_panel(&self) {
        let snapshot = self.inner.borrow().service.snapshot();
        let filters = app_filters(&snapshot);
        let active = self.inner.borrow().filter.clone();

        // A filter for an application that no longer has anything in the feed
        // would leave the centre looking empty for no visible reason.
        let active = match active {
            Some(application)
                if !filters
                    .iter()
                    .any(|(candidate, _)| candidate.as_str() == application) =>
            {
                self.inner.borrow_mut().filter = None;

                None
            }
            active => active,
        };
        let query = self.inner.borrow().query.clone();
        let groups = visible_groups(&snapshot, active.as_deref(), &query);
        let visible: usize = groups.iter().map(|group| group.notifications.len()).sum();
        let total = snapshot
            .iter()
            .filter(|notification| !notification.transient)
            .count();
        let unread = snapshot
            .iter()
            .filter(|notification| !notification.transient && !notification.read)
            .count();
        let dnd = self.inner.borrow().service.has_dnd();
        let groups_box = self.inner.borrow().groups.clone();
        let summary = self.inner.borrow().summary.clone();
        let scroller = self.inner.borrow().scroller.clone();
        let empty_holder = self.inner.borrow().empty_holder.clone();

        self.rebuild_chips(&filters, active.as_deref());

        while let Some(child) = groups_box.first_child() {
            groups_box.remove(&child);
        }

        self.inner.borrow_mut().stamps.clear();

        if groups.is_empty() {
            empty_holder.set_center_widget(Some(&empty_state(total == 0)));
            empty_holder.set_visible(true);
            scroller.set_visible(false);
        } else {
            empty_holder.set_center_widget(None::<&gtk::Widget>);
            empty_holder.set_visible(false);
            scroller.set_visible(true);

            for group in &groups {
                groups_box.append(&self.build_group(group));
            }
        }

        let filtered = active.is_some() || !query.trim().is_empty();
        let mut text = if filtered {
            let filtered = filtered_summary(visible, total);

            if filtered.is_empty() {
                panel_summary(total, unread)
            } else {
                filtered
            }
        } else {
            panel_summary(total, unread)
        };

        if dnd {
            text.push_str("  ·  Do not disturb");
        }

        summary.set_text(&text);
    }

    fn rebuild_chips(&self, filters: &[(String, usize)], active: Option<&str>) {
        let chips = self.inner.borrow().chips.clone();
        let total: usize = filters.iter().map(|(_, count)| count).sum();

        while let Some(child) = chips.first_child() {
            chips.remove(&child);
        }

        chips.append(&self.build_chip("All", total, active.is_none(), None));

        for (application, count) in filters {
            chips.append(&self.build_chip(
                application,
                *count,
                active == Some(application.as_str()),
                Some(application),
            ));
        }
    }

    fn build_chip(
        &self,
        label: &str,
        count: usize,
        active: bool,
        application: Option<&String>,
    ) -> gtk::Button {
        let button = gtk::Button::new();
        let content = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        let name = gtk::Label::new(Some(&format::truncate_utf8(label, 22)));
        let badge = gtk::Label::new(Some(&count.to_string()));
        let target = application.cloned();
        let weak = Rc::downgrade(&self.inner);

        button.add_css_class("gna-chip");
        name.add_css_class("gna-chip-name");
        badge.add_css_class("gna-chip-count");
        button.set_tooltip_text(Some(label));
        content.append(&name);
        content.append(&badge);

        if active {
            button.add_css_class("active");
        }

        button.set_child(Some(&content));
        button.connect_clicked(move |_| {
            let Some(inner) = weak.upgrade() else {
                return;
            };
            let center = NotificationCenter { inner };

            center.inner.borrow_mut().filter = target.clone();
            center.rebuild_panel();
        });

        button
    }

    fn build_group(&self, group: &Group) -> gtk::Box {
        let container = gtk::Box::new(gtk::Orientation::Vertical, 6);
        let header = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        let toggle = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        let title = gtk::Label::new(None);
        let count = gtk::Label::new(Some(&group.notifications.len().to_string()));
        let unread = group
            .notifications
            .iter()
            .any(|notification| !notification.read);
        let service = self.inner.borrow().service.clone();
        let collapsed = self.inner.borrow().collapsed.contains(&group.app);
        let clear = panel_button("user-trash-symbolic", "Clear this application");
        let ids: Vec<u32> = group
            .notifications
            .iter()
            .map(|notification| notification.id)
            .collect();

        container.add_css_class("gna-group");
        header.add_css_class("gna-group-header");

        let chevron = gtk::Image::from_icon_name(if collapsed {
            "pan-end-symbolic"
        } else {
            "pan-down-symbolic"
        });

        chevron.set_pixel_size(12);
        chevron.add_css_class("gna-group-chevron");
        chevron.set_valign(gtk::Align::Center);

        let tile = icon_tile(group.notifications.first(), &group.icon, &group.app, 28, 16);

        title.set_markup(&format::markup_escape(&group.app));
        title.add_css_class("gna-group-title");
        title.set_xalign(0.0);
        title.set_hexpand(true);
        title.set_ellipsize(gtk::pango::EllipsizeMode::End);

        count.add_css_class("gna-group-count");

        if unread {
            count.add_css_class("unread");
        }

        toggle.set_hexpand(true);
        toggle.set_valign(gtk::Align::Center);
        toggle.append(&chevron);
        toggle.append(&tile);
        toggle.append(&title);
        toggle.append(&count);

        clear.add_css_class("gna-group-clear");
        header.append(&toggle);
        header.append(&clear);

        let cards = gtk::Box::new(gtk::Orientation::Vertical, 6);
        let revealer = gtk::Revealer::new();

        for notification in &group.notifications {
            cards.append(&self.build_card(notification, false, None));
        }

        revealer.set_transition_type(gtk::RevealerTransitionType::SlideDown);
        revealer.set_transition_duration(180);
        revealer.set_reveal_child(!collapsed);
        revealer.set_child(Some(&cards));

        let gesture = gtk::GestureClick::new();
        let weak = Rc::downgrade(&self.inner);
        let application = group.app.clone();
        let revealer_handle = revealer.clone();
        let chevron_handle = chevron.clone();

        gesture.set_button(gdk::BUTTON_PRIMARY);
        gesture.connect_pressed(move |_, _, _, _| {
            let Some(inner) = weak.upgrade() else {
                return;
            };
            let center = NotificationCenter { inner };
            let collapsed = {
                let mut state = center.inner.borrow_mut();

                if state.collapsed.contains(&application) {
                    state.collapsed.remove(&application);

                    false
                } else {
                    state.collapsed.insert(application.clone());

                    true
                }
            };

            revealer_handle.set_reveal_child(!collapsed);
            chevron_handle.set_icon_name(Some(if collapsed {
                "pan-end-symbolic"
            } else {
                "pan-down-symbolic"
            }));
        });

        toggle.add_controller(gesture);
        toggle.set_cursor_from_name(Some("pointer"));

        clear.connect_clicked(move |_| {
            service.close_many(&ids);
        });

        container.append(&header);
        container.append(&revealer);

        container
    }

    fn build_card(
        &self,
        notification: &Notification,
        toast: bool,
        progress: Option<&LifetimeBar>,
    ) -> gtk::Box {
        let service = self.inner.borrow().service.clone();
        let id = notification.id;
        let card = gtk::Box::new(gtk::Orientation::Vertical, 6);
        let head = gtk::Box::new(gtk::Orientation::Horizontal, 10);
        let text = gtk::Box::new(gtk::Orientation::Vertical, 2);
        let summary = gtk::Label::new(None);
        let close = close_button();
        let footer = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        // The width a card is allowed to be is the width the settings asked
        // for, taken off its padding and border: everything inside the card
        // wraps or ellipsizes to fit it.  A card is a surface, and a surface
        // that grows to fit whatever a client sent is the one that ends up
        // wider than the screen.
        let inner_width = {
            let state = self.inner.borrow();

            let width = if toast {
                state.toast_width
            } else {
                state.panel_width
            };

            width - if toast { 2 * 14 + 2 } else { 2 * 13 + 2 }
        };
        let has_default = notification
            .actions
            .iter()
            .any(|action| action.id == "default");

        card.add_css_class("gna-notification");
        card.add_css_class("gna-card");

        if toast {
            card.add_css_class("gna-toast");
        }

        // A toast is new by definition; only the centre's cards carry the
        // unread mark, which is what closing the centre clears.
        if !notification.read && !toast {
            card.add_css_class("unread");
        }

        if notification.urgency >= 2 {
            card.add_css_class("critical");
        }

        if notification.urgency == 0 {
            card.add_css_class("low");
        }

        head.set_valign(gtk::Align::Start);
        head.append(&icon_tile(
            Some(notification),
            notification.icon(),
            group_app(notification),
            if toast { 34 } else { 38 },
            if toast { 20 } else { 22 },
        ));

        text.set_hexpand(true);
        text.set_valign(gtk::Align::Center);

        if toast && !notification.app_name.is_empty() {
            let app = gtk::Label::new(Some(&notification.app_name.to_uppercase()));

            app.add_css_class("gna-card-app");
            app.set_xalign(0.0);
            app.set_ellipsize(gtk::pango::EllipsizeMode::End);
            // The badge is one line and never wraps, so it is capped where the
            // text labels wrap: a client whose name is a paragraph does not get
            // to widen the card.
            app.set_max_width_chars(chars_for(&app, inner_width));
            text.append(&app);
        }

        summary.set_markup(&format::markup_escape(&notification.summary));
        summary.add_css_class("gna-notification-summary");
        summary.set_xalign(0.0);
        summary.set_wrap(true);
        summary.set_wrap_mode(gtk::pango::WrapMode::WordChar);
        summary.set_lines(if toast { 2 } else { 3 });
        summary.set_ellipsize(gtk::pango::EllipsizeMode::End);
        text.append(&summary);
        head.append(&text);

        // A notification that stands for a burst says so: the count is the
        // difference between one card and five, and it belongs on the card.
        if notification.repeats > 1 {
            let repeats = gtk::Label::new(Some(&format!("×{}", notification.repeats)));

            repeats.add_css_class("gna-repeat-count");
            repeats.set_valign(gtk::Align::Center);
            repeats.set_tooltip_text(Some(&format!(
                "{} identical notifications, folded into one",
                notification.repeats
            )));
            head.append(&repeats);
        }

        close.set_valign(gtk::Align::Start);
        head.append(&close);
        card.append(&head);

        let body = if notification.body.is_empty() {
            None
        } else {
            let body = gtk::Label::new(None);

            set_body(&body, &notification.body);
            body.add_css_class("gna-notification-body");
            body.set_xalign(0.0);
            body.set_wrap(true);
            body.set_wrap_mode(gtk::pango::WrapMode::WordChar);
            body.set_lines(if toast { 2 } else { 4 });
            body.set_ellipsize(gtk::pango::EllipsizeMode::End);
            card.append(&body);
            Some(body)
        };

        if !toast {
            if !notification.read {
                let dot = gtk::Box::new(gtk::Orientation::Vertical, 0);

                dot.add_css_class("gna-unread-dot");
                dot.set_valign(gtk::Align::Center);
                dot.set_size_request(7, 7);
                footer.append(&dot);
            }

            let stamp = gtk::Label::new(Some(&time_label(notification.timestamp_us)));

            stamp.add_css_class("gna-notification-time");
            stamp.set_xalign(0.0);
            stamp.set_hexpand(true);
            stamp.set_tooltip_text(Some(&full_time_label(notification.timestamp_us)));
            self.inner
                .borrow_mut()
                .stamps
                .push((notification.timestamp_us, stamp.clone()));
            footer.append(&stamp);
        }

        let limit = if toast { 2 } else { 4 };
        let actions: Vec<&Action> = notification
            .actions
            .iter()
            .filter(|action| !action.label.is_empty())
            .take(limit)
            .collect();
        // Two actions to a row: a card is exactly as wide as the settings say,
        // so four names on one line would each be cut down to a letter.  Two
        // rows of two are read where one row of four is guessed at.
        let per_row = 2;
        // The centre's footer also carries the unread dot and the time, so a
        // little of the width is theirs.
        let reserved = if toast { 12 } else { 80 };
        let in_row = actions.len().min(per_row).max(1) as i32;
        let share = ((inner_width - reserved) / in_row).max(56);
        let rows = gtk::Box::new(gtk::Orientation::Vertical, 6);

        for chunk in actions.chunks(per_row) {
            let row = gtk::Box::new(gtk::Orientation::Horizontal, 6);

            for action in chunk {
                let button = action_button(&action.label, share);
                let action_id = action.id.clone();
                let action_center = self.inner.clone();

                button.add_css_class("gna-notification-action");

                if action.id == "default" {
                    button.add_css_class("primary");
                }

                button.connect_clicked(move |_| {
                    NotificationCenter {
                        inner: action_center.clone(),
                    }
                    .invoke(id, Some(&action_id), toast);
                });
                row.append(&button);
            }

            rows.append(&row);
        }

        if rows.first_child().is_some() {
            footer.append(&rows);
        }

        if footer.first_child().is_some() {
            card.append(&footer);
        }

        // A client that sends the `value` hint is telling the user how far a
        // job has got; the countdown bar, when there is one, stays below it.
        if let Some(value) = notification.progress {
            card.append(&progress_meter(value, inner_width));
        }

        if let Some(progress) = progress {
            card.append(&progress.track);
        }

        if toast || has_default {
            // Only the reading area opens or invokes.  Putting the gesture on
            // the whole card also caught presses meant for its buttons, which
            // made closing a notification fire its default action.
            self.attach_card_click(&text, id, toast);

            if let Some(body) = &body {
                self.attach_card_click(body, id, toast);
            }
        }

        let close_service = service.clone();

        close.connect_clicked(move |_| {
            close_service.close(id);
        });

        if toast {
            let motion = gtk::EventControllerMotion::new();
            let enter_weak = Rc::downgrade(&self.inner);
            let leave_weak = Rc::downgrade(&self.inner);

            motion.connect_enter(move |_, _, _| {
                if let Some(inner) = enter_weak.upgrade() {
                    NotificationCenter { inner }.pause_timer(id);
                }
            });
            motion.connect_leave(move |_| {
                if let Some(inner) = leave_weak.upgrade() {
                    NotificationCenter { inner }.resume_timer(id);
                }
            });
            card.add_controller(motion);

            // The pointer buttons a toast answers, as mako and dunst do it: the
            // left button acts or opens the centre (on the text, so a button
            // press is not mistaken for it), the middle button dismisses, and
            // the right button opens the centre to read more.
            let middle = gtk::GestureClick::new();
            let middle_inner = self.inner.clone();

            middle.set_button(gdk::BUTTON_MIDDLE);
            middle.connect_released(move |_, presses, _, _| {
                if presses == 1 {
                    let service = NotificationCenter {
                        inner: middle_inner.clone(),
                    }
                    .inner
                    .borrow()
                    .service
                    .clone();

                    service.close(id);
                }
            });
            card.add_controller(middle);

            let right = gtk::GestureClick::new();
            let right_inner = self.inner.clone();

            right.set_button(gdk::BUTTON_SECONDARY);
            right.connect_released(move |_, presses, _, _| {
                if presses == 1 {
                    NotificationCenter {
                        inner: right_inner.clone(),
                    }
                    .show();
                }
            });
            card.add_controller(right);
        }

        card
    }

    fn attach_card_click(&self, target: &impl IsA<gtk::Widget>, id: u32, toast: bool) {
        let gesture = gtk::GestureClick::new();
        let weak = Rc::downgrade(&self.inner);

        gesture.set_button(gdk::BUTTON_PRIMARY);
        gesture.connect_released(move |_, presses, _, _| {
            if presses != 1 {
                return;
            }

            let Some(inner) = weak.upgrade() else {
                return;
            };
            let center = NotificationCenter { inner };
            let Some(notification) = center.find(id) else {
                return;
            };

            if notification
                .actions
                .iter()
                .any(|action| action.id == "default")
            {
                center.invoke(id, Some("default"), toast);
            } else if toast {
                center.show();
            }
        });
        target.add_controller(gesture);
        target.set_cursor_from_name(Some("pointer"));
    }

    /// Invoke an action on behalf of a card or a toast.  A `resident`
    /// notification keeps its record when an action runs, so the toast that
    /// showed it is the one thing that has to go.
    fn invoke(&self, id: u32, action: Option<&str>, toast: bool) {
        let resident = self
            .find(id)
            .is_some_and(|notification| notification.resident);

        self.inner.borrow().service.invoke(id, action);

        if resident && toast && self.inner.borrow_mut().toasts.remove(id) {
            self.cancel_timer(id);
            self.rebuild_toasts();
        }
    }

    /// Bring the corner in line with the queue, card by card.
    ///
    /// A stack is not a picture of the queue, it is the queue: a card that is
    /// gone leaves, a card that arrived is built, and a card whose
    /// notification has not changed is left exactly as it is.  Remaking the
    /// whole stack for every arrival and expiry was what made the corner blink
    /// and what left a compositor blurring the surface the size it used to be.
    fn rebuild_toasts(&self) {
        let (queue, stack, window, position, timers, drawn, width, countdown) = {
            let mut state = self.inner.borrow_mut();
            let drawn = std::mem::take(&mut state.drawn);

            (
                state.toasts.clone(),
                state.toast_stack.clone(),
                state.toast_window.clone(),
                state.position,
                state
                    .timers
                    .iter()
                    .map(|(id, timer)| (*id, timer.fraction()))
                    .collect::<HashMap<u32, f64>>(),
                drawn,
                state.toast_width,
                state.toast_progress,
            )
        };
        let snapshot = self.inner.borrow().service.snapshot();
        let mut ids = queue.ids().to_vec();

        ids.retain(|id| snapshot.iter().any(|notification| notification.id == *id));

        let known: HashSet<u32> = ids.iter().copied().collect();
        let stale: Vec<u32> = timers
            .keys()
            .filter(|id| !known.contains(id))
            .copied()
            .collect();

        for id in stale {
            self.cancel_timer(id);
        }

        // The newest notice is the one nearest the screen's edge, so a stack
        // anchored to the bottom is drawn in the other order.
        let ordered = toast_order(&ids, position);

        // The cards the stack should hold, in drawing order.  A card whose
        // notification and countdown are the ones it already shows is reused,
        // not rebuilt.
        let mut wanted: Vec<(u32, gtk::Widget)> = Vec::new();
        let mut kept: HashSet<u32> = HashSet::new();

        for id in ordered {
            let Some(notification) = snapshot.iter().find(|notice| notice.id == id) else {
                continue;
            };
            let carries_bar = countdown && timers.contains_key(&id);

            if let Some(existing) = drawn.get(&id)
                && existing.notification == *notification
                && existing.bar == carries_bar
            {
                wanted.push((id, existing.card.clone()));
                kept.insert(id);

                continue;
            }

            let bar = carries_bar.then(|| lifetime_bar(timers[&id], width - 2 * 14 - 2));
            let card = self.build_card(notification, true, bar.as_ref());

            match bar {
                Some(bar) => {
                    self.inner.borrow_mut().progress.insert(id, bar);
                }
                None => {
                    self.inner.borrow_mut().progress.remove(&id);
                }
            }

            // Only a notice that was not in the corner before fades in.
            if !drawn.contains_key(&id) {
                card.add_css_class("gna-toast-new");
            }

            wanted.push((id, card.upcast()));
        }

        // Everything the corner drew that is not being kept leaves the stack:
        // a notice that is gone, and a card that changed and was rebuilt above.
        // The cards that stay are not touched at all, so a fade in progress
        // keeps going and a paused countdown stays paused.
        for (id, drawn) in &drawn {
            if !kept.contains(id) {
                stack.remove(&drawn.card);
            }
        }

        // Then every wanted card is put in its place.  A card already where it
        // belongs is not moved: `insert_child_after` with no sibling is the
        // head of the stack, which is where the newest notice of a top-anchored
        // corner sits.
        let mut previous: Option<gtk::Widget> = None;

        for (_, card) in &wanted {
            let in_place = match &previous {
                None => stack.first_child().as_ref() == Some(card),
                Some(previous) => previous.next_sibling().as_ref() == Some(card),
            };

            if !in_place {
                if card.parent().is_some() {
                    stack.reorder_child_after(card, previous.as_ref());
                } else {
                    stack.insert_child_after(card, previous.as_ref());
                }
            }

            previous = Some(card.clone());
        }

        let drawn: HashMap<u32, DrawnToast> = wanted
            .into_iter()
            .filter_map(|(id, card)| {
                let notification = snapshot.iter().find(|notice| notice.id == id)?;

                Some((
                    id,
                    DrawnToast {
                        notification: notification.clone(),
                        bar: countdown && timers.contains_key(&id),
                        card,
                    },
                ))
            })
            .collect();

        self.inner.borrow_mut().drawn = drawn;
        self.fit_toasts();
        window.set_visible(!ids.is_empty());
    }

    /// Ask the corner for exactly the height its cards need.
    ///
    /// The layer surface is what a compositor blurs, and a toplevel keeps the
    /// size it was last given: a surface that once held three toasts stays
    /// three cards tall, so the one card left sits in a blurred rectangle
    /// twice its size.  Measuring the stack and asking for that height is what
    /// keeps the box the cards and nothing else.
    fn fit_toasts(&self) {
        let (window, stack, width) = {
            let state = self.inner.borrow();

            (
                state.toast_window.clone(),
                state.toast_stack.clone(),
                state.toast_width,
            )
        };
        // A stack with no cards in it has nothing to measure; it is about to be
        // hidden, and the next rebuild fits it again.
        let (_, natural, _, _) = stack.measure(gtk::Orientation::Vertical, width);

        if natural > 0 {
            window.set_default_size(width, natural);
        }
    }

    fn clear_toasts(&self) {
        let ids = self.inner.borrow().toasts.ids().to_vec();
        let mut transients = Vec::new();

        for id in ids {
            self.cancel_timer(id);

            if self
                .find(id)
                .is_some_and(|notification| notification.transient)
            {
                transients.push(id);
            }
        }

        self.inner.borrow_mut().toasts.clear();

        // Transient notices only ever existed in the corner.  When the corner
        // is cleared (opening the centre, DND) their records go with it, so an
        // evicted id is genuinely unknown to CloseNotification.
        if !transients.is_empty() {
            let service = self.inner.borrow().service.clone();

            service.close_many(&transients);
        }

        self.rebuild_toasts();
    }

    fn start_timer(&self, notification: &Notification) {
        let total = i64::from(notification.expire_timeout);

        self.cancel_timer(notification.id);

        if total <= 0 {
            return;
        }

        self.inner
            .borrow_mut()
            .timers
            .insert(notification.id, ToastTimer::new(total));
        self.resume_timer(notification.id);
    }

    fn resume_timer(&self, id: u32) {
        let (paused_remaining, countdown) = {
            let state = self.inner.borrow();

            match state.timers.get(&id) {
                None => return,
                // Already running: a leave can arrive after a rebuild without a
                // matching pause.
                Some(timer) if timer.started.is_some() => return,
                Some(timer) => (timer.remaining_ms, state.toast_progress),
            }
        };

        if paused_remaining <= 0 {
            self.inner.borrow_mut().timers.remove(&id);
            self.expire_toast(id);

            return;
        }

        let weak = Rc::downgrade(&self.inner);
        // A countdown bar has to be moved, so it needs a tick; a toast without
        // one only has to be taken away when its time is up, so it gets a
        // single source instead of ten wake-ups a second for its whole life.
        let source = if countdown {
            glib::timeout_add_local(TOAST_TICK, move || {
                let Some(inner) = weak.upgrade() else {
                    return glib::ControlFlow::Break;
                };

                NotificationCenter { inner }.tick(id)
            })
        } else {
            glib::timeout_add_local_once(
                Duration::from_millis(paused_remaining as u64),
                move || {
                    if let Some(inner) = weak.upgrade() {
                        NotificationCenter { inner }.expire_timer(id);
                    }
                },
            )
        };

        match self.inner.borrow_mut().timers.get_mut(&id) {
            Some(timer) => {
                timer.started = Some(Instant::now());
                timer.source = Some(source);
            }
            None => crate::remove_source(source),
        }
    }

    fn pause_timer(&self, id: u32) {
        let mut state = self.inner.borrow_mut();
        let Some(timer) = state.timers.get_mut(&id) else {
            return;
        };

        if timer.started.is_none() {
            return;
        }

        let remaining = timer.remaining_now();

        if let Some(source) = timer.source.take() {
            crate::remove_source(source);
        }

        timer.remaining_ms = remaining;
        timer.started = None;
    }

    fn tick(&self, id: u32) -> glib::ControlFlow {
        let (remaining, total, bar) = {
            let state = self.inner.borrow();
            let Some(timer) = state.timers.get(&id) else {
                return glib::ControlFlow::Break;
            };

            (
                timer.remaining_now(),
                timer.total_ms,
                state.progress.get(&id).cloned(),
            )
        };

        if total <= 0 {
            return glib::ControlFlow::Break;
        }

        if let Some(bar) = bar {
            bar.set_fraction((remaining as f64 / total as f64).clamp(0.0, 1.0));
        }

        if remaining > 0 {
            return glib::ControlFlow::Continue;
        }

        self.expire_timer(id);

        glib::ControlFlow::Break
    }

    /// The clock ran out: forget it and take the card away.
    fn expire_timer(&self, id: u32) {
        self.inner.borrow_mut().timers.remove(&id);
        self.inner.borrow_mut().progress.remove(&id);
        self.expire_toast(id);
    }

    fn expire_toast(&self, id: u32) {
        self.inner.borrow_mut().timers.remove(&id);
        self.inner.borrow_mut().progress.remove(&id);
        self.inner.borrow_mut().toasts.remove(id);

        let transient = self
            .find(id)
            .is_some_and(|notification| notification.transient);

        if transient {
            let service = self.inner.borrow().service.clone();

            service.expire(id);
        } else {
            self.rebuild_toasts();
        }
    }

    fn cancel_timer(&self, id: u32) {
        let timer = self.inner.borrow_mut().timers.remove(&id);

        if let Some(timer) = timer
            && let Some(source) = timer.source
        {
            crate::remove_source(source);
        }

        self.inner.borrow_mut().progress.remove(&id);
    }

    fn install_style(&self, style: &Style) {
        let Some(display) = gdk::Display::default() else {
            return;
        };

        // Tokens, then the stock rules, then what the settings decided, then
        // the user's own stylesheet: each step can be overridden by the one
        // after it.  The generated surfaces use plain class selectors for that
        // reason -- an id-qualified selector would beat a user's `.gna-card`.
        let sheet = format!(
            "{}\n{BASE_CSS}\n{}{}{}\n{}\n{}\n{}\n{}\n{}",
            css_tokens(style),
            css_window_rules(&widget_id("notifications")),
            css_window_rules(&widget_id("toasts")),
            css_window_rules(&widget_id("hud")),
            css_radius_rules(style),
            css_surface_rules(style, "gna-panel", None),
            css_surface_rules(style, "gna-toast", Some(TOAST_SURFACE_CSS)),
            css_surface_rules(style, "gna-hud", None),
            style.css.as_deref().unwrap_or("")
        );
        let css = gtk::CssProvider::new();

        css.connect_parsing_error(|_, _, error| {
            eprintln!("gna: stylesheet: {error}");
        });
        css.load_from_string(&sheet);

        let mut state = self.inner.borrow_mut();

        if let Some(previous) = state.css.take() {
            gtk::style_context_remove_provider_for_display(&display, &previous);
        }

        gtk::style_context_add_provider_for_display(
            &display,
            &css,
            gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
        );
        state.css = Some(css);
    }
}

impl Drop for State {
    fn drop(&mut self) {
        let timers = std::mem::take(&mut self.timers);

        for (_, timer) in timers {
            if let Some(source) = timer.source {
                crate::remove_source(source);
            }
        }

        if let Some(css) = self.css.take()
            && let Some(display) = gdk::Display::default()
        {
            gtk::style_context_remove_provider_for_display(&display, &css);
        }

        self.panel_window.destroy();
        self.toast_window.destroy();
    }
}

fn panel_button(icon: &str, tooltip: &str) -> gtk::Button {
    let image = gtk::Image::from_icon_name(icon);
    let button = gtk::Button::new();

    image.set_pixel_size(15);
    button.set_child(Some(&image));
    button.add_css_class("gna-panel-button");
    button.set_tooltip_text(Some(tooltip));

    button
}

fn close_button() -> gtk::Button {
    let image = gtk::Image::from_icon_name("window-close-symbolic");
    let button = gtk::Button::new();

    image.set_pixel_size(12);
    button.set_child(Some(&image));
    button.add_css_class("gna-panel-button");
    button.add_css_class("gna-card-close");
    button.set_tooltip_text(Some("Dismiss"));

    button
}

/// An action's button, capped at the width the card can give it.
///
/// Action names are text a client sends, and a plain label makes its button as
/// wide as the text: one "Open the thing that has an extremely long name" was
/// enough to stretch the whole corner past the width the settings asked for.
/// The label is ellipsized and capped instead, and the full name stays in the
/// tooltip, so nothing is lost by fitting.  The card itself wraps, so a long
/// name that is allowed to wrap is not what this is about: a button is one line
/// by design.
fn action_button(text: &str, pixels: i32) -> gtk::Button {
    let label = gtk::Label::new(Some(text));
    let button = gtk::Button::new();

    label.set_ellipsize(gtk::pango::EllipsizeMode::End);
    label.set_max_width_chars(chars_for(&label, pixels));
    button.set_child(Some(&label));
    button.set_tooltip_text(Some(text));
    button.set_valign(gtk::Align::Center);

    button
}

/// How many characters of `label`'s own font fit in `pixels`.
///
/// GTK caps a label's natural width in characters, not in pixels, and a
/// settings file can change the font and its size, so the count is measured
/// from the label's Pango context rather than guessed from a constant.  A digit
/// is a fair stand-in for the average glyph, and on the wide side of one.
fn chars_for(label: &gtk::Label, pixels: i32) -> i32 {
    let context = label.pango_context();
    let metrics = context.metrics(None, None);
    let digit = metrics.approximate_digit_width() / gtk::pango::SCALE;

    chars_in(pixels, digit)
}

/// The arithmetic behind [`chars_for`], on its own so it can be tested without
/// a display: never fewer than a few characters (a cap of one letter is an icon,
/// not a button) and never a width that a label would round back up.
fn chars_in(pixels: i32, glyph: i32) -> i32 {
    (pixels / glyph.max(1)).clamp(4, 200)
}

/// The application's picture in a rounded tile: the inline image if the client
/// sent one, else its image path or icon name, else a monogram.  The tile is
/// always there, so cards align even when a client sends no icon at all.
fn icon_tile(
    notification: Option<&Notification>,
    fallback_icon: &str,
    application: &str,
    tile: i32,
    pixel: i32,
) -> gtk::CenterBox {
    let container = gtk::CenterBox::new();

    container.add_css_class("gna-icon-tile");
    container.set_size_request(tile, tile);
    container.set_halign(gtk::Align::Start);
    container.set_valign(gtk::Align::Center);

    let icon = match notification {
        Some(notification) if !notification.icon().is_empty() => notification.icon(),
        _ => fallback_icon,
    };
    let content: gtk::Widget = match notification.and_then(|item| inline_image(item, pixel)) {
        Some(image) => image.upcast(),
        None if !icon.is_empty() => icon_image(icon, pixel).upcast(),
        None => monogram(application, tile).upcast(),
    };

    container.set_center_widget(Some(&content));

    container
}

fn inline_image(notification: &Notification, pixel: i32) -> Option<gtk::Image> {
    let image = notification.inline_image()?;
    let (rgba, stride) = image.rgba()?;
    let bytes = glib::Bytes::from_owned(rgba);
    let texture = gdk::MemoryTexture::new(
        image.width,
        image.height,
        gdk::MemoryFormat::R8g8b8a8,
        &bytes,
        stride,
    );
    let widget = gtk::Image::from_paintable(Some(&texture));

    widget.set_pixel_size(pixel);

    Some(widget)
}

fn icon_image(icon: &str, pixel_size: i32) -> gtk::Image {
    let image = if let Some(path) = icon
        .starts_with("file://")
        .then(|| gio::File::for_uri(icon).path())
        .flatten()
    {
        gtk::Image::from_file(path)
    } else if Path::new(icon).is_absolute() {
        gtk::Image::from_file(icon)
    } else {
        gtk::Image::from_icon_name(icon)
    };

    image.set_pixel_size(pixel_size);
    image
}

fn monogram(application: &str, tile: i32) -> gtk::Label {
    let letter = application
        .chars()
        .find(|character| !character.is_whitespace())
        .map(|character| character.to_uppercase().to_string())
        .unwrap_or_else(|| "?".to_owned());
    let label = gtk::Label::new(None);

    label.add_css_class("gna-monogram");
    label.set_markup(&format!(
        "<span size=\"{}\">{}</span>",
        (tile as f64 * 0.34 * 1024.0) as i32,
        format::markup_escape(&letter)
    ));
    label.set_halign(gtk::Align::Center);
    label.set_valign(gtk::Align::Center);

    label
}

/// A toast's remaining lifetime as a track and a fill.  GTK's progress widget
/// measures oddly inside a freshly rebuilt stack, so the two boxes give the
/// same look without the warnings and let the fill size follow the timer.
#[derive(Clone)]
struct LifetimeBar {
    track: gtk::Box,
    fill: gtk::Box,
    /// What the fill is sized against before the track has been allocated.
    fallback: i32,
}

impl LifetimeBar {
    fn set_fraction(&self, fraction: f64) {
        let fraction = fraction.clamp(0.0, 1.0);
        // Before the first allocation the track has no width yet, so use the
        // toast's configured content width; ticks refine it once it is on
        // screen.
        let width = match self.track.width() {
            0 => self.fallback,
            width => width,
        } as f64;

        self.fill
            .set_size_request((width * fraction).round() as i32, -1);
    }
}

fn lifetime_bar(fraction: f64, fallback: i32) -> LifetimeBar {
    let track = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    let fill = gtk::Box::new(gtk::Orientation::Horizontal, 0);

    track.add_css_class("gna-toast-progress");
    track.set_hexpand(true);
    fill.add_css_class("gna-toast-progress-fill");
    fill.set_halign(gtk::Align::Start);
    fill.set_valign(gtk::Align::Fill);
    track.append(&fill);

    let bar = LifetimeBar {
        track,
        fill,
        fallback,
    };

    bar.set_fraction(fraction);
    bar
}

/// A client's own progress, from the `value` hint: a track with a fill that is
/// as wide as the fraction asked for.  The card's real width is only known once
/// it is on screen, so the first frame uses the surface's width and the `map`
/// signal replaces it with the one the card was given.
fn progress_meter(value: u8, fallback: i32) -> gtk::Box {
    let fraction = f64::from(value.min(100)) / 100.0;
    let track = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    let fill = gtk::Box::new(gtk::Orientation::Horizontal, 0);

    track.add_css_class("gna-progress");
    track.set_hexpand(true);
    fill.add_css_class("gna-progress-fill");
    fill.set_halign(gtk::Align::Start);
    fill.set_valign(gtk::Align::Fill);
    fill.set_size_request((f64::from(fallback) * fraction).round() as i32, -1);
    track.append(&fill);

    track.connect_map(move |track| {
        let width = track.width();

        if width > 0 {
            fill.set_size_request((f64::from(width) * fraction).round() as i32, -1);
        }
    });

    track
}

fn set_body(label: &gtk::Label, body: &str) {
    if let Some(markup) = body_markup(body) {
        label.set_markup(&markup);
    } else {
        label.set_text(body);
    }
}

fn empty_state(all_clear: bool) -> gtk::Box {
    let empty = gtk::Box::new(gtk::Orientation::Vertical, 8);
    let badge = gtk::CenterBox::new();
    let mark = gtk::Image::from_icon_name("preferences-system-notifications-symbolic");
    let title = gtk::Label::new(Some(if all_clear {
        "You are all caught up."
    } else {
        "Nothing matches."
    }));
    let hint = gtk::Label::new(Some(if all_clear {
        "New notifications land here, grouped by application."
    } else {
        "Try another search or choose All."
    }));

    empty.add_css_class("gna-panel-empty");
    empty.set_halign(gtk::Align::Center);
    empty.set_valign(gtk::Align::Center);

    badge.add_css_class("gna-empty-badge");
    badge.set_size_request(82, 82);
    badge.set_halign(gtk::Align::Center);
    mark.set_pixel_size(34);
    mark.add_css_class("gna-panel-empty-icon");
    badge.set_center_widget(Some(&mark));

    title.add_css_class("gna-panel-empty-title");
    hint.add_css_class("gna-panel-empty-hint");
    title.set_halign(gtk::Align::Center);
    hint.set_halign(gtk::Align::Center);
    hint.set_wrap(true);
    hint.set_justify(gtk::Justification::Center);
    hint.set_max_width_chars(34);

    empty.append(&badge);
    empty.append(&title);
    empty.append(&hint);

    empty
}

#[cfg(test)]
mod tests {
    use super::*;

    fn notification(
        id: u32,
        application: &str,
        summary: &str,
        timestamp_us: i64,
        read: bool,
        transient: bool,
    ) -> Notification {
        Notification {
            id,
            app_name: application.to_owned(),
            app_icon: String::new(),
            summary: summary.to_owned(),
            body: String::new(),
            desktop_entry: None,
            image_path: None,
            image_data: None,
            category: None,
            urgency: 1,
            transient,
            resident: false,
            read,
            timestamp_us,
            expire_timeout: -1,
            progress: None,
            stack_tag: None,
            sound: None,
            repeats: 1,
            actions: Vec::new(),
        }
    }

    #[test]
    fn groups_follow_the_newest_activity() {
        let snapshot = vec![
            notification(1, "Build", "old", 1, false, false),
            notification(2, "Mail", "newer", 2, false, false),
            notification(3, "Build", "newest", 3, false, false),
        ];
        let groups = group_notifications(&snapshot);

        assert_eq!(groups.len(), 2);
        assert_eq!(groups[0].app, "Build");
        assert_eq!(
            groups[0]
                .notifications
                .iter()
                .map(|notification| notification.summary.as_str())
                .collect::<Vec<_>>(),
            ["newest", "old"]
        );
        assert_eq!(groups[1].app, "Mail");
    }

    #[test]
    fn an_empty_application_name_gets_a_readable_group() {
        let groups = group_notifications(&[notification(1, "", "hello", 1, false, false)]);

        assert_eq!(groups[0].app, "Notifications");
    }

    #[test]
    fn the_feed_hides_transient_notices_and_filters_on_both_axes() {
        let snapshot = vec![
            notification(1, "Mail", "Invoice from Ada", 3, false, false),
            notification(2, "Mail", "Lunch?", 2, false, false),
            notification(3, "Build", "Invoice failed", 1, false, false),
            notification(4, "Mail", "A passing toast", 4, false, true),
        ];

        let all = visible_groups(&snapshot, None, "");
        let mail = visible_groups(&snapshot, Some("Mail"), "");
        let invoices = visible_groups(&snapshot, None, "invoice");
        let mail_invoices = visible_groups(&snapshot, Some("Mail"), "INVOICE");

        assert_eq!(
            all.iter()
                .map(|group| group.notifications.len())
                .sum::<usize>(),
            3,
            "the transient notice is not part of the feed"
        );
        assert_eq!(mail.len(), 1);
        assert_eq!(mail[0].notifications.len(), 2);
        assert_eq!(
            invoices
                .iter()
                .map(|group| group.notifications.len())
                .sum::<usize>(),
            2
        );
        assert_eq!(
            mail_invoices[0].notifications[0].summary,
            "Invoice from Ada"
        );
    }

    #[test]
    fn application_chips_follow_the_feed_and_count_their_own() {
        let snapshot = vec![
            notification(1, "Mail", "one", 1, false, false),
            notification(2, "Build", "two", 2, false, false),
            notification(3, "Mail", "three", 3, false, false),
            notification(4, "Mail", "transient", 4, false, true),
        ];
        let filters = app_filters(&snapshot);

        assert_eq!(filters, [("Mail".to_owned(), 2), ("Build".to_owned(), 1)]);
    }

    #[test]
    fn the_summary_counts_what_is_new() {
        assert_eq!(panel_summary(0, 0), "Nothing new");
        assert_eq!(panel_summary(1, 0), "1 notification");
        assert_eq!(panel_summary(1, 1), "1 notification · 1 unread");
        assert_eq!(panel_summary(4, 0), "4 notifications");
        assert_eq!(panel_summary(4, 2), "4 notifications · 2 unread");
    }

    #[test]
    fn a_filtered_header_says_how_much_is_showing() {
        assert_eq!(filtered_summary(0, 4), "No matches");
        assert_eq!(
            filtered_summary(0, 0),
            "",
            "an empty centre is not a failed search"
        );
        assert_eq!(filtered_summary(1, 4), "1 of 4 notifications");
        assert_eq!(filtered_summary(3, 4), "3 of 4 notifications");
        assert_eq!(
            filtered_summary(4, 4),
            "",
            "an unfiltered feed uses its own summary"
        );
    }

    #[test]
    fn relative_times_stay_short_and_become_a_date_when_old() {
        let now = 1_700_000_000_000_000i64;

        assert_eq!(relative_time(0, now), "");
        assert_eq!(relative_time(now - 30_000_000, now), "now");
        assert_eq!(relative_time(now - 5 * 60_000_000, now), "5m");
        assert_eq!(relative_time(now - 3 * 3_600_000_000, now), "3h");
        assert_eq!(relative_time(now - 2 * 86_400_000_000, now), "2d");
        assert!(!relative_time(now - 30 * 86_400_000_000, now).is_empty());
    }

    #[test]
    fn the_toast_queue_is_newest_first_and_bounded() {
        let mut queue = ToastQueue::default();

        queue.set_limit(2);

        assert_eq!(queue.posted(1), None);
        assert_eq!(queue.posted(2), None);

        let dropped = queue.posted(3);

        assert_eq!(dropped, Some(1));
        assert_eq!(queue.ids(), [3, 2]);
        assert_eq!(queue.posted(2), None, "re-posting moves it to the front");
        assert_eq!(queue.ids(), [2, 3]);
        assert_eq!(queue.set_limit(1), [3]);
        assert_eq!(queue.ids(), [2]);
        assert!(queue.remove(2));
        assert!(!queue.remove(2));
    }

    #[test]
    fn the_newest_toast_is_the_one_nearest_the_edge() {
        // The queue is newest first.  A corner at the top draws it as it is, so
        // the newest card is the topmost; one at the bottom draws it back to
        // front, so the newest card is the lowest.  Either way the cards that
        // survive an arrival keep their relative order, which is what lets a
        // rebuild leave them alone.
        assert_eq!(toast_order(&[3, 2, 1], ToastPosition::TopRight), [3, 2, 1]);
        assert_eq!(
            toast_order(&[3, 2, 1], ToastPosition::BottomLeft),
            [1, 2, 3]
        );
        assert_eq!(toast_order(&[3, 2], ToastPosition::TopCenter), [3, 2]);
        assert!(toast_order(&[], ToastPosition::BottomCenter).is_empty());
    }

    #[test]
    fn a_width_is_turned_into_a_character_cap() {
        // 180 px of a font whose glyphs are 9 px is twenty characters, and a
        // narrower font fits more of them.
        assert_eq!(chars_in(180, 9), 20);
        assert_eq!(chars_in(180, 6), 30);
        // A cap below a handful of letters is not a button, and a glyph that
        // measured as nothing must not divide by zero.
        assert_eq!(chars_in(10, 9), 4);
        assert_eq!(chars_in(90, 0), 90);
        // A very wide card still gets a finite cap.
        assert_eq!(chars_in(100_000, 8), 200);
    }

    #[test]
    fn markup_is_limited_to_three_nesting_tags() {
        assert_eq!(body_markup("<b>hello</b>").as_deref(), Some("<b>hello</b>"));
        assert_eq!(
            body_markup("a & b").as_deref(),
            None,
            "unparsable markup falls back to plain text"
        );
        assert_eq!(
            body_markup("<span size=\"99999999\">spoof</span>").as_deref(),
            Some("spoof"),
            "attribute tags are removed, their text kept"
        );
        assert_eq!(body_markup("<b>unclosed"), None);
        assert_eq!(body_markup("<b>wrong</i>"), None);
        assert_eq!(body_markup("plain body").as_deref(), Some("plain body"));
    }
}
