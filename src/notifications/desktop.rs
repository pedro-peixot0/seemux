//! Transient, auto-dismissing Linux desktop notifications via `org.freedesktop.Notifications`.
//!
//! Uses `gtk4::gio::DBusProxy` directly (zero extra crate dependencies) with:
//! - `transient = true` hint so Ubuntu/GNOME Shell, Cinnamon, KDE, and tiling daemons
//!   display a temporary banner without stacking entries in the notification center.
//! - `replaces_id` per session so repeated notifications from the same tab update in place.
//! - Automatic `CloseNotification(id)` safety net after `AUTO_WITHDRAW_MS` and immediately
//!   when the user switches to or focuses the session.
//! - Click-to-focus (`ActionInvoked`) bringing `seemux` directly to the notifying session.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::time::Duration;

use gtk4::gio;
use gtk4::glib;
use gtk4::prelude::*;

const NOTIFY_BUS_NAME: &str = "org.freedesktop.Notifications";
const NOTIFY_OBJECT_PATH: &str = "/org/freedesktop/Notifications";
const NOTIFY_INTERFACE: &str = "org.freedesktop.Notifications";

/// Banner display timeout requested from the desktop notification daemon (ms).
const EXPIRE_TIMEOUT_MS: i32 = 4500;
/// Explicit `CloseNotification` fallback after this delay so nothing lingers in tray history.
const AUTO_WITHDRAW_MS: u64 = 5200;
/// Maximum character length for notification body text.
const MAX_BODY_CHARS: usize = 200;

struct NotifierState {
    proxy: Option<gio::DBusProxy>,
    connecting: bool,
    /// `session_id -> active desktop notification ID` (for `replaces_id` & dismissal).
    active_ids: HashMap<String, u32>,
    /// Reverse index `notification_id -> session_id` (for `ActionInvoked` click routing).
    id_to_session: HashMap<u32, String>,
    /// Queued notifications that arrived while the initial async D-Bus proxy was connecting.
    pending: Vec<(String, String, String)>,
    #[allow(clippy::type_complexity)]
    on_activate: Rc<dyn Fn(&str)>,
}

/// Manages transient desktop notifications for a single `seemux` window.
#[derive(Clone)]
pub struct DesktopNotifier {
    state: Rc<RefCell<NotifierState>>,
}

impl DesktopNotifier {
    /// Create a notifier that calls `on_activate(session_id)` when a user clicks a banner.
    pub fn new(on_activate: impl Fn(&str) + 'static) -> Self {
        Self {
            state: Rc::new(RefCell::new(NotifierState {
                proxy: None,
                connecting: false,
                active_ids: HashMap::new(),
                id_to_session: HashMap::new(),
                pending: Vec::new(),
                on_activate: Rc::new(on_activate),
            })),
        }
    }

    /// Show a temporary, non-persistent desktop banner for `session_id`.
    /// Replaces any currently visible banner for the same session.
    pub fn notify(&self, session_id: &str, tab_title: &str, body: &str) {
        let summary = format_summary(tab_title);
        let clean_body = sanitize_body(body);

        let proxy_opt = {
            let mut st = self.state.borrow_mut();
            if let Some(ref proxy) = st.proxy {
                Some(proxy.clone())
            } else {
                // Keep only the latest queued notification per session while connecting.
                st.pending.retain(|(sid, _, _)| sid != session_id);
                st.pending.push((session_id.to_string(), summary.clone(), clean_body.clone()));
                if !st.connecting {
                    st.connecting = true;
                    drop(st);
                    self.connect_bus();
                }
                None
            }
        };

        if let Some(proxy) = proxy_opt {
            self.send_via_proxy(&proxy, session_id, &summary, &clean_body);
        }
    }

    /// Immediately withdraw any active desktop notification for `session_id`
    /// (called when the user views or marks the session read).
    pub fn dismiss_session(&self, session_id: &str) {
        let (proxy_opt, id_opt) = {
            let mut st = self.state.borrow_mut();
            st.pending.retain(|(sid, _, _)| sid != session_id);
            let id = st.active_ids.remove(session_id);
            if let Some(notif_id) = id {
                st.id_to_session.remove(&notif_id);
            }
            (st.proxy.clone(), id)
        };

        if let (Some(proxy), Some(id)) = (proxy_opt, id_opt) {
            close_notification(&proxy, id);
        }
    }

