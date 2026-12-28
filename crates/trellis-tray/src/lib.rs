//! # `trellis-tray`: a system tray host without a face
//!
//! Keeps a list of the icons apps want in the system tray, with their pixels and menus, and
//! carries out clicks. The bar that shows them is yours: [`spawn_tray`] gives a [`TrayHandle`]
//! with the current [`TrayModel`] to draw and a channel for [`TrayCommand`]s
//! (`examples/list_tray.rs`).
//!
//! It serves the icons of apps such as Insync, `KeePassXC`, Proton VPN,
//! `nm-applet --indicator`, Discord and Steam, which publish themselves over the session bus
//! with the freedesktop/KDE **`StatusNotifierItem`** (SNI) protocol (`libappindicator` /
//! Ayatana `AppIndicator` is the same protocol).
//!
//! ## What it does not own
//! Drawing, menu windows and pointer handling. `trellis-shell` has them for Trellis's bar, with
//! `trellis-draw`. What to do on which button is a suggestion, [`click_command`].
//!
//! ## What it needs
//! A D-Bus session bus, at run time; without one it keeps trying. No Wayland, no toolkit, and
//! nothing else of Trellis running. It keeps its own Tokio runtime on its own thread, so the
//! caller needs none. The crate is not API-stable: pin the version.
//!
//! ## Pieces
//! - [`watcher`]: the `org.kde.StatusNotifierWatcher` registry, served by Trellis only when
//!   no other process already owns that name.
//! - [`host`]: the `StatusNotifierHost` that tracks items, re-reads their properties on
//!   `New*` signals, resolves icons, and performs clicks and menu calls.
//! - [`item`]: parsing item properties; [`icon`] (from `trellis-draw`): pixmaps, PNG decoding and
//!   the icon-theme lookup; [`menu`]: parsing dbusmenu layouts.
//!
//! ## Threads and data flow
//! [`spawn_tray`] starts one thread running a single-threaded Tokio runtime with a `zbus`
//! session-bus connection. It publishes a [`TrayModel`] (items with icons already decoded at
//! the bar's icon size, plus the open menu, if any) behind a mutex and calls the bar's wake
//! callback after each change. The bar's own thread never touches D-Bus: clicks become
//! [`TrayCommand`]s on an unbounded channel. If the session bus is not reachable (early
//! login) the thread retries every few seconds.
//!
//! ## Research notes (Rule #5)
//! - **Specs**: freedesktop's `StatusNotifierItem` draft and KDE's original
//!   (`org.kde.StatusNotifierWatcher` / `Item` / `Host` XML), and the dbusmenu interface XML
//!   from `libdbusmenu`. Clean-room from those documents.
//! - **KDE Plasma** (`kded` `statusnotifierwatcher`, LGPL): the reference watcher. Ids are
//!   `<service><path>`, duplicate registrations ignored, items dropped on
//!   `NameOwnerChanged`; Plasma opens the menu when `Activate` fails on a menu item.
//! - **waybar** (`src/modules/sni/{watcher,host,item}.cpp`, MIT): runs its own
//!   watcher (taking the name over from a replaceable owner, which Trellis does not), registers `org.kde.StatusNotifierHost-<pid>-<n>`, re-reads all
//!   properties on every `New*` signal, hides `Passive` items, and accepts an object path
//!   or Electron's `<bus>/<path>` as the `service` argument.
//! - **swaybar** (`swaybar/tray/{watcher,host,item,icon}.c`, MIT): the same watcher rules;
//!   `IconPixmap` is network-byte-order ARGB (`ntohl`); picks the pixmap
//!   nearest the target size (Trellis prefers the next larger one, to downscale); its own XDG icon-theme lookup (`index.theme` `Directories`/`Size`,
//!   `Inherits`, `hicolor`, `pixmaps`). swaybar has no dbusmenu support and only calls
//!   `ContextMenu`; Trellis renders the menu itself and keeps `ContextMenu` as the fallback.
//! - **COSMIC** (`cosmic-applet-status-area`, GPL-3.0; behaviour only) and **GNOME**'s
//!   `AppIndicator` extension (GPL-2.0; behaviour only) also start their own watcher when none
//!   exists and draw dbusmenu menus in their own popups, which is the design here. Niri has
//!   no bar; niri users run waybar/ironbar, whose `system-tray` crate (MIT, Rust + zbus) parses
//!   dbusmenu layouts the way [`menu`] does.
//! - **Hyprland/`dwl`**: no built-in tray (they rely on waybar), nothing to borrow.
//!
//! ## Not done yet
//! SVG-only icons draw a fallback glyph (no rasteriser in the tree); only the `org.kde` flavour
//! of the watcher is served (not `org.freedesktop`); menu
//! icons and shortcuts are not drawn.

