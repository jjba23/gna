// gna -- a notification daemon for the desktop
//
// SPDX-License-Identifier: MIT
// Copyright © Josep Bigorra <jjbigorra@gmail.com>

//! The notification service and its store, ported from `src/notifications.c`.
//!
//! Gná owns `org.freedesktop.Notifications`: the same process that draws the
//! centre decides how a notification is stored, grouped, and when it is allowed
//! to interrupt.  The store is deliberately independent of D-Bus and GTK, so its
//! replacement, read state, history limit and timeout rules are testable without
//! a session.
//!
//! The service exports the four methods a desktop-application expects
//! (`Notify`, `CloseNotification`, `GetCapabilities`, `GetServerInformation`)
//! and the two signals (`NotificationClosed`, `ActionInvoked`).  Do not
//! disturb belongs to [`crate::idle::Idle`] when the shell has one; the service
//! only re-exposes that flag to the bar.

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::{Rc, Weak};

use gtk::gio;
use gtk::glib;
use gtk::prelude::*;
use gtk4 as gtk;

pub const BUS_NAME: &str = "org.freedesktop.Notifications";
pub const OBJECT_PATH: &str = "/org/freedesktop/Notifications";
pub const INTERFACE: &str = "org.freedesktop.Notifications";
pub const DEFAULT_TIMEOUT_MS: i32 = 10_000;

/// What the service tells clients it can render.  `body-images` is what makes
/// clients send a picture in the hint instead of an icon name.
pub const CAPABILITIES: &[&str] = &[
    "body",
    "body-markup",
    "body-images",
    "actions",
    "icon-static",
    "persistence",
];

/// How many notifications the store keeps when a settings file says nothing.
pub const DEFAULT_MAX_HISTORY: usize = 200;

/// The largest history a settings file may ask for.  Keeping the ceiling here,
/// beside the store, means a restored file and a live store agree on the bound.
pub const MAX_HISTORY_LIMIT: usize = 1_000;

/// How long two identical notifications are one, when a settings file does not
/// say.  Long enough to catch a burst, short enough that a genuinely repeated
/// message later is its own card.
pub const DEFAULT_COALESCE_MS: u64 = 1_000;

pub const CLOSED_EXPIRED: u32 = 1;
pub const CLOSED_DISMISSED: u32 = 2;
pub const CLOSED_CALL: u32 = 3;

const INTERFACE_XML: &str = "<node>
  <interface name='org.freedesktop.Notifications'>
    <method name='Notify'>
      <arg type='s' name='app_name' direction='in'/>
      <arg type='u' name='replaces_id' direction='in'/>
      <arg type='s' name='app_icon' direction='in'/>
      <arg type='s' name='summary' direction='in'/>
      <arg type='s' name='body' direction='in'/>
      <arg type='as' name='actions' direction='in'/>
      <arg type='a{sv}' name='hints' direction='in'/>
      <arg type='i' name='expire_timeout' direction='in'/>
      <arg type='u' name='id' direction='out'/>
    </method>
    <method name='CloseNotification'>
      <arg type='u' name='id' direction='in'/>
    </method>
    <method name='GetCapabilities'>
      <arg type='as' name='capabilities' direction='out'/>
    </method>
    <method name='GetServerInformation'>
      <arg type='s' name='name' direction='out'/>
      <arg type='s' name='vendor' direction='out'/>
      <arg type='s' name='version' direction='out'/>
      <arg type='s' name='spec_version' direction='out'/>
    </method>
    <signal name='NotificationClosed'>
      <arg type='u' name='id'/>
      <arg type='u' name='reason'/>
    </signal>
    <signal name='ActionInvoked'>
      <arg type='u' name='id'/>
      <arg type='s' name='action_key'/>
    </signal>
  </interface>
</node>";

thread_local! {
    /// The shell has one notification service.  Bar modules read it here, as
    /// the C modules read the shell singleton; `ui` installs it after startup
    /// and clears it during teardown.
    static CURRENT: RefCell<Option<NotificationService>> = const { RefCell::new(None) };
}

/// One `(id, label)` pair from the `Notify` actions array.  An empty id is the
/// application's default action.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Action {
    pub id: String,
    pub label: String,
}

/// The inline picture of the protocol's `image-data` hint: ARGB32 rows in
/// network byte order.  The bytes stay as the client sent them; a texture is
/// built only when a surface is actually drawing the notification, and the
/// history file drops the pixels rather than persisting megabytes of icon.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageData {
    pub width: i32,
    pub height: i32,
    pub rowstride: i32,
    pub has_alpha: bool,
    pub channels: i32,
    pub data: Vec<u8>,
}

impl ImageData {
    /// The largest image Gná will decode, in either direction.
    pub const MAX_EDGE: i32 = 2_048;
    /// The largest pixel payload Gná will keep, so one client cannot fill the
    /// daemon's memory with a single hint.
    pub const MAX_BYTES: usize = 8 * 1024 * 1024;

    /// Whether the hint is complete and within the bounds above.
    pub fn is_valid(&self) -> bool {
        let (width, height, channels, rowstride) =
            (self.width, self.height, self.channels, self.rowstride);

        if !(1..=Self::MAX_EDGE).contains(&width) || !(1..=Self::MAX_EDGE).contains(&height) {
            return false;
        }

        if !matches!(channels, 3 | 4) {
            return false;
        }

        let minimum_stride = width as i64 * channels as i64;
        let needed = rowstride as i64 * height as i64;

        rowstride as i64 >= minimum_stride
            && self.data.len() as i64 >= needed
            && self.data.len() <= Self::MAX_BYTES
    }

    /// The image as tightly packed RGBA8, the one layout a memory texture
    /// takes, with the stride that layout has.  The hint stores ARGB in network
    /// order (or RGB when it has three channels); both become RGBA here.
    pub fn rgba(&self) -> Option<(Vec<u8>, usize)> {
        if !self.is_valid() {
            return None;
        }

        let width = self.width as usize;
        let height = self.height as usize;
        let channels = self.channels as usize;
        let rowstride = self.rowstride as usize;
        let stride = width * 4;
        let mut pixels = vec![0; stride * height];

        for row in 0..height {
            let source_row = row * rowstride;
            let target_row = row * stride;

            for column in 0..width {
                let source = source_row + column * channels;
                let target = target_row + column * 4;

                if channels == 4 {
                    let alpha = if self.has_alpha {
                        self.data[source]
                    } else {
                        255
                    };

                    pixels[target] = self.data[source + 1];
                    pixels[target + 1] = self.data[source + 2];
                    pixels[target + 2] = self.data[source + 3];
                    pixels[target + 3] = alpha;
                } else {
                    pixels[target] = self.data[source];
                    pixels[target + 1] = self.data[source + 1];
                    pixels[target + 2] = self.data[source + 2];
                    pixels[target + 3] = 255;
                }
            }
        }

        Some((pixels, stride))
    }
}

