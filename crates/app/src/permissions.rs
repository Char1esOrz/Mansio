//! What macOS lets Mansio do, and asking for it.
//!
//! macOS answers for Mansio and for every agent it runs together. It asks the user when
//! something is used for the first time, which can be in the middle of an agent's work, or
//! never: a short-lived program such as `curl` is refused the local network without a word.
//! So Mansio offers to ask beforehand, for each thing by itself. It does not ask for full
//! disk access, which would let every agent read everything.

use std::collections::BTreeSet;
use std::ffi::c_void;
use std::fs;
use std::io;
use std::mem;
use std::process::Command;
use std::ptr;
use std::time::Duration;

use block2::RcBlock;
use futures::channel::oneshot;
use gpui_kit::prelude::*;
use gpui_kit::*;
use objc2::runtime::Bool;
use objc2_foundation::{NSBundle, NSDictionary, NSError, NSNumber, NSProcessInfo, ns_string};
use objc2_user_notifications::{
    UNAuthorizationOptions, UNAuthorizationStatus, UNNotificationSettings, UNUserNotificationCenter,
};
use serde::{Deserialize, Serialize};

use crate::l10n::t;
use crate::settings;
use crate::settings_view::{SettingsPage, detail};
use crate::theme;
use crate::ui::{button, section_label};
use crate::workspace::{Overlay, Workspace};

/// While the page is open, the user may change something in System Settings.
const CHECK_EVERY: Duration = Duration::from_millis(1500);

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    safe fn CGPreflightScreenCaptureAccess() -> bool;
    safe fn CGRequestScreenCaptureAccess() -> bool;
}

#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    safe fn AXIsProcessTrusted() -> u8;
    fn AXIsProcessTrustedWithOptions(options: *const c_void) -> u8;
}

/// The folders macOS lets an app into only when the user agrees, one by one.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Folder {
    Documents,
    Desktop,
    Downloads,
}

impl Folder {
    const ALL: [Self; 3] = [Self::Documents, Self::Desktop, Self::Downloads];

    fn name(self) -> &'static str {
        match self {
            Self::Documents => "Documents",
            Self::Desktop => "Desktop",
            Self::Downloads => "Downloads",
        }
    }

    /// Whether Mansio may look into the folder. macOS asks the user if it has not yet, and
    /// this waits for the answer.
    fn open(self) -> Access {
        let Some(home) = std::env::home_dir() else {
            return Access::Unknown;
        };
        match fs::read_dir(home.join(self.name())) {
            Ok(_) => Access::Granted,
            Err(error) if error.kind() == io::ErrorKind::PermissionDenied => Access::Missing,
            Err(_) => Access::Unknown,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Permission {
    Folder(Folder),
    LocalNetwork,
    Notifications,
    Screen,
    Control,
}

impl Permission {
    /// What agents are likely to need.
    const USUAL: [Self; 2] = [Self::LocalNetwork, Self::Notifications];
    /// What only some tools of agents need, and what lets them do a lot.
    const RARE: [Self; 2] = [Self::Screen, Self::Control];

    fn key(self) -> &'static str {
        match self {
            Self::Folder(Folder::Documents) => "permission-documents",
            Self::Folder(Folder::Desktop) => "permission-desktop",
            Self::Folder(Folder::Downloads) => "permission-downloads",
            Self::LocalNetwork => "permission-network",
            Self::Notifications => "permission-notifications",
            Self::Screen => "permission-screen",
            Self::Control => "permission-control",
        }
    }

    fn detail_key(self) -> Option<&'static str> {
        match self {
            Self::Folder(_) => None,
            Self::LocalNetwork => Some("permission-network-detail"),
            Self::Notifications => Some("permission-notifications-detail"),
            Self::Screen => Some("permission-screen-detail"),
            Self::Control => Some("permission-control-detail"),
        }
    }

    fn icon(self) -> &'static str {
        match self {
            Self::Folder(_) => "icons/folder.svg",
            Self::LocalNetwork => "icons/globe.svg",
            Self::Notifications => "icons/bell.svg",
            Self::Screen => "icons/camera.svg",
            Self::Control => "icons/move.svg",
        }
    }

    /// Its page in System Settings.
    fn settings_url(self) -> &'static str {
        match self {
            Self::Folder(_) => {
                "x-apple.systempreferences:com.apple.preference.security?Privacy_FilesAndFolders"
            }
            Self::LocalNetwork => {
                "x-apple.systempreferences:com.apple.preference.security?Privacy_LocalNetwork"
            }
            Self::Notifications => {
                "x-apple.systempreferences:com.apple.Notifications-Settings.extension"
            }
            Self::Screen => {
                "x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture"
            }
            Self::Control => {
                "x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility"
            }
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Access {
    /// Not known: macOS does not tell without asking the user.
    #[default]
    Unknown,
    Granted,
    /// Refused, or not asked for yet.
    Missing,
}

/// What was found out last.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Permissions {
    /// In the order of [`Folder::ALL`].
    folders: [Access; 3],
    network: Access,
    notifications: Access,
    screen: Access,
    control: Access,
    /// The user was asked about notifications and refused. macOS does not ask twice.
    notifications_refused: bool,
    /// The app has no lasting signature, so macOS forgets its permissions with each update.
    ad_hoc: bool,
}