mod adopt;
pub mod host;
pub use trellis_draw::icon;
pub mod item;
pub mod menu;
#[cfg(any(test, feature = "testing"))]
pub mod testing;
pub mod watcher;

#[cfg(test)]
mod bus_stress_tests;
#[cfg(test)]
mod bus_tests;

use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};

pub use item::ItemStatus;
pub use menu::{MenuNode, MenuToggle};

use self::icon::{IconImage, IconSearch};

/// Icon size (device pixels) the host resolves icons at until the bar reports its own.
pub const DEFAULT_ICON_PX: u32 = 20;

/// How long the tray thread waits before reconnecting to the session bus.
const RECONNECT_DELAY: Duration = Duration::from_secs(5);

/// The bar's view of one tray item.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrayItemView {
    /// The watcher id (`<bus><path>`), used to address commands.
    pub key: String,
    /// `Id` property.
    pub id: String,
    /// `Title` property.
    pub title: String,
    /// Tooltip title text.
    pub tooltip: String,
    /// `Status` property (`Passive` items are not drawn).
    pub status: ItemStatus,
    /// Normal icon at the bar's icon size, if one could be decoded.
    pub icon: Option<Arc<IconImage>>,
    /// Attention icon, if the item has one.
    pub attention_icon: Option<Arc<IconImage>>,
    /// Whether the item exports a dbusmenu.
    pub has_menu: bool,
    /// `ItemIsMenu`: left click opens the menu instead of `Activate`.
    pub item_is_menu: bool,
}

impl TrayItemView {
    /// Whether the bar draws this item (`Status` is not `Passive`).
    #[must_use]
    pub const fn is_shown(&self) -> bool {
        host::is_shown(self.status)
    }

    /// The icon to draw: the attention icon while `NeedsAttention` (when there is one).
    #[must_use]
    pub fn current_icon(&self) -> Option<&Arc<IconImage>> {
        if self.status == ItemStatus::NeedsAttention {
            self.attention_icon.as_ref().or(self.icon.as_ref())
        } else {
            self.icon.as_ref()
        }
    }

    /// A letter for the fallback glyph (first letter of the title, else the id).
    #[must_use]
    pub fn fallback_letter(&self) -> char {
        self.title
            .chars()
            .chain(self.id.chars())
            .find(|c| c.is_alphanumeric())
            .map_or('?', |c| c.to_uppercase().next().unwrap_or(c))
    }
}

/// An open dbusmenu, as fetched for the bar to show.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MenuSnapshot {
    /// Item the menu belongs to.
    pub item_key: String,
    /// Logical x (bar coordinates) the menu opens at.
    pub anchor_x: i32,
    /// The root node (its children are the top-level rows).
    pub root: MenuNode,
    /// Bumps each time a menu is opened (the bar resets its open submenus on change).
    pub serial: u64,
    /// dbusmenu layout revision (a refresh of the same menu keeps `serial`).
    pub revision: u32,
}

/// Everything the bar reads from the tray thread.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TrayModel {
    /// Registered items in registration order (including hidden `Passive` ones).
    pub items: Vec<TrayItemView>,
    /// The menu to show, if one is open.
    pub menu: Option<MenuSnapshot>,
    /// Icon size the icons were resolved at.
    pub icon_px: u32,
    /// Bumps on every change.
    pub generation: u64,
}