/// One stored notification.  The timestamp is wall-clock microseconds, so a
/// centre can show the local time later.  `read` is the centre's own state: a
/// notification arrives unread and becomes read when the centre is closed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notification {
    pub id: u32,
    pub app_name: String,
    pub app_icon: String,
    pub summary: String,
    pub body: String,
    pub desktop_entry: Option<String>,
    pub image_path: Option<String>,
    pub image_data: Option<ImageData>,
    pub category: Option<String>,
    pub urgency: u8,
    pub transient: bool,
    /// The protocol's `resident` hint: invoking an action leaves the record in
    /// the history instead of closing it.
    pub resident: bool,
    pub read: bool,
    pub timestamp_us: i64,
    pub expire_timeout: i32,
    /// The `value` hint, 0–100: a client's own progress bar (a download, a
    /// volume level), drawn under the card.
    pub progress: Option<u8>,
    /// The `x-dunst-stack-tag` hint (and its `x-canonical-private-synchronous`
    /// spelling): a client that shows one notification at a time tags it, and a
    /// newer tagged notice replaces the older one rather than stacking on it.
    pub stack_tag: Option<String>,
    /// The sound to play when this notification is posted, already resolved to
    /// a file: the settings' own sound, or the one a rule chose, or nothing.
    pub sound: Option<PathBuf>,
    /// How many identical notifications this record stands for.  A burst of the
    /// same text is one card with a count, not five cards.
    pub repeats: u32,
    pub actions: Vec<Action>,
}

impl Notification {
    /// The image the centre should try first: an explicit image path, then the
    /// application's icon, then its desktop entry.  An inline `image-data` has
    /// no name, so [`Notification::inline_image`] is checked before this.
    pub fn icon(&self) -> &str {
        if let Some(path) = self.image_path.as_deref().filter(|value| !value.is_empty()) {
            return path;
        }

        if !self.app_icon.is_empty() {
            return &self.app_icon;
        }

        self.desktop_entry.as_deref().unwrap_or("")
    }

    /// The exact picture the client sent, when `image-data` was usable.
    pub fn inline_image(&self) -> Option<&ImageData> {
        self.image_data.as_ref()
    }

    pub fn action_count(&self) -> usize {
        self.actions.len()
    }

    pub fn action_label(&self, index: usize) -> &str {
        self.actions
            .get(index)
            .map(|action| action.label.as_str())
            .unwrap_or("")
    }

    pub fn action_id(&self, index: usize) -> &str {
        self.actions
            .get(index)
            .map(|action| action.id.as_str())
            .unwrap_or("")
    }
}

/// The protocol input before it becomes a stored notification.  Keeping this
/// separate makes the store's replacement logic readable: `replaces_id` is a
/// request instruction, never a stored notification's identity.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotificationRequest {
    pub replaces_id: u32,
    pub app_name: String,
    pub app_icon: String,
    pub summary: String,
    pub body: String,
    pub desktop_entry: Option<String>,
    pub image_path: Option<String>,
    pub image_data: Option<ImageData>,
    pub category: Option<String>,
    pub urgency: u8,
    pub transient: bool,
    pub resident: bool,
    pub timestamp_us: i64,
    pub expire_timeout: i32,
    pub progress: Option<u8>,
    pub stack_tag: Option<String>,
    /// A sound a rule asked for, before the store resolves it against the
    /// settings' own.
    pub sound: Option<String>,
    /// A rule that silences this notification, whatever the settings say.
    pub mute: bool,
    pub actions: Vec<Action>,
}

impl Default for NotificationRequest {
    fn default() -> Self {
        Self {
            replaces_id: 0,
            app_name: String::new(),
            app_icon: String::new(),
            summary: String::new(),
            body: String::new(),
            desktop_entry: None,
            image_path: None,
            image_data: None,
            category: None,
            urgency: 1,
            transient: false,
            resident: false,
            timestamp_us: 0,
            expire_timeout: -1,
            progress: None,
            stack_tag: None,
            sound: None,
            mute: false,
            actions: Vec::new(),
        }
    }
}

impl Notification {
    /// The stored notification a request asks for.  `default_timeout` is what
    /// the daemon answers when the client sends `-1` ("you decide"), which is
    /// the one value a settings file may choose.
    pub fn from_request(request: NotificationRequest, default_timeout: i32) -> Self {
        let expire_timeout = if request.expire_timeout < 0 {
            if request.urgency >= 2 {
                0
            } else {
                default_timeout
            }
        } else {
            request.expire_timeout
        };

        Self {
            id: 0,
            app_name: request.app_name,
            // The store decides whether this notification sounds; a request
            // only carries what a rule asked for.
            sound: None,
            repeats: 1,
            app_icon: request.app_icon,
            summary: request.summary,
            body: request.body,
            desktop_entry: request.desktop_entry,
            image_path: request.image_path,
            image_data: request.image_data,
            category: request.category,
            urgency: request.urgency,
            transient: request.transient,
            resident: request.resident,
            read: false,
            timestamp_us: request.timestamp_us,
            expire_timeout,
            progress: request.progress,
            stack_tag: request.stack_tag,
            actions: request.actions,
        }
    }
}

/// The oldest-first notification store.  It has no bus and no clock of its own;
/// a request carries its timestamp, and replacing an id preserves that id.
#[derive(Debug)]
pub struct NotificationStore {
    notifications: Vec<Notification>,
    next_id: u32,
    default_timeout: i32,
    max_history: usize,
    /// The settings file's rules, applied to every request before it is stored.
    rules: Vec<crate::rules::Rule>,
    /// The sound every notification plays unless a rule says otherwise.
    sound: Option<PathBuf>,
    /// How long two identical notifications are one notification.  Zero turns
    /// the coalescing off.
    coalesce_ms: u64,
}

/// What `Notify` did.  A client is always answered with an id, even when a rule
/// dropped the notification: the id simply names nothing afterwards, which is
/// the same answer a client gets for a notification that already expired.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Posted {
    pub id: u32,
    pub stored: bool,
    pub transient: bool,
}

impl Default for NotificationStore {
    fn default() -> Self {
        Self {
            notifications: Vec::new(),
            next_id: 0,
            default_timeout: DEFAULT_TIMEOUT_MS,
            max_history: DEFAULT_MAX_HISTORY,
            rules: Vec::new(),
            sound: None,
            coalesce_ms: DEFAULT_COALESCE_MS,
        }
    }
}

impl NotificationStore {
    pub fn new() -> Self {
        Self::default()
    }

    /// How long a toast lives when a request asks the daemon to decide.  Zero
    /// means "until it is dismissed".
    pub fn set_default_timeout(&mut self, timeout_ms: i32) {
        self.default_timeout = timeout_ms.max(0);
    }

    pub fn max_history(&self) -> usize {
        self.max_history
    }

    /// The rules every request is asked about before it is stored.
    pub fn rules(&self) -> &[crate::rules::Rule] {
        &self.rules
    }

    pub fn set_rules(&mut self, rules: Vec<crate::rules::Rule>) {
        self.rules = rules;
    }

    /// The sound a notification plays when no rule chose one.
    pub fn set_sound(&mut self, sound: Option<PathBuf>) {
        self.sound = sound;
    }

    /// How long a repeat of the same text folds into the notification already
    /// there.  Zero is "never fold".
    pub fn set_coalesce_window(&mut self, milliseconds: u64) {
        self.coalesce_ms = milliseconds;
    }

    /// Bound the store and answer how many oldest notifications were dropped.
    /// A limit below one would be a store that cannot answer anything, so the
    /// smallest limit is one, and an absurd one is clamped rather than trusted.
    pub fn set_max_history(&mut self, max: usize) -> usize {
        self.max_history = max.clamp(1, MAX_HISTORY_LIMIT);

        self.trim()
    }

    pub fn next_id(&self) -> u32 {
        self.next_id
    }

    /// Replace the store with a history read from disk.  The next id moves past
    /// every restored id, so a client cannot replace a notification by guessing
    /// an id the daemon has already handed out.
    pub fn restore(&mut self, notifications: Vec<Notification>, next_id: u32) {
        let highest = notifications
            .iter()
            .map(|notification| notification.id)
            .max()
            .unwrap_or(0);

        // A history file is an untrusted input: transient notices are not
        // history, even if an older or hand-edited file contains one.
        self.notifications = notifications
            .into_iter()
            .filter(|notification| !notification.transient)
            .collect();
        self.next_id = next_id.max(highest);

        self.trim();
    }