impl Permissions {
    fn access(&self, permission: Permission) -> Access {
        match permission {
            Permission::Folder(folder) => self.folders[folder as usize],
            Permission::LocalNetwork => self.network,
            Permission::Notifications => self.notifications,
            Permission::Screen => self.screen,
            Permission::Control => self.control,
        }
    }
}

/// What macOS was made to ask the user about.
#[derive(Clone, Debug, Default)]
struct Asked {
    network: bool,
    folders: BTreeSet<Folder>,
}

impl Asked {
    fn from_settings(cx: &App) -> Self {
        let settings = settings::get(cx);
        Self {
            network: settings.network_asked,
            folders: settings.folders_asked.clone(),
        }
    }
}

/// Finds out what is allowed. The folders and the local network are only tried when the user
/// was asked about them before: trying is what makes macOS ask.
async fn check(asked: Asked, ad_hoc: Option<bool>) -> Permissions {
    let status = notification_status().await;
    Permissions {
        folders: Folder::ALL.map(|folder| {
            if asked.folders.contains(&folder) {
                folder.open()
            } else {
                Access::Unknown
            }
        }),
        network: if !asks_about_local_network() {
            Access::Granted
        } else if asked.network {
            reach_local_network()
        } else {
            Access::Unknown
        },
        notifications: match status {
            Some(UNAuthorizationStatus::Authorized | UNAuthorizationStatus::Provisional) => {
                Access::Granted
            }
            Some(_) => Access::Missing,
            None => Access::Unknown,
        },
        screen: known(CGPreflightScreenCaptureAccess()),
        control: known(AXIsProcessTrusted() != 0),
        notifications_refused: status == Some(UNAuthorizationStatus::Denied),
        ad_hoc: ad_hoc.unwrap_or_else(is_ad_hoc),
    }
}

fn known(granted: bool) -> Access {
    if granted {
        Access::Granted
    } else {
        Access::Missing
    }
}

/// macOS asks about the local network since version 15.
fn asks_about_local_network() -> bool {
    NSProcessInfo::processInfo()
        .operatingSystemVersion()
        .majorVersion
        >= 15
}

/// Connects UDP sockets to made-up addresses on every local network, which makes macOS ask
/// the user the first time and sends nothing. This is the way Apple describes in TN3179.
fn reach_local_network() -> Access {
    let networks = link_local_addresses();
    if networks.is_empty() {
        return Access::Unknown;
    }
    // Some interfaces have no route even when everything is allowed.
    known(networks.into_iter().any(connects))
}

fn connects(mut address: libc::sockaddr_in6) -> bool {
    const DISCARD: u16 = 9;
    address.sin6_port = DISCARD.to_be();
    address.sin6_addr.s6_addr[8..].copy_from_slice(&uuid::Uuid::new_v4().as_bytes()[8..]);
    // SAFETY: The socket is used and closed here only, and `address` is a whole IPv6 socket
    // address of the length given.
    unsafe {
        let socket = libc::socket(libc::AF_INET6, libc::SOCK_DGRAM, 0);
        if socket < 0 {
            return false;
        }
        let connected = libc::connect(
            socket,
            ptr::from_ref(&address).cast(),
            mem::size_of::<libc::sockaddr_in6>() as libc::socklen_t,
        ) == 0;
        libc::close(socket);
        connected
    }
}