/// A request from the bar to the tray thread.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TrayCommand {
    /// The bar's icon size in device pixels changed (scale or height).
    SetIconSize(u32),
    /// `Activate(x, y)`.
    Activate {
        /// Item key.
        key: String,
        /// Screen x.
        x: i32,
        /// Screen y.
        y: i32,
    },
    /// `SecondaryActivate(x, y)` (middle click).
    SecondaryActivate {
        /// Item key.
        key: String,
        /// Screen x.
        x: i32,
        /// Screen y.
        y: i32,
    },
    /// `ContextMenu(x, y)` (right click on an item without a dbusmenu).
    ContextMenu {
        /// Item key.
        key: String,
        /// Screen x.
        x: i32,
        /// Screen y.
        y: i32,
    },
    /// `Scroll(delta, orientation)`.
    Scroll {
        /// Item key.
        key: String,
        /// Scroll steps (positive: down/right).
        delta: i32,
        /// Vertical (`true`) or horizontal.
        vertical: bool,
    },
    /// Fetch and show the item's dbusmenu at logical `anchor_x`.
    OpenMenu {
        /// Item key.
        key: String,
        /// Logical x the menu opens at.
        anchor_x: i32,
    },
    /// A submenu is about to open (`AboutToShow(id)`).
    MenuAboutToShow {
        /// Item key.
        key: String,
        /// Submenu id.
        id: i32,
    },
    /// A menu row was activated (`Event(id, "clicked")`); the menu closes.
    MenuClicked {
        /// Item key.
        key: String,
        /// Row id.
        id: i32,
    },
    /// The menu was dismissed.
    CloseMenu,
}

/// Mouse buttons the tray reacts to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayButton {
    /// Primary button.
    Left,
    /// Middle button / wheel click.
    Middle,
    /// Secondary button.
    Right,
}

/// What a click on `item` does. `(x, y)` are screen coordinates for the item's methods and
/// `anchor_x` the logical bar x a menu opens at.
///
/// - left: the menu when `ItemIsMenu` is set and a menu exists, else `Activate`;
/// - middle: `SecondaryActivate`;
/// - right: the dbusmenu when the item has one, else `ContextMenu` (the app draws its own).
#[must_use]
pub fn click_command(item: &TrayItemView, button: TrayButton, x: i32, y: i32) -> TrayCommand {
    let key = item.key.clone();
    match button {
        TrayButton::Left if item.item_is_menu && item.has_menu => {
            TrayCommand::OpenMenu { key, anchor_x: x }
        }
        TrayButton::Left => TrayCommand::Activate { key, x, y },
        TrayButton::Middle => TrayCommand::SecondaryActivate { key, x, y },
        TrayButton::Right if item.has_menu => TrayCommand::OpenMenu { key, anchor_x: x },
        TrayButton::Right => TrayCommand::ContextMenu { key, x, y },
    }
}

/// The bar's handle on the tray thread.
#[derive(Clone)]
pub struct TrayHandle {
    /// Latest published state.
    pub model: Arc<Mutex<TrayModel>>,
    /// Command channel to the tray thread (dropping every handle stops it).
    pub commands: UnboundedSender<TrayCommand>,
}

impl TrayHandle {
    /// Sends `cmd` (ignored if the tray thread has exited).
    pub fn send(&self, cmd: TrayCommand) {
        let _ = self.commands.send(cmd);
    }
}

/// Starts the tray thread on the user's session bus (see the module docs).
pub fn spawn_tray(wake: impl Fn() + Send + Sync + 'static) -> TrayHandle {
    spawn_tray_on(None, IconSearch::from_env(), wake)
}

/// Starts the tray thread on the bus at `address` (`None`: the session bus).
///
/// Icons are resolved with `search`. Tests pass a private `dbus-daemon`'s address and a temporary icon
/// tree so the host session is never touched.
pub fn spawn_tray_on(
    address: Option<String>,
    search: IconSearch,
    wake: impl Fn() + Send + Sync + 'static,
) -> TrayHandle {
    let model = Arc::new(Mutex::new(TrayModel {
        icon_px: DEFAULT_ICON_PX,
        ..TrayModel::default()
    }));
    let (tx, mut rx) = unbounded_channel();
    let handle = TrayHandle {
        model: Arc::clone(&model),
        commands: tx,
    };
    let wake: Arc<dyn Fn() + Send + Sync> = Arc::new(wake);
    let spawned = std::thread::Builder::new()
        .name("trellis-tray".to_owned())
        .spawn(move || {
            let runtime = match tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            {
                Ok(rt) => rt,
                Err(e) => {
                    tracing::warn!(error = %e, "tray: failed to start the runtime");
                    return;
                }
            };
            runtime.block_on(async move {
                loop {
                    let conn = match &address {
                        Some(a) => match zbus::connection::Builder::address(a.as_str()) {
                            Ok(b) => b.build().await,
                            Err(e) => Err(e),
                        },
                        None => zbus::Connection::session().await,
                    };
                    match conn {
                        Ok(conn) => {
                            let host = host::Host::new(
                                conn,
                                Arc::clone(&model),
                                Arc::clone(&wake),
                                search.clone(),
                            );
                            match host.run(&mut rx).await {
                                Ok(()) => return,
                                Err(e) => tracing::warn!(error = %e, "tray host stopped"),
                            }
                        }
                        Err(e) => {
                            tracing::debug!(error = %e, "tray: session bus not reachable yet");
                        }
                    }
                    tokio::time::sleep(RECONNECT_DELAY).await;
                    if rx.is_closed() {
                        return;
                    }
                }
            });
        });
    if let Err(e) = spawned {
        tracing::warn!(error = %e, "failed to spawn the tray thread");
    }
    handle
}