    fn trim(&mut self) -> usize {
        let mut excess = self
            .notifications
            .iter()
            .filter(|notification| !notification.transient)
            .count()
            .saturating_sub(self.max_history);

        if excess == 0 {
            return 0;
        }

        let mut removed = 0;

        self.notifications.retain(|notification| {
            if excess > 0 && !notification.transient {
                excess -= 1;
                removed += 1;

                false
            } else {
                true
            }
        });

        removed
    }

    pub fn len(&self) -> usize {
        self.notifications.len()
    }

    pub fn is_empty(&self) -> bool {
        self.notifications.is_empty()
    }

    pub fn snapshot(&self) -> &[Notification] {
        &self.notifications
    }

    pub fn get(&self, id: u32) -> Option<&Notification> {
        self.notifications
            .iter()
            .find(|notification| notification.id == id)
    }

    /// Add or replace a notification.  A non-zero `replaces_id` that names a
    /// stored notification updates it in place, keeping the existing id; a
    /// missing id creates a new notification.  This is the C `Notify` rule.
    ///
    /// Two things can take a notification out of the store before it lands in
    /// it: a rule that ignores it, and the client's own `stack_tag`, which
    /// replaces the notice that carried the same tag instead of stacking on
    /// it.
    pub fn notify(&mut self, request: NotificationRequest) -> Posted {
        let mut request = request;
        let ignored = crate::rules::apply(&self.rules, &mut request);
        let transient = request.transient;

        if ignored {
            self.next_id = self.next_id.wrapping_add(1).max(1);

            return Posted {
                id: self.next_id,
                stored: false,
                transient,
            };
        }

        let replaces = if request.replaces_id != 0 {
            request.replaces_id
        } else {
            request
                .stack_tag
                .as_deref()
                .and_then(|tag| {
                    self.notifications
                        .iter()
                        .find(|notification| {
                            notification.app_name == request.app_name
                                && notification.stack_tag.as_deref() == Some(tag)
                        })
                        .map(|notification| notification.id)
                })
                .unwrap_or(0)
        };

        // What this notification sounds like is decided here and stored with
        // it: a rule's sound wins, a rule's mute silences it, and otherwise the
        // settings' own sound applies to everything but low urgency -- which is
        // the urgency a client sends when it does not want to interrupt.
        let sound = if request.mute {
            None
        } else if let Some(sound) = request.sound.as_deref() {
            Some(PathBuf::from(sound))
        } else if request.urgency > 0 {
            self.sound.clone()
        } else {
            None
        };

        let incoming = Notification {
            sound,
            ..Notification::from_request(request, self.default_timeout)
        };

        if replaces != 0
            && let Some(index) = self
                .notifications
                .iter()
                .position(|notification| notification.id == replaces)
        {
            let id = self.notifications[index].id;

            self.notifications[index] = Notification { id, ..incoming };
            self.trim();

            return Posted {
                id,
                stored: true,
                transient,
            };
        }

        // A burst of the same words is one notification with a count: the same
        // application, text and urgency, inside the coalescing window.  The
        // record keeps its id, so the card and the toast are refreshed rather
        // than multiplied.
        if self.coalesce_ms > 0
            && let Some(index) = self.notifications.iter().rposition(|notification| {
                !notification.transient
                    && notification.app_name == incoming.app_name
                    && notification.summary == incoming.summary
                    && notification.body == incoming.body
                    && notification.urgency == incoming.urgency
                    && incoming
                        .timestamp_us
                        .saturating_sub(notification.timestamp_us)
                        <= (self.coalesce_ms as i64).saturating_mul(1_000)
            })
        {
            let id = self.notifications[index].id;
            let repeats = self.notifications[index].repeats.saturating_add(1);

            self.notifications[index] = Notification {
                id,
                repeats,
                ..incoming
            };
            self.trim();

            return Posted {
                id,
                stored: true,
                transient,
            };
        }

        self.next_id = self.next_id.wrapping_add(1).max(1);

        let id = self.next_id;
        let notification = Notification { id, ..incoming };

        self.notifications.push(notification);
        self.trim();

        Posted {
            id,
            stored: true,
            transient,
        }
    }

    pub fn remove(&mut self, id: u32) -> Option<Notification> {
        let index = self
            .notifications
            .iter()
            .position(|notification| notification.id == id)?;

        Some(self.notifications.remove(index))
    }

    /// Take everything out at once.  The caller emits one closed signal per
    /// returned notification; this keeps the store free of bus knowledge.
    pub fn take_all(&mut self) -> Vec<Notification> {
        std::mem::take(&mut self.notifications)
    }

    /// Mark one notification read.  Answer whether this changed anything, so a
    /// centre does not repaint for a card that was already read.
    pub fn mark_read(&mut self, id: u32) -> bool {
        match self
            .notifications
            .iter_mut()
            .find(|notification| notification.id == id)
        {
            Some(notification) if !notification.read => {
                notification.read = true;

                true
            }
            _ => false,
        }
    }

    /// Mark the whole history read and answer how many cards changed.
    pub fn mark_all_read(&mut self) -> usize {
        let mut changed = 0;

        for notification in &mut self.notifications {
            if !notification.read {
                notification.read = true;
                changed += 1;
            }
        }

        changed
    }

    pub fn unread_count(&self) -> usize {
        self.notifications
            .iter()
            .filter(|notification| !notification.transient && !notification.read)
            .count()
    }

    /// The persistent snapshot and the next id, as the history file writes
    /// them.  Transient notices are meant for the corner only: they are never
    /// written, never counted against =max-history=, and never restored.
    pub fn history(&self) -> (Vec<Notification>, u32) {
        let notifications = self
            .notifications
            .iter()
            .filter(|notification| !notification.transient)
            .cloned()
            .collect();

        (notifications, self.next_id)
    }
}

/// The profile the bar and the centre use.  It owns the D-Bus name but not the
/// notification rendering: the service is fully useful without a toast stack.
#[derive(Clone)]
pub struct NotificationService {
    inner: Rc<RefCell<ServiceState>>,
}

/// A live change listener.  The service keeps the callback; dropping this guard
/// removes it, so a rebuilt bar does not leave a callback behind.  A module
/// keeps the guard in its root's `destroy` handler.
pub struct NotificationSubscription {
    inner: Weak<RefCell<ServiceState>>,
    id: u64,
}

impl Drop for NotificationSubscription {
    fn drop(&mut self) {
        if let Some(inner) = self.inner.upgrade() {
            inner
                .borrow_mut()
                .listeners
                .retain(|(id, _)| *id != self.id);
        }
    }
}

/// A store event, mirroring the C service's `changed`, `posted` and `closed`
/// signals.  The centre needs the posted event to tell a replacement from a
/// fresh notification even though both keep the same id.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotificationEvent {
    Changed,
    Posted(u32),
    Closed(u32),
}

/// A live event listener.  Dropping the guard removes the callback.
pub struct NotificationEventSubscription {
    inner: Weak<RefCell<ServiceState>>,
    id: u64,
}

impl Drop for NotificationEventSubscription {
    fn drop(&mut self) {
        if let Some(inner) = self.inner.upgrade() {
            inner
                .borrow_mut()
                .event_listeners
                .retain(|(id, _)| *id != self.id);
        }
    }
}

type EventListener = dyn Fn(NotificationEvent);