/// This computer's own address on each network that reaches other devices directly.
fn link_local_addresses() -> Vec<libc::sockaddr_in6> {
    let mut found = Vec::new();
    let mut first = ptr::null_mut();
    // SAFETY: `getifaddrs` fills in a list that is read before `freeifaddrs` frees it. An
    // address is only read as IPv6 if it says that it is.
    unsafe {
        if libc::getifaddrs(&mut first) != 0 {
            return found;
        }
        let mut next = first;
        while let Some(interface) = next.as_ref() {
            next = interface.ifa_next;
            let Some(address) = interface.ifa_addr.as_ref() else {
                continue;
            };
            if interface.ifa_flags & libc::IFF_BROADCAST as u32 != 0
                && i32::from(address.sa_family) == libc::AF_INET6
            {
                let address = interface
                    .ifa_addr
                    .cast::<libc::sockaddr_in6>()
                    .read_unaligned();
                if address.sin6_addr.s6_addr[0] == 0xfe
                    && address.sin6_addr.s6_addr[1] & 0xc0 == 0x80
                {
                    found.push(address);
                }
            }
        }
        libc::freeifaddrs(first);
    }
    found
}

/// None when Mansio does not run from an app bundle, where asking would end it.
fn notification_center() -> Option<objc2::rc::Retained<UNUserNotificationCenter>> {
    NSBundle::mainBundle()
        .bundleIdentifier()
        .map(|_| UNUserNotificationCenter::currentNotificationCenter())
}

async fn notification_status() -> Option<UNAuthorizationStatus> {
    let (sender, receiver) = oneshot::channel();
    {
        let sender = std::cell::RefCell::new(Some(sender));
        let handler = RcBlock::new(move |settings: ptr::NonNull<UNNotificationSettings>| {
            // SAFETY: The settings live as long as this call.
            let status = unsafe { settings.as_ref() }.authorizationStatus();
            if let Some(sender) = sender.take() {
                let _ = sender.send(status);
            }
        });
        notification_center()?.getNotificationSettingsWithCompletionHandler(&handler);
    }
    receiver.await.ok()
}

fn ask_about_notifications() {
    let Some(center) = notification_center() else {
        return;
    };
    let handler = RcBlock::new(|_: Bool, _: *mut NSError| {});
    center.requestAuthorizationWithOptions_completionHandler(
        UNAuthorizationOptions::Alert | UNAuthorizationOptions::Sound,
        &handler,
    );
}

fn ask_to_control() {
    let options = NSDictionary::from_slices(
        &[ns_string!("AXTrustedCheckOptionPrompt")],
        &[&*NSNumber::new_bool(true)],
    );
    // SAFETY: A dictionary with the one key the function knows, a string, and a boolean.
    unsafe { AXIsProcessTrustedWithOptions(ptr::from_ref(&*options).cast()) };
}

fn is_ad_hoc() -> bool {
    std::env::current_exe().is_ok_and(|program| {
        Command::new("/usr/bin/codesign")
            .args(["-dv"])
            .arg(program)
            .output()
            .is_ok_and(|output| String::from_utf8_lossy(&output.stderr).contains("Signature=adhoc"))
    })
}

impl Workspace {
    /// Shows the permissions once, when Mansio is opened for the first time.
    pub(crate) fn introduce_permissions(&mut self, cx: &mut Context<Self>) {
        if settings::get(cx).permissions_shown || self.overlay.is_some() {
            return;
        }
        settings::update(cx, |settings| settings.permissions_shown = true);
        self.overlay = Some(Overlay::Settings(SettingsPage::Permissions));
        self.watch_permissions(cx);
        cx.notify();
    }

    /// Finds out what is allowed, again and again while the page is open.
    pub(crate) fn watch_permissions(&mut self, cx: &mut Context<Self>) {
        self.permissions_watch = Some(cx.spawn(async move |this, cx| {
            let mut ad_hoc = None;
            loop {
                let Ok(asked) = this.read_with(cx, |_, cx| Asked::from_settings(cx)) else {
                    return;
                };
                let found = cx.background_spawn(check(asked, ad_hoc)).await;
                ad_hoc = Some(found.ad_hoc);
                let open = this.update(cx, |this, cx| {
                    if this.permissions != Some(found) {
                        this.permissions = Some(found);
                        cx.notify();
                    }
                    matches!(
                        this.overlay,
                        Some(Overlay::Settings(SettingsPage::Permissions))
                    )
                });
                if !matches!(open, Ok(true)) {
                    return;
                }
                cx.background_executor().timer(CHECK_EVERY).await;
            }
        }));
    }