#[cfg(test)]
mod tests {
    use super::*;

    fn view(has_menu: bool, item_is_menu: bool) -> TrayItemView {
        TrayItemView {
            key: ":1.2/StatusNotifierItem".to_owned(),
            id: "nm-applet".to_owned(),
            title: String::new(),
            tooltip: String::new(),
            status: ItemStatus::Active,
            icon: None,
            attention_icon: None,
            has_menu,
            item_is_menu,
        }
    }

    #[test]
    fn click_dispatch_maps_buttons_to_methods() {
        let key = ":1.2/StatusNotifierItem".to_owned();
        let plain = view(false, false);
        let menu = view(true, false);
        let menu_only = view(true, true);
        assert_eq!(
            click_command(&plain, TrayButton::Left, 10, 3),
            TrayCommand::Activate {
                key: key.clone(),
                x: 10,
                y: 3
            }
        );
        assert_eq!(
            click_command(&menu, TrayButton::Left, 10, 3),
            TrayCommand::Activate {
                key: key.clone(),
                x: 10,
                y: 3
            }
        );
        assert_eq!(
            click_command(&menu_only, TrayButton::Left, 10, 3),
            TrayCommand::OpenMenu {
                key: key.clone(),
                anchor_x: 10
            }
        );
        // ItemIsMenu without a menu path still activates.
        assert_eq!(
            click_command(&view(false, true), TrayButton::Left, 1, 2),
            TrayCommand::Activate {
                key: key.clone(),
                x: 1,
                y: 2
            }
        );
        assert_eq!(
            click_command(&menu, TrayButton::Middle, 4, 5),
            TrayCommand::SecondaryActivate {
                key: key.clone(),
                x: 4,
                y: 5
            }
        );
        assert_eq!(
            click_command(&menu, TrayButton::Right, 7, 0),
            TrayCommand::OpenMenu {
                key: key.clone(),
                anchor_x: 7
            }
        );
        assert_eq!(
            click_command(&plain, TrayButton::Right, 7, 8),
            TrayCommand::ContextMenu { key, x: 7, y: 8 }
        );
    }

    #[test]
    fn attention_icon_and_fallback_letter() -> Result<(), Box<dyn std::error::Error>> {
        let normal = Arc::new(IconImage::new(1, 1, vec![1, 2, 3, 255]).ok_or("img")?);
        let alert = Arc::new(IconImage::new(1, 1, vec![9, 9, 9, 255]).ok_or("img")?);
        let mut v = view(false, false);
        assert_eq!(v.current_icon(), None);
        v.icon = Some(Arc::clone(&normal));
        assert_eq!(v.current_icon(), Some(&normal));
        v.status = ItemStatus::NeedsAttention;
        assert_eq!(
            v.current_icon(),
            Some(&normal),
            "no attention icon: the normal one"
        );
        v.attention_icon = Some(Arc::clone(&alert));
        assert_eq!(v.current_icon(), Some(&alert));
        v.status = ItemStatus::Active;
        assert_eq!(v.current_icon(), Some(&normal));
        assert_eq!(v.fallback_letter(), 'N');
        v.title = " keepass".to_owned();
        assert_eq!(v.fallback_letter(), 'K');
        v.title.clear();
        v.id.clear();
        assert_eq!(v.fallback_letter(), '?');
        assert!(v.is_shown());
        v.status = ItemStatus::Passive;
        assert!(!v.is_shown());
        Ok(())
    }
}