struct ServiceState {
    store: NotificationStore,
    dnd: bool,
    next_listener_id: u64,
    listeners: Vec<(u64, Rc<dyn Fn()>)>,
    next_event_listener_id: u64,
    event_listeners: Vec<(u64, Rc<EventListener>)>,
    connection: Option<gio::DBusConnection>,
    registration: Option<gio::RegistrationId>,
    control: Option<gio::RegistrationId>,
    owner: Option<gio::OwnerId>,
    owner_acquired: bool,
}

impl NotificationService {
    pub fn new() -> Self {
        let inner = Rc::new(RefCell::new(ServiceState {
            store: NotificationStore::new(),
            dnd: false,
            next_listener_id: 0,
            listeners: Vec::new(),
            next_event_listener_id: 0,
            event_listeners: Vec::new(),
            connection: None,
            registration: None,
            control: None,
            owner: None,
            owner_acquired: false,
        }));

        Self { inner }
    }

    /// The service in this shell, if `ui` installed one.
    pub fn current() -> Option<Self> {
        CURRENT.with(|current| current.borrow().clone())
    }

    /// Install or remove the process's service handle.  Called by the shell's
    /// startup and teardown, not by a module.
    pub fn install(service: Option<Self>) {
        CURRENT.with(|current| *current.borrow_mut() = service);
    }

    /// Ask for `org.freedesktop.Notifications`.  The store remains usable when
    /// another daemon owns the name; only the protocol signals are then
    /// unavailable, exactly as the C service's `name-lost` case.
    pub fn start(&self) {
        if self.inner.borrow().owner.is_some() {
            return;
        }

        let weak = Rc::downgrade(&self.inner);
        let owner = gio::bus_own_name(
            gio::BusType::Session,
            BUS_NAME,
            gio::BusNameOwnerFlags::NONE,
            move |connection, _name| {
                let Some(inner) = weak.upgrade() else {
                    return;
                };

                export_interface(&inner, connection);
            },
            {
                let weak = Rc::downgrade(&self.inner);

                move |_connection, name| {
                    if let Some(inner) = weak.upgrade() {
                        inner.borrow_mut().owner_acquired = true;
                        log_info(&format!("{name} is ours: this is the notification daemon"));
                    }
                }
            },
            {
                let weak = Rc::downgrade(&self.inner);

                move |_connection, name| {
                    if let Some(inner) = weak.upgrade() {
                        inner.borrow_mut().owner_acquired = false;
                        log_warn(&format!(
                            "{name} is owned by another daemon: gna keeps its store"
                        ));
                    }
                }
            },
        );

        self.inner.borrow_mut().owner = Some(owner);
    }

    pub fn shutdown(&self) {
        let (owner, connection, registration, control) = {
            let mut state = self.inner.borrow_mut();

            state.owner_acquired = false;
            (
                state.owner.take(),
                state.connection.take(),
                state.registration.take(),
                state.control.take(),
            )
        };

        if let Some(connection) = connection {
            for (registration, what) in [(registration, "notification"), (control, "control")] {
                let Some(registration) = registration else {
                    continue;
                };

                if let Err(error) = connection.unregister_object(registration) {
                    log_warn(&format!("could not unregister the {what} object: {error}"));
                }
            }
        }

        if let Some(owner) = owner {
            gio::bus_unown_name(owner);
        }
    }

    pub fn is_owner(&self) -> bool {
        self.inner.borrow().owner_acquired
    }

    pub fn count(&self) -> usize {
        self.inner.borrow().store.len()
    }

    /// Set how long a toast lives when a client leaves the decision to the
    /// daemon.  A negative value would mean "you decide" again, so it is read
    /// as zero: the toast stays until it is dismissed.
    pub fn set_default_timeout(&self, timeout_ms: i64) {
        let timeout = timeout_ms.clamp(0, i64::from(i32::MAX)) as i32;

        self.inner.borrow_mut().store.set_default_timeout(timeout);
    }

    pub fn snapshot(&self) -> Vec<Notification> {
        self.inner.borrow().store.snapshot().to_vec()
    }

    /// One notification, by id.
    pub fn notification(&self, id: u32) -> Option<Notification> {
        self.inner.borrow().store.get(id).cloned()
    }

    pub fn unread_count(&self) -> usize {
        self.inner.borrow().store.unread_count()
    }

    pub fn mark_read(&self, id: u32) -> bool {
        let changed = self.inner.borrow_mut().store.mark_read(id);

        if changed {
            self.changed();
        }

        changed
    }

    /// Mark the history read and answer how many cards changed.  The centre
    /// runs this when it closes: what was looked at is no longer new.
    pub fn mark_all_read(&self) -> usize {
        let changed = self.inner.borrow_mut().store.mark_all_read();

        if changed > 0 {
            self.changed();
        }

        changed
    }

    /// Bound the store.  A settings reload can shrink the history, and the
    /// centre then redraws without the oldest cards.
    pub fn set_max_history(&self, max: usize) {
        let dropped = self.inner.borrow_mut().store.set_max_history(max);

        if dropped > 0 {
            self.changed();
        }
    }

    /// Put the settings file's rules behind the service.  They are asked about
    /// every request from the moment they arrive; nothing already stored is
    /// re-examined, because a rule is not a reason to forget a notification.
    pub fn set_rules(&self, rules: Vec<crate::rules::Rule>) {
        let changed = {
            let mut state = self.inner.borrow_mut();

            if state.store.rules() == rules.as_slice() {
                false
            } else {
                state.store.set_rules(rules);

                true
            }
        };

        if changed {
            self.changed();
        }
    }

    /// The sound a notification plays when no rule chose one, and the window
    /// in which identical text coalesces.
    pub fn set_sound(&self, sound: Option<PathBuf>) {
        self.inner.borrow_mut().store.set_sound(sound);
    }

    pub fn set_coalesce_window(&self, milliseconds: u64) {
        self.inner
            .borrow_mut()
            .store
            .set_coalesce_window(milliseconds);
    }

    /// The connection the D-Bus name lives on, once it is ours.
    pub fn connection(&self) -> Option<gio::DBusConnection> {
        self.inner.borrow().connection.clone()
    }

    /// Put the newest stored notification back in the corner.  A daemon whose
    /// history never left the store cannot "restore" a dismissed record the way
    /// `makoctl restore` does, so this is the useful half of that command: show
    /// the newest notice again as a toast.  Answer the id, or zero when there is
    /// nothing to show or do-not-disturb is on.
    pub fn restore_last(&self) -> u32 {
        let newest = self
            .inner
            .borrow()
            .store
            .snapshot()
            .iter()
            .filter(|notification| !notification.transient)
            .max_by_key(|notification| (notification.timestamp_us, notification.id))
            .map(|notification| notification.id);

        let Some(id) = newest else {
            return 0;
        };

        if self.has_dnd() {
            return 0;
        }

        self.publish_event(NotificationEvent::Posted(id));

        id
    }

    /// Put a history read from disk behind the service.  This is not a burst of
    /// notifications: no toast is posted and no signal is emitted, because no
    /// client is waiting for these answers.
    pub fn restore_history(&self, notifications: Vec<Notification>, next_id: u32) {
        self.inner
            .borrow_mut()
            .store
            .restore(notifications, next_id);

        self.changed();
    }

    /// The persistent snapshot and next id the history file is written from.
    pub fn export_history(&self) -> (Vec<Notification>, u32) {
        self.inner.borrow().store.history()
    }

    pub fn has_dnd(&self) -> bool {
        self.inner.borrow().dnd
    }

    pub fn set_dnd(&self, dnd: bool) {
        let changed = {
            let mut state = self.inner.borrow_mut();

            if state.dnd == dnd {
                false
            } else {
                state.dnd = dnd;

                true
            }
        };

        if changed {
            self.changed();
        }
    }