    fn connect_bus(&self) {
        let notifier = self.clone();
        gio::DBusProxy::for_bus(
            gio::BusType::Session,
            gio::DBusProxyFlags::NONE,
            None,
            NOTIFY_BUS_NAME,
            NOTIFY_OBJECT_PATH,
            NOTIFY_INTERFACE,
            gio::Cancellable::NONE,
            move |res| {
                let Ok(proxy) = res else {
                    let mut st = notifier.state.borrow_mut();
                    st.connecting = false;
                    st.pending.clear();
                    return;
                };

                let state_sig = notifier.state.clone();
                proxy.connect_local("g-signal", false, move |values| {
                    let signal_name = values.get(2).and_then(|v| v.get::<String>().ok());
                    let params = values.get(3).and_then(|v| v.get::<glib::Variant>().ok());
                    let (Some(signal_name), Some(params)) = (signal_name, params) else {
                        return None;
                    };

                    match signal_name.as_str() {
                        "ActionInvoked" => {
                            if let Some((id, _action)) = params.get::<(u32, String)>() {
                                let (sid_opt, cb) = {
                                    let mut st = state_sig.borrow_mut();
                                    let sid = st.id_to_session.remove(&id);
                                    if let Some(ref s) = sid
                                        && st.active_ids.get(s) == Some(&id)
                                    {
                                        st.active_ids.remove(s);
                                    }
                                    (sid, st.on_activate.clone())
                                };
                                if let Some(sid) = sid_opt {
                                    cb(&sid);
                                }
                            }
                        }
                        "NotificationClosed" => {
                            if let Some((id, _reason)) = params.get::<(u32, u32)>() {
                                let mut st = state_sig.borrow_mut();
                                if let Some(sid) = st.id_to_session.remove(&id)
                                    && st.active_ids.get(&sid) == Some(&id)
                                {
                                    st.active_ids.remove(&sid);
                                }
                            }
                        }
                        _ => {}
                    }
                    None
                });

                let pending = {
                    let mut st = notifier.state.borrow_mut();
                    st.connecting = false;
                    st.proxy = Some(proxy.clone());
                    std::mem::take(&mut st.pending)
                };

                for (sid, summary, body) in pending {
                    notifier.send_via_proxy(&proxy, &sid, &summary, &body);
                }
            },
        );
    }

    fn send_via_proxy(&self, proxy: &gio::DBusProxy, session_id: &str, summary: &str, body: &str) {
        let replaces_id = self
            .state
            .borrow()
            .active_ids
            .get(session_id)
            .copied()
            .unwrap_or(0);

        let params = build_notify_params(replaces_id, summary, body);

        let state_cb = self.state.clone();
        let proxy_cb = proxy.clone();
        let sid_owned = session_id.to_string();

        proxy.call(
            "Notify",
            Some(&params),
            gio::DBusCallFlags::NONE,
            2000,
            gio::Cancellable::NONE,
            move |res| {
                let Ok(reply) = res else { return };
                let Some((id,)) = reply.get::<(u32,)>() else { return };
                if id == 0 {
                    return;
                }

                {
                    let mut st = state_cb.borrow_mut();
                    if let Some(old_id) = st.active_ids.insert(sid_owned.clone(), id)
                        && old_id != id
                    {
                        st.id_to_session.remove(&old_id);
                    }
                    st.id_to_session.insert(id, sid_owned.clone());
                }

                // Safety net: withdraw explicitly after AUTO_WITHDRAW_MS if still active
                // (prevents accumulation on desktops that ignore the `transient` hint).
                let state_timer = state_cb.clone();
                let proxy_timer = proxy_cb.clone();
                glib::timeout_add_local_once(Duration::from_millis(AUTO_WITHDRAW_MS), move || {
                    let still_current = {
                        let mut st = state_timer.borrow_mut();
                        if let Some(sid) = st.id_to_session.remove(&id) {
                            if st.active_ids.get(&sid) == Some(&id) {
                                st.active_ids.remove(&sid);
                                true
                            } else {
                                false
                            }
                        } else {
                            false
                        }
                    };

                    if still_current {
                        close_notification(&proxy_timer, id);
                    }
                });
            },
        );
    }
}

fn close_notification(proxy: &gio::DBusProxy, id: u32) {
    proxy.call(
        "CloseNotification",
        Some(&(id,).to_variant()),
        gio::DBusCallFlags::NONE,
        1000,
        gio::Cancellable::NONE,
        |_| {},
    );
}

fn format_summary(tab_title: &str) -> String {
    let trimmed = tab_title.trim();
    if trimmed.is_empty() {
        "seemux".to_string()
    } else {
        format!("seemux \u{2014} {trimmed}")
    }
}

fn sanitize_body(raw: &str) -> String {
    let collapsed = raw
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    if collapsed.chars().count() <= MAX_BODY_CHARS {
        return collapsed;
    }
    let truncated: String = collapsed.chars().take(MAX_BODY_CHARS.saturating_sub(1)).collect();
    format!("{truncated}\u{2026}")
}

const NOTIF_ICON_PNG_128: &[u8] = include_bytes!("../../extra/logo/seemux-128x128.png");

struct DecodedRgbaIcon {
    width: i32,
    height: i32,
    rowstride: i32,
    rgba: Vec<u8>,
}

