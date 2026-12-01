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
//! reading a notification should never race its timer — and a thin progress bar
//! at its foot shows how much of the lifetime is left.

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
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};

use crate::Style;
use crate::format;
use crate::notifications::{
    Notification, NotificationEvent, NotificationEventSubscription, NotificationService,
};
use crate::settings::Settings;
use crate::{
    ToastPosition, css_radius_rules, css_surface_rules, css_tokens, css_window_rules, widget_id,
};

pub const PANEL_WIDTH: i32 = 404;
pub const TOAST_WIDTH: i32 = 404;
/// How many toasts the corner shows when a settings file does not say.
pub const TOAST_LIMIT: usize = 5;
const SURFACE_MARGIN: i32 = 8;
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

/// The toast stack starts below a top bar and otherwise uses the screen margin.
pub fn toast_top_margin(style: &Style) -> i32 {
    style.top_margin + SURFACE_MARGIN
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
    /// The toasts the corner drew on the last rebuild: one that was not there
    /// before is the only one that fades in, so the stack does not blink as a
    /// whole whenever a notice arrives or expires.
    drawn: HashSet<u32>,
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
    /// Whether the windows have become layer surfaces yet: until they have,
    /// anchoring and margins would only produce warnings.
    layered: bool,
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

impl NotificationCenter {
    pub fn new(
        application: &gtk::Application,
        service: &NotificationService,
        settings: &Settings,
    ) -> Self {
        let panel_window = surface_window(application, "notifications", "Gná notifications");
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
        panel.set_size_request(PANEL_WIDTH, -1);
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

        let toast_window = surface_window(application, "toasts", "Gná toasts");
        let toast_stack = gtk::Box::new(gtk::Orientation::Vertical, 8);

        toast_stack.add_css_class("gna-toast-stack");
        toast_stack.set_size_request(TOAST_WIDTH, -1);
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
            drawn: HashSet::new(),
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
            layered: false,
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

        let dropped = {
            let mut state = self.inner.borrow_mut();

            state.position = settings.position;

            state.toasts.set_limit(settings.max_toasts)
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

        self.apply_toast_placement(&settings.style);
        self.rebuild_toasts();

        let state = self.inner.borrow();

        state.groups.queue_draw();
        state.toast_stack.queue_draw();
        state.toast_window.queue_draw();
    }

    /// Anchor the toast stack where the settings say it goes.  A top stack
    /// starts below a top bar, which is what `#:top-margin` is; a bottom one
    /// only needs the screen margin.  Before the surface is a layer surface
    /// there is nothing to anchor, so this is a no-op until then.
    fn apply_toast_placement(&self, style: &Style) {
        let (layered, position, toast) = {
            let state = self.inner.borrow();

            (state.layered, state.position, state.toast_window.clone())
        };

        if !layered {
            return;
        }

        let top = position.is_top();
        let right = position.is_right();
        let bar_margin = if top {
            toast_top_margin(style)
        } else {
            SURFACE_MARGIN
        };

        toast.set_anchor(Edge::Top, top);
        toast.set_anchor(Edge::Bottom, !top);
        toast.set_anchor(Edge::Left, !right);
        toast.set_anchor(Edge::Right, right);
        toast.set_margin(Edge::Top, if top { bar_margin } else { SURFACE_MARGIN });
        toast.set_margin(Edge::Bottom, if top { SURFACE_MARGIN } else { bar_margin });
        toast.set_margin(Edge::Left, SURFACE_MARGIN);
        toast.set_margin(Edge::Right, SURFACE_MARGIN);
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
            panel.init_layer_shell();
            panel.set_namespace(Some("gna-notifications"));
            panel.set_layer(Layer::Overlay);
            panel.set_anchor(Edge::Top, true);
            panel.set_anchor(Edge::Bottom, true);
            panel.set_anchor(Edge::Right, true);
            panel.set_margin(Edge::Top, SURFACE_MARGIN);
            panel.set_margin(Edge::Right, SURFACE_MARGIN);
            panel.set_margin(Edge::Bottom, SURFACE_MARGIN);
            panel.set_margin(Edge::Left, SURFACE_MARGIN);
            panel.set_exclusive_zone(0);
            // The centre has a search field and a keyboard shortcut, so it asks
            // for the keyboard when it has focus; the toast stack never does.
            panel.set_keyboard_mode(KeyboardMode::OnDemand);

            toast.init_layer_shell();
            toast.set_namespace(Some("gna-toasts"));
            toast.set_layer(Layer::Overlay);
            toast.set_exclusive_zone(0);
            toast.set_keyboard_mode(KeyboardMode::None);
        } else {
            let height = monitor_height(800);

            // A normal window has to stop somewhere; leave room for whatever
            // panel or dock the session has, and let the scroller do the rest.
            panel.set_default_size(PANEL_WIDTH, (height - 80).clamp(420, 840));
            // The stack is as tall as its cards; a fixed height would clip the
            // third toast on an X11 session with no layer shell.
            toast.set_default_size(TOAST_WIDTH, -1);
        }

        // From here on the toast window may be anchored and margined.
        self.inner.borrow_mut().layered = layered;
        self.apply_toast_placement(style);

        if layered {
            let height = monitor_height(800);

            // The surface is exactly the panel, and the toast surface is
            // exactly its stack: a compositor blurs a layer surface's whole
            // geometry, so an inset inside it would be blurred desktop showing
            // as a band around the card.
            panel.set_default_size(PANEL_WIDTH, (height - 2 * SURFACE_MARGIN).max(240));
        }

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

        // Turning do-not-disturb on dismisses what is already waiting in the
        // corner; the history keeps it.
        if dnd && !self.inner.borrow().toasts.is_empty() {
            self.clear_toasts();
        }
    }

    fn posted(&self, id: u32) {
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
        let mut shown = 0;

        for action in &notification.actions {
            if shown >= limit || action.label.is_empty() {
                continue;
            }

            let button = gtk::Button::with_label(&action.label);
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
            footer.append(&button);
            shown += 1;
        }

        if footer.first_child().is_some() {
            card.append(&footer);
        }

        // A client that sends the `value` hint is telling the user how far a
        // job has got; the countdown bar, when there is one, stays below it.
        if let Some(value) = notification.progress {
            card.append(&progress_meter(value, toast));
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

    fn rebuild_toasts(&self) {
        let (queue, stack, window, position, timers, drawn) = {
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

        while let Some(child) = stack.first_child() {
            stack.remove(&child);
        }

        self.inner.borrow_mut().progress.clear();

        // The newest notice is the one nearest the screen's edge, so a stack
        // anchored to the bottom is drawn in the other order.
        let ordered: Vec<u32> = if position.is_top() {
            ids.clone()
        } else {
            ids.iter().rev().copied().collect()
        };

        for id in &ordered {
            let Some(notification) = snapshot.iter().find(|notification| notification.id == *id)
            else {
                continue;
            };
            let bar = timers.get(id).map(|fraction| lifetime_bar(*fraction));

            if let Some(bar) = &bar {
                self.inner.borrow_mut().progress.insert(*id, bar.clone());
            }

            let card = self.build_card(notification, true, bar.as_ref());

            // Only a notice that was not in the corner before fades in: the
            // stack is rebuilt as a whole on every change, and animating all
            // of it made the toasts that stayed put blink each time one
            // arrived or went.
            if !drawn.contains(id) {
                card.add_css_class("gna-toast-new");
            }

            stack.append(&card);
        }

        self.inner.borrow_mut().drawn = known;
        window.set_visible(!ids.is_empty());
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
        let paused_remaining = {
            let state = self.inner.borrow();

            match state.timers.get(&id) {
                None => return,
                // Already running: a leave can arrive after a rebuild without a
                // matching pause.
                Some(timer) if timer.started.is_some() => return,
                Some(timer) => timer.remaining_ms,
            }
        };

        if paused_remaining <= 0 {
            self.inner.borrow_mut().timers.remove(&id);
            self.expire_toast(id);

            return;
        }

        let weak = Rc::downgrade(&self.inner);
        let source = glib::timeout_add_local(TOAST_TICK, move || {
            let Some(inner) = weak.upgrade() else {
                return glib::ControlFlow::Break;
            };

            NotificationCenter { inner }.tick(id)
        });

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

        self.inner.borrow_mut().timers.remove(&id);
        self.inner.borrow_mut().progress.remove(&id);
        self.expire_toast(id);

        glib::ControlFlow::Break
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
            "{}\n{BASE_CSS}\n{}{}\n{}\n{}\n{}\n{}",
            css_tokens(style),
            css_window_rules(&widget_id("notifications")),
            css_window_rules(&widget_id("toasts")),
            css_radius_rules(style),
            css_surface_rules(style, "gna-panel", None),
            css_surface_rules(style, "gna-toast", Some(TOAST_SURFACE_CSS)),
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

fn monitor_height(fallback: i32) -> i32 {
    gdk::Display::default()
        .and_then(|display| display.monitors().item(0).and_downcast::<gdk::Monitor>())
        .map(|monitor| monitor.geometry().height())
        .unwrap_or(fallback)
}

fn surface_window(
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
}

impl LifetimeBar {
    fn set_fraction(&self, fraction: f64) {
        let fraction = fraction.clamp(0.0, 1.0);
        // Before the first allocation the track has no width yet, so use the
        // toast's known content width; ticks refine it once it is on screen.
        let width = match self.track.width() {
            0 => TOAST_WIDTH - 2 * 14 - 2,
            width => width,
        } as f64;

        self.fill
            .set_size_request((width * fraction).round() as i32, -1);
    }
}

fn lifetime_bar(fraction: f64) -> LifetimeBar {
    let track = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    let fill = gtk::Box::new(gtk::Orientation::Horizontal, 0);

    track.add_css_class("gna-toast-progress");
    track.set_hexpand(true);
    fill.add_css_class("gna-toast-progress-fill");
    fill.set_halign(gtk::Align::Start);
    fill.set_valign(gtk::Align::Fill);
    track.append(&fill);

    let bar = LifetimeBar { track, fill };

    bar.set_fraction(fraction);
    bar
}

/// A client's own progress, from the `value` hint: a track with a fill that is
/// as wide as the fraction asked for.  The card's real width is only known once
/// it is on screen, so the first frame uses the surface's width and the `map`
/// signal replaces it with the one the card was given.
fn progress_meter(value: u8, toast: bool) -> gtk::Box {
    let fraction = f64::from(value.min(100)) / 100.0;
    let fallback = if toast {
        TOAST_WIDTH - 2 * 14 - 2
    } else {
        PANEL_WIDTH - 2 * 13 - 2
    };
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

/// The toast surface is transparent: the cards are the surfaces, so the stack
/// itself must not paint a second panel behind them.  It is the outer edge of
/// the layer surface, and a fill here would be a rectangle around every card's
/// rounded corners.
const TOAST_SURFACE_CSS: &str = "
    window#gna-toasts .gna-toast-stack {
        background-color: transparent;
        background-image: none;
        border: none;
        box-shadow: none;
        outline: none;
    }
";

const BASE_CSS: &str = "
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