    /// Store a notification and notify the bar.  DND suppresses interrupts,
    /// not storage: the count and the centre still receive it.  A transient
    /// notice is nothing but an interrupt, so a suppressed one is closed here
    /// instead of lingering in a store no surface can show.  A notification a
    /// rule ignored is answered with an id and stored nowhere.
    pub fn post(&self, request: NotificationRequest) -> u32 {
        let posted = self.inner.borrow_mut().store.notify(request);

        if !posted.stored {
            return posted.id;
        }

        let id = posted.id;

        if posted.transient && self.has_dnd() {
            let removed = self.inner.borrow_mut().store.remove(id).is_some();

            if removed {
                self.emit_closed(id, CLOSED_DISMISSED);
                self.changed();
            }

            return id;
        }

        self.changed();

        // DND suppresses the interrupt, not the stored history; the C service
        // emits `posted` only when the shell is free to show a toast.
        if !self.has_dnd() {
            self.publish_event(NotificationEvent::Posted(id));
        }

        id
    }

    pub fn close(&self, id: u32) -> bool {
        self.close_with_reason(id, CLOSED_DISMISSED)
    }

    pub fn expire(&self, id: u32) -> bool {
        self.close_with_reason(id, CLOSED_EXPIRED)
    }

    /// Close a batch of notifications — one application's group, say — with a
    /// single repaint and one closed signal per id.  A centre clearing a group
    /// must not rebuild itself once per card.
    pub fn close_many(&self, ids: &[u32]) -> usize {
        let removed: Vec<Notification> = {
            let mut state = self.inner.borrow_mut();

            ids.iter()
                .filter_map(|id| state.store.remove(*id))
                .collect()
        };

        if removed.is_empty() {
            return 0;
        }

        for notification in &removed {
            self.emit_closed(notification.id, CLOSED_DISMISSED);
            self.publish_event(NotificationEvent::Closed(notification.id));
        }

        self.changed();

        removed.len()
    }

    pub fn close_all(&self) {
        let notifications = {
            let mut state = self.inner.borrow_mut();

            state.store.take_all()
        };

        if notifications.is_empty() {
            return;
        }

        for notification in &notifications {
            self.emit_closed(notification.id, CLOSED_DISMISSED);
            self.publish_event(NotificationEvent::Closed(notification.id));
        }

        self.changed();
    }

    /// Invoke one of a notification's actions.  A `resident` notification keeps
    /// its record — that is what the hint promises — and only the toast that
    /// showed it goes away.  Answer whether the notification was removed.
    pub fn invoke(&self, id: u32, action: Option<&str>) -> bool {
        let resident = match self.inner.borrow().store.get(id) {
            Some(notification) => notification.resident,
            None => return false,
        };

        self.emit_action(id, action.unwrap_or("default"));

        if resident {
            return false;
        }

        self.close_with_reason(id, CLOSED_DISMISSED)
    }

    pub fn on_changed<F: Fn() + 'static>(&self, callback: F) -> NotificationSubscription {
        let mut state = self.inner.borrow_mut();

        state.next_listener_id = state.next_listener_id.wrapping_add(1).max(1);

        let id = state.next_listener_id;

        state.listeners.push((id, Rc::new(callback)));

        NotificationSubscription {
            inner: Rc::downgrade(&self.inner),
            id,
        }
    }

    pub fn on_event<F: Fn(NotificationEvent) + 'static>(
        &self,
        callback: F,
    ) -> NotificationEventSubscription {
        let mut state = self.inner.borrow_mut();

        state.next_event_listener_id = state.next_event_listener_id.wrapping_add(1).max(1);

        let id = state.next_event_listener_id;

        state.event_listeners.push((id, Rc::new(callback)));

        NotificationEventSubscription {
            inner: Rc::downgrade(&self.inner),
            id,
        }
    }

    fn close_with_reason(&self, id: u32, reason: u32) -> bool {
        let removed = self.inner.borrow_mut().store.remove(id);

        if removed.is_none() {
            return false;
        }

        self.emit_closed(id, reason);
        self.publish_event(NotificationEvent::Closed(id));
        self.changed();

        true
    }

    fn changed(&self) {
        let listeners = self.inner.borrow().listeners.clone();
        let event_listeners = self.inner.borrow().event_listeners.clone();

        for (_, listener) in listeners {
            listener();
        }

        for (_, listener) in event_listeners {
            listener(NotificationEvent::Changed);
        }
    }

    fn publish_event(&self, event: NotificationEvent) {
        let listeners = self.inner.borrow().event_listeners.clone();

        for (_, listener) in listeners {
            listener(event);
        }
    }

    fn emit_closed(&self, id: u32, reason: u32) {
        if let Some(connection) = self.inner.borrow().connection.clone() {
            let parameters = (id, reason).to_variant();

            if let Err(error) = connection.emit_signal(
                None,
                OBJECT_PATH,
                INTERFACE,
                "NotificationClosed",
                Some(&parameters),
            ) {
                log_warn(&format!("could not emit NotificationClosed: {error}"));
            }
        }
    }

    fn emit_action(&self, id: u32, action: &str) {
        if let Some(connection) = self.inner.borrow().connection.clone() {
            let parameters = (id, action).to_variant();

            if let Err(error) = connection.emit_signal(
                None,
                OBJECT_PATH,
                INTERFACE,
                "ActionInvoked",
                Some(&parameters),
            ) {
                log_warn(&format!("could not emit ActionInvoked: {error}"));
            }
        }
    }
}

impl Drop for ServiceState {
    fn drop(&mut self) {
        if let Some(connection) = self.connection.take() {
            if let Some(registration) = self.control.take() {
                let _ = connection.unregister_object(registration);
            }

            if let Some(registration) = self.registration.take() {
                let _ = connection.unregister_object(registration);
            }
        }

        if let Some(owner) = self.owner.take() {
            gio::bus_unown_name(owner);
        }
    }
}

fn export_interface(inner: &Rc<RefCell<ServiceState>>, connection: gio::DBusConnection) {
    let info = match gio::DBusNodeInfo::for_xml(INTERFACE_XML) {
        Ok(info) => info,
        Err(error) => {
            log_warn(&format!(
                "the notification interface did not parse: {error}"
            ));

            return;
        }
    };
    let Some(interface) = info.lookup_interface(INTERFACE) else {
        return;
    };
    let weak = Rc::downgrade(inner);
    let registration = connection
        .register_object(OBJECT_PATH, &interface)
        .method_call(
            move |_connection,
                  _sender,
                  _object_path,
                  _interface_name,
                  method_name,
                  parameters,
                  invocation| {
                let Some(inner) = weak.upgrade() else {
                    invocation
                        .return_error(gio::DBusError::Failed, "the notification service is gone");

                    return;
                };
                let service = NotificationService { inner };

                handle_method(&service, method_name, &parameters, invocation);
            },
        )
        .build();

    match registration {
        Ok(registration) => {
            let control = crate::control::export(
                &NotificationService {
                    inner: inner.clone(),
                },
                &connection,
            );
            let mut state = inner.borrow_mut();

            state.connection = Some(connection);
            state.registration = Some(registration);
            state.control = control;
        }
        Err(error) => {
            log_warn(&format!(
                "could not export the notification interface: {error}"
            ));
        }
    }
}