fn notification_icon_data() -> Option<&'static DecodedRgbaIcon> {
    static ICON: std::sync::OnceLock<Option<DecodedRgbaIcon>> = std::sync::OnceLock::new();
    ICON.get_or_init(|| decode_rgba_png(NOTIF_ICON_PNG_128))
        .as_ref()
}

fn decode_rgba_png(bytes: &[u8]) -> Option<DecodedRgbaIcon> {
    let mut decoder = png::Decoder::new(bytes);
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = decoder.read_info().ok()?;
    let mut buf = vec![0u8; reader.output_buffer_size()];
    let info = reader.next_frame(&mut buf).ok()?;
    buf.truncate(info.buffer_size());

    let rgba = match info.color_type {
        png::ColorType::Rgba => buf,
        png::ColorType::Rgb => {
            let mut out = Vec::with_capacity((info.width * info.height * 4) as usize);
            for &[r, g, b] in buf.as_chunks::<3>().0 {
                out.extend_from_slice(&[r, g, b, 255]);
            }
            out
        }
        _ => return None,
    };

    let width = info.width as i32;
    let height = info.height as i32;
    Some(DecodedRgbaIcon {
        width,
        height,
        rowstride: width * 4,
        rgba,
    })
}

/// Build the freedesktop `image-data` hint struct `(iiibiiay)` from our embedded RGBA logo.
fn build_image_data_variant(icon: &DecodedRgbaIcon) -> glib::Variant {
    glib::Variant::tuple_from_iter([
        icon.width.to_variant(),
        icon.height.to_variant(),
        icon.rowstride.to_variant(),
        true.to_variant(),
        8i32.to_variant(),
        4i32.to_variant(),
        glib::Variant::array_from_fixed_array(&icon.rgba),
    ])
}

/// Build the D-Bus argument tuple `(susssasa{sv}i)` for `org.freedesktop.Notifications.Notify`.
pub(crate) fn build_notify_params(replaces_id: u32, summary: &str, body: &str) -> glib::Variant {
    let hints = glib::VariantDict::new(None);
    hints.insert("transient", true);
    hints.insert("resident", false);
    hints.insert("desktop-entry", "seemux");
    hints.insert("urgency", 1u8);
    if let Some(icon) = notification_icon_data() {
        hints.insert_value("image-data", &build_image_data_variant(icon));
    }

    let actions: Vec<&str> = vec!["default", "Open"];

    glib::Variant::tuple_from_iter([
        "seemux".to_variant(),
        replaces_id.to_variant(),
        "seemux".to_variant(),
        summary.to_variant(),
        body.to_variant(),
        actions.to_variant(),
        hints.end(),
        EXPIRE_TIMEOUT_MS.to_variant(),
    ])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn build_notify_params_has_exact_freedesktop_signature_and_transient_hint() {
        let params = build_notify_params(42, "seemux — api", "Claude needs permission");
        assert_eq!(params.type_().as_str(), "(susssasa{sv}i)");

        let replaces: u32 = params.child_value(1).get().unwrap();
        assert_eq!(replaces, 42);

        let hints_variant = params.child_value(6);
        let hints = glib::VariantDict::new(Some(&hints_variant));
        assert_eq!(hints.lookup::<bool>("transient").unwrap(), Some(true));
        assert_eq!(hints.lookup::<bool>("resident").unwrap(), Some(false));
        assert_eq!(
            hints.lookup::<String>("desktop-entry").unwrap().as_deref(),
            Some("seemux"),
        );

        let image_data = hints
            .lookup_value("image-data", None)
            .expect("embedded notification logo image-data hint present");
        assert_eq!(image_data.type_().as_str(), "(iiibiiay)");
        assert_eq!(image_data.child_value(0).get::<i32>(), Some(128));
        assert_eq!(image_data.child_value(1).get::<i32>(), Some(128));
        assert_eq!(image_data.child_value(2).get::<i32>(), Some(128 * 4));
        assert_eq!(image_data.child_value(3).get::<bool>(), Some(true));
        assert_eq!(image_data.child_value(4).get::<i32>(), Some(8));
        assert_eq!(image_data.child_value(5).get::<i32>(), Some(4));
        assert_eq!(image_data.child_value(6).n_children(), 128 * 128 * 4);

        let timeout: i32 = params.child_value(7).get().unwrap();
        assert_eq!(timeout, EXPIRE_TIMEOUT_MS);
    }

    #[test]
    fn format_summary_and_sanitize_body_handle_empty_multiline_and_long_text() {
        assert_eq!(format_summary(""), "seemux");
        assert_eq!(format_summary("  backend  "), "seemux \u{2014} backend");

        assert_eq!(sanitize_body("line 1\n\n  line 2 "), "line 1 line 2");

        let long = "a".repeat(300);
        let clean = sanitize_body(&long);
        assert_eq!(clean.chars().count(), MAX_BODY_CHARS);
        assert!(clean.ends_with('\u{2026}'));
    }
}