    fn ask_for(&mut self, permission: Permission, cx: &mut Context<Self>) {
        let found = self.permissions.unwrap_or_default();
        match permission {
            Permission::Folder(folder) if !settings::get(cx).folders_asked.contains(&folder) => {
                // Looking into it, which `watch_permissions` does next, makes macOS ask.
                settings::update(cx, |settings| {
                    settings.folders_asked.insert(folder);
                });
            }
            Permission::LocalNetwork if !settings::get(cx).network_asked => {
                settings::update(cx, |settings| settings.network_asked = true);
                cx.background_spawn(async {
                    reach_local_network();
                })
                .detach();
            }
            Permission::Notifications if !found.notifications_refused => ask_about_notifications(),
            // macOS shows the way to System Settings itself, but only the first time.
            Permission::Screen if !CGRequestScreenCaptureAccess() => {
                cx.open_url(permission.settings_url())
            }
            Permission::Control => ask_to_control(),
            _ => cx.open_url(permission.settings_url()),
        }
        self.watch_permissions(cx);
        cx.notify();
    }

    pub(crate) fn render_permissions(&self, cx: &mut Context<Self>) -> AnyElement {
        let found = self.permissions.unwrap_or_default();
        let rows = |permissions: &[Permission], cx: &mut Context<Self>| {
            permissions
                .iter()
                .map(|permission| self.render_permission(*permission, &found, cx))
                .collect::<Vec<_>>()
        };
        let usual = rows(&Permission::USUAL, cx);
        let folders = rows(&Folder::ALL.map(Permission::Folder), cx);
        let rare = rows(&Permission::RARE, cx);
        div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(detail(t!(cx, "permissions-about")))
            .when(found.ad_hoc, |page| {
                page.child(
                    div()
                        .p(px(10.))
                        .rounded(px(8.))
                        .border_1()
                        .border_color(theme::warning().opacity(0.5))
                        .text_size(theme::small())
                        .text_color(theme::text())
                        .child(t!(cx, "permissions-ad-hoc")),
                )
            })
            .children(usual)
            .child(section_label(t!(cx, "permissions-folders")))
            .child(detail(t!(cx, "permissions-folders-detail")))
            .children(folders)
            .child(section_label(t!(cx, "permissions-rare")))
            .child(detail(t!(cx, "permissions-rare-detail")))
            .children(rare)
            .into_any_element()
    }

    fn render_permission(
        &self,
        permission: Permission,
        found: &Permissions,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let access = found.access(permission);
        // Once macOS has asked, only System Settings can change the answer.
        let in_settings = match permission {
            Permission::Folder(folder) => settings::get(cx).folders_asked.contains(&folder),
            Permission::LocalNetwork => settings::get(cx).network_asked,
            Permission::Notifications => found.notifications_refused,
            Permission::Screen | Permission::Control => false,
        };
        div()
            .flex()
            .items_start()
            .gap(px(10.))
            .child(
                svg()
                    .flex_none()
                    .mt(px(2.))
                    .path(permission.icon())
                    .size(px(16.))
                    .text_color(theme::muted()),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .child(
                        div()
                            .text_size(theme::body())
                            .font_weight(FontWeight::MEDIUM)
                            .child(t!(cx, permission.key())),
                    )
                    .children(permission.detail_key().map(|key| detail(t!(cx, key)))),
            )
            .child(if access == Access::Granted {
                div()
                    .flex_none()
                    .py(px(5.))
                    .text_size(theme::body())
                    .text_color(theme::success())
                    .child(t!(cx, "permission-granted"))
                    .into_any_element()
            } else {
                button(
                    permission.key(),
                    if in_settings {
                        t!(cx, "permission-open-settings")
                    } else {
                        t!(cx, "permission-ask")
                    },
                )
                .on_click(cx.listener(move |this, _, _, cx| this.ask_for(permission, cx)))
                .into_any_element()
            })
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::{Folder, Permission, link_local_addresses};

    #[test]
    fn folders_are_kept_in_their_order() {
        for (index, folder) in Folder::ALL.into_iter().enumerate() {
            assert_eq!(folder as usize, index);
            assert!(!Permission::USUAL.contains(&Permission::Folder(folder)));
        }
        assert_eq!(
            serde_json::to_string(&Folder::Documents).unwrap(),
            "\"documents\""
        );
    }

    #[test]
    fn finds_only_link_local_addresses() {
        for address in link_local_addresses() {
            assert_eq!(address.sin6_addr.s6_addr[0], 0xfe);
            // Without the interface's number, the address could not be reached.
            assert_ne!(address.sin6_scope_id, 0);
        }
    }
}