fn handle_method(
    service: &NotificationService,
    method: &str,
    parameters: &glib::Variant,
    invocation: gio::DBusMethodInvocation,
) {
    match method {
        "GetCapabilities" => {
            let value = (CAPABILITIES.to_vec(),).to_variant();

            invocation.return_value(Some(&value));
        }
        "GetServerInformation" => {
            let value = ("gna", "gna", env!("CARGO_PKG_VERSION"), "1.2").to_variant();

            invocation.return_value(Some(&value));
        }
        "CloseNotification" => {
            let Some((id,)) = parameters.get::<(u32,)>() else {
                invocation.return_error(gio::DBusError::InvalidArgs, "CloseNotification needs a u");

                return;
            };

            if !service.close_with_reason(id, CLOSED_CALL) {
                invocation.return_dbus_error(
                    "org.freedesktop.Notifications.Error.UnknownNotification",
                    "No notification with that ID",
                );

                return;
            }

            invocation.return_value(None);
        }
        "Notify" => match request_from(parameters) {
            Some(request) => {
                let id = service.post(request);
                let value = (id,).to_variant();

                invocation.return_value(Some(&value));
            }
            None => {
                invocation.return_error(
                    gio::DBusError::InvalidArgs,
                    "Notify parameters do not match the notification specification",
                );
            }
        },
        _ => {
            invocation.return_error(
                gio::DBusError::UnknownMethod,
                &format!("gna does not implement {method}"),
            );
        }
    }
}

fn request_from(parameters: &glib::Variant) -> Option<NotificationRequest> {
    let (app_name, replaces_id, app_icon, summary, body, actions, hints, expire_timeout) =
        parameters.get::<(
            String,
            u32,
            String,
            String,
            String,
            Vec<String>,
            HashMap<String, glib::Variant>,
            i32,
        )>()?;

    let mut request = NotificationRequest {
        replaces_id,
        app_name,
        app_icon,
        summary,
        body,
        timestamp_us: glib::real_time(),
        expire_timeout,
        ..NotificationRequest::default()
    };

    for pair in actions.as_chunks::<2>().0 {
        request.actions.push(Action {
            id: pair[0].clone(),
            label: pair[1].clone(),
        });
    }

    for (key, value) in hints {
        match key.as_str() {
            "desktop-entry" | "desktop_entry" => {
                request.desktop_entry = value.get::<String>();
            }
            "image-path" | "image_path" => {
                request.image_path = value.get::<String>();
            }
            "image-data" | "image_data" => {
                if let Some((
                    width,
                    height,
                    rowstride,
                    has_alpha,
                    bits_per_sample,
                    channels,
                    data,
                )) = value.get::<(i32, i32, i32, bool, i32, i32, Vec<u8>)>()
                {
                    let image = ImageData {
                        width,
                        height,
                        rowstride,
                        has_alpha,
                        channels,
                        data,
                    };

                    // Only the layout the hint promises is accepted; a
                    // sixteen-bit or mis-strided image is ignored rather than
                    // drawn as noise.
                    if bits_per_sample == 8 && image.is_valid() {
                        request.image_data = Some(image);
                    }
                }
            }
            "category" => {
                request.category = value.get::<String>();
            }
            "urgency" => {
                if let Some(urgency) = value.get::<u8>() {
                    request.urgency = urgency;
                } else if let Some(urgency) = value.get::<u32>() {
                    request.urgency = urgency.min(u32::from(u8::MAX)) as u8;
                }
            }
            "transient" => {
                if let Some(transient) = value.get::<bool>() {
                    request.transient = transient;
                }
            }
            "resident" => {
                if let Some(resident) = value.get::<bool>() {
                    request.resident = resident;
                }
            }
            // The `value` hint is what draws a client's own progress bar.  A
            // client that sends something outside 0–100 gets the nearest end of
            // the scale rather than a bar that cannot be drawn.
            "value" => {
                request.progress = progress_hint(&value);
            }
            // Dunst's stack tag and its freedesktop alias: a notification that
            // carries one replaces the previous notification with the same tag.
            "x-dunst-stack-tag" | "x-canonical-private-synchronous" | "synchronous" => {
                request.stack_tag = tag_hint(&value);
            }
            _ => {}
        }
    }

    Some(request)
}

/// The `value` hint as a percentage.  Clients send it as a byte, a word or a
/// signed integer depending on their language's bindings, so all three are read
/// and everything is brought onto the 0–100 scale a bar can draw.
fn progress_hint(value: &glib::Variant) -> Option<u8> {
    let number = value
        .get::<u32>()
        .map(i64::from)
        .or_else(|| value.get::<i32>().map(i64::from))
        .or_else(|| value.get::<u8>().map(i64::from))
        .or_else(|| value.get::<i64>())?;

    Some(number.clamp(0, 100) as u8)
}

/// The stack-tag hints as the text a client meant.  `x-canonical-private-synchronous`
/// is sent as a string by most clients and as a one-word integer by some.
fn tag_hint(value: &glib::Variant) -> Option<String> {
    if let Some(text) = value.get::<String>() {
        return (!text.is_empty()).then_some(text);
    }

    let number = value
        .get::<u32>()
        .or_else(|| value.get::<i32>().map(|number| number.max(0) as u32))?;

    Some(number.to_string())
}

fn log_info(message: &str) {
    eprintln!("gna-notifications: {message}");
}

fn log_warn(message: &str) {
    eprintln!("gna-notifications: {message}");
}

impl Default for NotificationService {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    /// The tests care about the id a notification got, not about whether a rule
    /// dropped it; `store_notify` keeps the old, shorter call.
    fn store_notify(store: &mut NotificationStore, request: NotificationRequest) -> u32 {
        store.notify(request).id
    }

    use super::*;

    fn request(app: &str, summary: &str, timestamp_us: i64) -> NotificationRequest {
        NotificationRequest {
            app_name: app.to_owned(),
            summary: summary.to_owned(),
            timestamp_us,
            ..NotificationRequest::default()
        }
    }

    fn notice(id: u32, app: &str, timestamp_us: i64) -> Notification {
        Notification {
            id,
            app_name: app.to_owned(),
            app_icon: String::new(),
            summary: format!("{app} says"),
            body: String::new(),
            desktop_entry: None,
            image_path: None,
            image_data: None,
            category: None,
            urgency: 1,
            transient: false,
            resident: false,
            read: false,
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
    fn a_new_notification_is_unread_until_the_centre_reads_it() {
        let mut store = NotificationStore::new();
        let id = store_notify(&mut store, request("Mail", "One unread message", 1));

        assert!(!store.get(id).expect("stored").read);
        assert_eq!(store.unread_count(), 1);
        assert!(store.mark_read(id));
        assert!(!store.mark_read(id), "a read card does not change twice");
        assert_eq!(store.unread_count(), 0);

        store_notify(&mut store, request("Mail", "Another", 2));
        assert_eq!(store.mark_all_read(), 1);
        assert_eq!(store.unread_count(), 0);
    }

    #[test]
    fn replacing_a_notification_makes_it_unread_again() {
        let mut store = NotificationStore::new();
        let id = store_notify(&mut store, request("Mail", "First", 1));

        store.mark_read(id);
        store_notify(
            &mut store,
            NotificationRequest {
                replaces_id: id,
                ..request("Mail", "Updated", 2)
            },
        );

        let stored = store.get(id).expect("still one notification");

        assert_eq!(stored.summary, "Updated");
        assert!(!stored.read, "new content is new again");
        assert_eq!(store.len(), 1);
    }

    #[test]
    fn the_history_limit_drops_the_oldest_notifications() {
        let mut store = NotificationStore::new();

        assert_eq!(store.set_max_history(2), 0);

        for (index, app) in ["A", "B", "C", "D"].into_iter().enumerate() {
            store_notify(&mut store, request(app, "hello", index as i64));
        }

        let apps: Vec<&str> = store
            .snapshot()
            .iter()
            .map(|notification| notification.app_name.as_str())
            .collect();

        assert_eq!(apps, ["C", "D"]);
        assert_eq!(store.set_max_history(0), 1, "the limit is at least one");
        assert_eq!(store.len(), 1);
        assert_eq!(store.max_history(), 1);
        assert_eq!(store.set_max_history(MAX_HISTORY_LIMIT + 500), 0);
        assert_eq!(store.max_history(), MAX_HISTORY_LIMIT);
    }

    #[test]
    fn transient_notices_stay_out_of_history_and_do_not_evict_it() {
        let mut store = NotificationStore::new();

        store.set_max_history(2);

        let transient = store_notify(
            &mut store,
            NotificationRequest {
                transient: true,
                ..request("Toast", "A corner only", 2)
            },
        );

        for (index, app) in ["A", "C", "D"].into_iter().enumerate() {
            store_notify(&mut store, request(app, "hello", 10 + index as i64));
        }

        let (history, next_id) = store.history();
        let apps: Vec<&str> = history
            .iter()
            .map(|notification| notification.app_name.as_str())
            .collect();

        assert_eq!(
            apps,
            ["C", "D"],
            "the transient did not take a history slot"
        );
        assert!(
            store.get(transient).is_some(),
            "the transient is still available to its toast"
        );
        assert_eq!(next_id, 4, "history keeps moving past transient ids");
    }

    #[test]
    fn restoring_ignores_transient_records_but_keeps_their_ids_taken() {
        let mut transient = notice(9, "Toast", 1);

        transient.transient = true;

        let mut store = NotificationStore::new();

        store.restore(vec![notice(3, "Mail", 2), transient], 3);

        assert_eq!(store.len(), 1);
        assert_eq!(store.snapshot()[0].app_name, "Mail");
        assert_eq!(store.next_id(), 9);
    }

    #[test]
    fn restoring_a_history_moves_the_next_id_past_every_restored_id() {
        let mut store = NotificationStore::new();

        store.restore(vec![notice(5, "Old", 1), notice(9, "Older", 2)], 3);

        assert_eq!(store.len(), 2);
        assert_eq!(store.next_id(), 9);

        let id = store_notify(&mut store, request("New", "hello", 3));

        assert_eq!(
            id, 10,
            "an id handed out before the restart is never reused"
        );
    }

    #[test]
    fn a_critical_notification_that_asks_the_daemon_waits() {
        let urgent = Notification::from_request(
            NotificationRequest {
                urgency: 2,
                expire_timeout: -1,
                ..request("Battery", "Plug in", 0)
            },
            5_000,
        );
        let ordinary = Notification::from_request(request("Mail", "hello", 0), 5_000);
        let explicit = Notification::from_request(
            NotificationRequest {
                expire_timeout: 1_234,
                ..request("Mail", "hello", 0)
            },
            5_000,
        );

        assert_eq!(urgent.expire_timeout, 0);
        assert_eq!(ordinary.expire_timeout, 5_000);
        assert_eq!(explicit.expire_timeout, 1_234);
    }

    #[test]
    fn inline_image_data_becomes_rgba() {
        let image = ImageData {
            width: 2,
            height: 1,
            rowstride: 8,
            has_alpha: true,
            channels: 4,
            data: vec![0x80, 0xff, 0x00, 0x40, 0xff, 0x00, 0xff, 0x00],
        };

        let (rgba, stride) = image.rgba().expect("a valid image decodes");

        assert_eq!(stride, 8);
        assert_eq!(rgba, [0xff, 0x00, 0x40, 0x80, 0x00, 0xff, 0x00, 0xff]);
    }

    #[test]
    fn an_impossible_inline_image_is_rejected() {
        let short = ImageData {
            width: 2,
            height: 1,
            rowstride: 4,
            has_alpha: true,
            channels: 4,
            data: vec![0; 8],
        };
        let huge = ImageData {
            width: ImageData::MAX_EDGE + 1,
            height: 1,
            rowstride: 8,
            has_alpha: true,
            channels: 4,
            data: vec![0; 8],
        };

        assert!(!short.is_valid());
        assert!(short.rgba().is_none());
        assert!(!huge.is_valid());
    }

    #[test]
    fn the_image_data_hint_is_read_from_dbus() {
        let image = (2i32, 1i32, 8i32, true, 8i32, 4i32, vec![0u8; 8]).to_variant();
        let hints = HashMap::from([("image-data".to_owned(), image)]);
        let parameters = (
            "Mail".to_owned(),
            0u32,
            "mail-client".to_owned(),
            "One message".to_owned(),
            "From a friend".to_owned(),
            vec!["default".to_owned(), "Open".to_owned()],
            hints,
            -1i32,
        )
            .to_variant();

        let request = request_from(&parameters).expect("the parameters match the protocol");

        assert_eq!(request.image_data.expect("the image is kept").width, 2);
        assert_eq!(
            request.actions,
            [Action {
                id: "default".to_owned(),
                label: "Open".to_owned(),
            }]
        );
    }

    #[test]
    fn clients_are_told_that_inline_images_render() {
        assert!(CAPABILITIES.contains(&"body-images"));
        assert!(CAPABILITIES.contains(&"persistence"));
    }

    fn parameters(hints: HashMap<String, glib::Variant>) -> glib::Variant {
        (
            "Build".to_owned(),
            0u32,
            String::new(),
            "Deploy finished".to_owned(),
            "All six distributions passed.".to_owned(),
            Vec::<String>::new(),
            hints,
            5_000i32,
        )
            .to_variant()
    }

    #[test]
    fn the_value_resident_and_stack_tag_hints_are_read() {
        let hints = HashMap::from([
            ("value".to_owned(), 42u32.to_variant()),
            ("resident".to_owned(), true.to_variant()),
            (
                "x-dunst-stack-tag".to_owned(),
                "volume".to_owned().to_variant(),
            ),
        ]);
        let request = request_from(&parameters(hints)).expect("the parameters match the protocol");

        assert_eq!(request.progress, Some(42));
        assert!(request.resident);
        assert_eq!(request.stack_tag.as_deref(), Some("volume"));

        // The freedesktop alias is read the same way, an out-of-range value is
        // clamped, and a tag a client sends as a number still names a tag.
        let request = request_from(&parameters(HashMap::from([
            ("value".to_owned(), 250i64.to_variant()),
            (
                "x-canonical-private-synchronous".to_owned(),
                7i32.to_variant(),
            ),
        ])))
        .expect("the parameters match the protocol");

        assert_eq!(request.progress, Some(100));
        assert_eq!(request.stack_tag.as_deref(), Some("7"));
    }

    #[test]
    fn an_ignoring_rule_answers_with_an_id_but_stores_nothing() {
        let mut store = NotificationStore::new();

        store.set_rules(vec![crate::rules::Rule {
            app_name: Some(crate::rules::Pattern::new("spam*")),
            ignore: true,
            ..crate::rules::Rule::default()
        }]);

        let posted = store.notify(request("Spammer", "buy something", 1));

        assert!(!posted.stored);
        assert!(posted.id > 0);
        assert!(store.get(posted.id).is_none());

        let posted = store.notify(request("Mail", "a real one", 2));

        assert!(posted.stored);
        assert!(store.get(posted.id).is_some());
    }

    #[test]
    fn a_rule_can_rewrite_the_timeout_and_the_urgency() {
        let mut store = NotificationStore::new();

        store.set_rules(vec![crate::rules::Rule {
            match_urgency: Some(1),
            timeout: Some(1_500),
            set_urgency: Some(2),
            ..crate::rules::Rule::default()
        }]);

        let posted = store.notify(request("Build", "failed", 1));
        let stored = store.get(posted.id).expect("stored");

        assert_eq!(stored.expire_timeout, 1_500);
        assert_eq!(stored.urgency, 2);
    }

    #[test]
    fn a_stack_tag_replaces_the_previous_notice_with_the_same_tag() {
        let mut store = NotificationStore::new();
        let tagged = |summary: &str, timestamp| NotificationRequest {
            stack_tag: Some("volume".to_owned()),
            ..request("Volume", summary, timestamp)
        };
        let first = store.notify(tagged("level 1", 1));

        assert!(first.stored);

        let second = store.notify(tagged("level 2", 2));

        assert_eq!(
            second.id, first.id,
            "the tagged notice replaces the old one"
        );
        assert_eq!(store.len(), 1);
        assert_eq!(store.get(second.id).expect("stored").summary, "level 2");

        // Another application's tag is its own notice.
        let other = store.notify(NotificationRequest {
            stack_tag: Some("volume".to_owned()),
            ..request("Mixer", "muted", 3)
        });

        assert_ne!(other.id, first.id);
        assert_eq!(store.len(), 2);
    }

    #[test]
    fn a_resident_notification_is_kept_when_an_action_runs() {
        let service = NotificationService::new();
        let id = service.post(NotificationRequest {
            resident: true,
            ..request("Mail", "reply?", 1)
        });

        assert!(service.notification(id).expect("stored").resident);
        assert!(!service.invoke(id, Some("default")));
        assert!(service.notification(id).is_some());

        let id = service.post(request("Mail", "ordinary", 2));

        assert!(service.invoke(id, Some("default")));
        assert!(service.notification(id).is_none());
    }

    #[test]
    fn a_burst_of_the_same_text_is_one_notification_with_a_count() {
        let mut store = NotificationStore::new();
        let mut first = 0;

        // Five identical notifications in one second: one record, five repeats,
        // and the id the client got first is the id that stays.  Timestamps are
        // microseconds, so 200 ms is 200_000.
        for index in 0..5 {
            let posted = store.notify(request(
                "Chat",
                "hello world",
                1_000_000_000 + index * 200_000,
            ));

            if index == 0 {
                first = posted.id;
            }

            assert_eq!(posted.id, first);
        }

        assert_eq!(store.len(), 1);

        let notification = store.get(first).expect("one record");

        assert_eq!(notification.repeats, 5);
        assert_eq!(notification.timestamp_us, 1_000_800_000);
    }

    #[test]
    fn different_text_or_a_later_hello_is_its_own_notification() {
        let mut store = NotificationStore::new();

        store.set_coalesce_window(1_000);
        store.notify(request("Chat", "hello", 1_000_000_000));
        store.notify(request("Chat", "hello", 1_000_500_000));
        // Same words, different application.
        store.notify(request("Mail", "hello", 1_000_600_000));
        // Same words, five seconds after the last one: outside the window.
        store.notify(request("Chat", "hello", 1_005_000_000));

        assert_eq!(store.len(), 3);
    }

    #[test]
    fn coalescing_can_be_turned_off() {
        let mut store = NotificationStore::new();

        store.set_coalesce_window(0);
        store.notify(request("Chat", "hello", 1_000_000_000));
        store.notify(request("Chat", "hello", 1_000_000_001));

        assert_eq!(store.len(), 2);
    }

    #[test]
    fn a_transient_burst_does_not_coalesce_into_a_card() {
        let mut store = NotificationStore::new();
        let transient = |timestamp| NotificationRequest {
            transient: true,
            ..request("Chat", "hello", timestamp)
        };

        store.notify(transient(1_000_000_000));
        store.notify(transient(1_000_000_001));

        assert_eq!(store.len(), 2);
    }

    #[test]
    fn the_settings_sound_is_stored_with_the_notification() {
        let mut store = NotificationStore::new();

        store.set_sound(Some(std::path::PathBuf::from("/sounds/chime.wav")));

        let posted = store.notify(request("Mail", "new message", 1));
        let notification = store.get(posted.id).expect("stored");

        assert_eq!(
            notification.sound.as_deref(),
            Some(std::path::Path::new("/sounds/chime.wav"))
        );

        // Low urgency is the one a client uses when it does not want to
        // interrupt, so it does not sound.
        let posted = store.notify(NotificationRequest {
            urgency: 0,
            ..request("Mail", "quietly", 2)
        });

        assert_eq!(store.get(posted.id).expect("stored").sound, None);
    }

    #[test]
    fn a_rule_sound_wins_and_a_mute_silences() {
        let mut store = NotificationStore::new();

        store.set_sound(Some(std::path::PathBuf::from("/sounds/chime.wav")));
        store.set_rules(vec![
            crate::rules::Rule {
                app_name: Some(crate::rules::Pattern::new("mail")),
                sound: Some("/sounds/bell.wav".to_owned()),
                ..crate::rules::Rule::default()
            },
            crate::rules::Rule {
                app_name: Some(crate::rules::Pattern::new("chat")),
                mute: true,
                ..crate::rules::Rule::default()
            },
            crate::rules::Rule {
                app_name: Some(crate::rules::Pattern::new("quiet")),
                sound: Some("/sounds/pop.wav".to_owned()),
                ..crate::rules::Rule::default()
            },
        ]);

        let mail = store.notify(request("Mail", "hello", 1));
        assert_eq!(
            store.get(mail.id).expect("stored").sound.as_deref(),
            Some(std::path::Path::new("/sounds/bell.wav"))
        );

        let chat = store.notify(request("Chat", "hello", 2));
        assert_eq!(store.get(chat.id).expect("stored").sound, None);

        // A rule's sound beats the low-urgency silence: the rule is the more
        // specific decision.
        let quiet = store.notify(NotificationRequest {
            urgency: 0,
            ..request("Quiet", "low, but with a sound", 3)
        });
        assert_eq!(
            store.get(quiet.id).expect("stored").sound.as_deref(),
            Some(std::path::Path::new("/sounds/pop.wav"))
        );
    }

    #[test]
    fn an_ignored_notification_posts_no_event() {
        let service = NotificationService::new();

        service.set_rules(vec![crate::rules::Rule {
            app_name: Some(crate::rules::Pattern::new("spam*")),
            ignore: true,
            ..crate::rules::Rule::default()
        }]);

        let events = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let seen = events.clone();

        let _subscription = service.on_event(move |event| seen.borrow_mut().push(event));

        let id = service.post(request("Spammer", "buy", 1));

        assert!(service.notification(id).is_none());
        assert!(events.borrow().is_empty(), "a dropped notice is no event");
    }

    #[test]
    fn the_icon_precedence_prefers_the_picture_the_client_sent() {
        let mut notification = notice(1, "Mail", 0);

        notification.desktop_entry = Some("org.example.Mail".to_owned());
        assert_eq!(notification.icon(), "org.example.Mail");

        notification.app_icon = "mail-unread".to_owned();
        assert_eq!(notification.icon(), "mail-unread");

        notification.image_path = Some("/tmp/mail.png".to_owned());
        assert_eq!(notification.icon(), "/tmp/mail.png");

        notification.image_data = Some(ImageData {
            width: 1,
            height: 1,
            rowstride: 4,
            has_alpha: true,
            channels: 4,
            data: vec![0, 0, 0, 0],
        });
        assert!(notification.inline_image().is_some());
        assert_eq!(notification.icon(), "/tmp/mail.png");
    }
}
