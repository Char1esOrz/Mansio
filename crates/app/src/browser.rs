//! The browser in the side panel, for looking at what an agent builds. Each tab has its
//! own, which starts nothing until an address is opened.

use std::collections::hash_map::Entry;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use futures::StreamExt as _;
use futures::channel::mpsc;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::l10n::t;
use crate::side_panel::note;
use crate::theme;
use crate::ui::{button, icon_button, section_label, tip};
use crate::web_view::{self, Labels, PageState, WebEvent, WebView};
use crate::workspace::{
    CloseTab, NewSession, NextTab, PreviousTab, QuickSwitch, SidePage, ToggleSidebar,
    ToggleTimeline, Workspace,
};

const SEARCH: &str = "https://duckduckgo.com/?q=";
/// How wide the side panel must be for the address to share a line with the buttons.
const ADDRESS_BESIDE_BUTTONS: f32 = 420.;
/// How many servers are offered.
const MAX_SERVERS: usize = 8;

/// Opens an address in the active tab's browser.
#[derive(Clone, PartialEq, Action)]
#[action(namespace = workspace, no_json)]
pub(crate) struct Browse(pub String);

/// A program of the project that waits for connections.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Server {
    pub port: u16,
    pub program: String,
}

enum Problem {
    Failed(String),
    Crashed,
    OtherApp(String),
    NotShown(String),
}

struct Page {
    web: WebView,
    native: NativeView,
    state: PageState,
    _events: Task<()>,
}

pub(crate) struct Browser {
    address: Entity<InputState>,
    page: Option<Page>,
    problem: Option<Problem>,
    /// None until looked for.
    servers: Option<Vec<Server>>,
    looking: bool,
    _subscription: Subscription,
}

impl Workspace {
    fn browser(&mut self) -> Option<(u64, &mut Browser)> {
        let id = self.tabs.get(self.active?)?.id;
        Some((id, self.browsers.get_mut(&id)?))
    }

    /// Makes the active tab's browser if it has none, and looks for the project's servers
    /// unless a page is open.
    pub(crate) fn ensure_browser(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.active.and_then(|index| self.tabs.get(index)) else {
            return;
        };
        let (id, folder) = (tab.id, tab.cwd.clone());
        if let Entry::Vacant(none) = self.browsers.entry(id) {
            let address =
                cx.new(|cx| InputState::new(window, cx).placeholder(t!(cx, "browser-placeholder")));
            let subscription = cx.subscribe_in(
                &address,
                window,
                move |this, input, event: &InputEvent, window, cx| {
                    if let InputEvent::PressEnter { .. } = event {
                        let typed = input.read(cx).value().to_string();
                        this.browse(&typed, window, cx);
                    }
                },
            );
            none.insert(Browser {
                address,
                page: None,
                problem: None,
                servers: None,
                looking: false,
                _subscription: subscription,
            });
        }
        let Some(browser) = self.browsers.get_mut(&id) else {
            return;
        };
        if browser.page.is_some() || browser.looking {
            return;
        }
        browser.looking = true;
        let task = cx.background_spawn(async move { servers(&folder) });
        cx.spawn(async move |this, cx| {
            let found = task.await;
            this.update(cx, |this, cx| {
                if let Some(browser) = this.browsers.get_mut(&id) {
                    browser.looking = false;
                    browser.servers = Some(found);
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    /// Shows the browser with what was typed or clicked: an address, a file or a search.
    pub(crate) fn browse(&mut self, typed: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(folder) = self.active_cwd() else {
            return;
        };
        let Some(url) = address(typed, &folder) else {
            return;
        };
        self.open_side_page(SidePage::Browser, window, cx);
        let Some((id, browser)) = self.browser() else {
            return;
        };
        if browser.page.is_none() {
            let (sender, mut events) = mpsc::unbounded();
            let labels = Labels {
                ok: t!(cx, "browser-ok"),
                cancel: t!(cx, "action-cancel"),
            };
            let (web, native) = match WebView::new(sender, labels, window, cx) {
                Ok(made) => made,
                Err(error) => {
                    self.show_notice(error.to_string(), true, cx);
                    return;
                }
            };
            native.set_background(gpui_kit::white(), cx);
            // Pages do not get to keep the keys that move around in Mansio.
            native.reserve_action::<CloseTab>();
            native.reserve_action::<NewSession>();
            native.reserve_action::<NextTab>();
            native.reserve_action::<PreviousTab>();
            native.reserve_action::<QuickSwitch>();
            native.reserve_action::<ToggleSidebar>();
            native.reserve_action::<ToggleTimeline>();
            let task = cx.spawn_in(window, async move |this, cx| {
                while let Some(event) = events.next().await {
                    if this
                        .update_in(cx, |this, window, cx| {
                            this.on_web_event(id, event, window, cx)
                        })
                        .is_err()
                    {
                        break;
                    }
                }
            });
            if let Some(browser) = self.browsers.get_mut(&id) {
                browser.page = Some(Page {
                    web,
                    native,
                    state: PageState::default(),
                    _events: task,
                });
            }
        }
        if let Some((_, browser)) = self.browser()
            && let Some(page) = &browser.page
        {
            browser.problem = None;
            page.web.load(&url, Some(&folder));
            let focus = page.native.focus_handle(cx);
            window.focus(&focus, cx);
        }
        cx.notify();
    }

    fn on_web_event(
        &mut self,
        id: u64,
        event: WebEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(browser) = self.browsers.get_mut(&id) else {
            return;
        };
        match event {
            WebEvent::Changed => {}
            WebEvent::Started => browser.problem = None,
            WebEvent::Failed(reason) => browser.problem = Some(Problem::Failed(reason)),
            WebEvent::Crashed => browser.problem = Some(Problem::Crashed),
            WebEvent::OtherApp(url) => browser.problem = Some(Problem::OtherApp(url)),
            WebEvent::NotShown(url) => browser.problem = Some(Problem::NotShown(url)),
        }
        if let Some(page) = &mut browser.page {
            let state = page.web.state();
            let moved = state.url != page.state.url;
            page.state = state;
            // What the user is typing stays.
            let typing = browser.address.read(cx).focus_handle(cx).is_focused(window);
            if moved && !typing {
                let shown = page.state.url.clone();
                browser
                    .address
                    .update(cx, |input, cx| input.set_value(shown, window, cx));
            }
        }
        cx.notify();
    }

    /// Attaches a picture of the page to the message being written, with its address.
    fn send_page_to_chat(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(chat) = self.active_chat() else {
            return;
        };
        let Some((_, browser)) = self.browser() else {
            return;
        };
        let Some(page) = &browser.page else {
            return;
        };
        let url = page.state.url.clone();
        let picture = page.web.screenshot();
        cx.spawn_in(window, async move |this, cx| {
            let picture = picture.await.ok();
            this.update_in(cx, |this, window, cx| match picture {
                Some(png) => chat.update(cx, |chat, cx| {
                    chat.attach_page(Image::from_bytes(ImageFormat::Png, png), &url, window, cx)
                }),
                None => this.show_notice(t!(cx, "browser-no-picture"), true, cx),
            })
            .ok();
        })
        .detach();
    }

    /// Removes cookies and other website data, and reloads the open pages.
    pub(crate) fn forget_websites(&mut self, cx: &mut Context<Self>) {
        let done = web_view::forget_websites();
        cx.spawn(async move |this, cx| {
            let done = done.await.is_ok();
            this.update(cx, |this, cx| {
                if !done {
                    return;
                }
                for page in this.browsers.values().filter_map(|it| it.page.as_ref()) {
                    page.web.reload();
                }
                this.show_notice(t!(cx, "browser-cleared"), false, cx);
            })
            .ok();
        })
        .detach();
    }

    pub(crate) fn render_browser_page(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some(browser) = self
            .active
            .and_then(|index| self.tabs.get(index))
            .and_then(|tab| self.browsers.get(&tab.id))
        else {
            return note(t!(cx, "ext-loading")).into_any_element();
        };
        let state = browser.page.as_ref().map(|page| page.state.clone());
        let page = state.clone().unwrap_or_default();
        let narrow = self.side_width(cx) < ADDRESS_BESIDE_BUTTONS;
        let open = state.is_some();
        // Files have no address that means anything to other programs or agents.
        let external = page.url.starts_with("http").then(|| page.url.clone());
        let bar = div()
            .flex_none()
            .px(px(8.))
            .py(px(6.))
            .flex()
            .items_center()
            .gap(px(2.))
            .child(
                bar_button("browser-back", "icons/arrow-left.svg", page.can_go_back)
                    .tooltip(tip(t!(cx, "browser-back"), ""))
                    .on_click(self.on_page(cx, WebView::go_back)),
            )
            .child(
                bar_button(
                    "browser-forward",
                    "icons/arrow-right.svg",
                    page.can_go_forward,
                )
                .tooltip(tip(t!(cx, "browser-forward"), ""))
                .on_click(self.on_page(cx, WebView::go_forward)),
            )
            .child(if page.loading {
                bar_button("browser-stop", "icons/x.svg", true)
                    .tooltip(tip(t!(cx, "browser-stop"), ""))
                    .on_click(self.on_page(cx, WebView::stop))
            } else {
                bar_button("browser-reload", "icons/refresh-cw.svg", open)
                    .tooltip(tip(t!(cx, "browser-reload"), ""))
                    .on_click(self.on_page(cx, WebView::reload))
            })
            .child(if narrow {
                div()
                    .flex_1()
                    .min_w_0()
                    .px(px(6.))
                    .truncate()
                    .text_size(theme::small())
                    .text_color(theme::muted())
                    .child(page.title.clone())
            } else {
                div()
                    .flex_1()
                    .min_w_0()
                    .mx(px(4.))
                    .child(Input::new(&browser.address))
            })
            .child(
                bar_button(
                    "browser-picture",
                    "icons/camera.svg",
                    open && self.active_chat().is_some(),
                )
                .tooltip(tip(t!(cx, "browser-picture"), ""))
                .on_click(cx.listener(|this, _, window, cx| this.send_page_to_chat(window, cx))),
            )
            .child(
                bar_button(
                    "browser-external",
                    "icons/external-link.svg",
                    external.is_some(),
                )
                .tooltip(tip(t!(cx, "browser-external"), ""))
                .on_click(move |_, _, cx| {
                    if let Some(url) = &external {
                        cx.open_url(url);
                    }
                }),
            );
        let progress = div()
            .flex_none()
            .h(px(2.))
            .w_full()
            .when(page.loading, |line| {
                line.child(
                    div()
                        .h_full()
                        .w(relative(page.progress.clamp(0.05, 1.)))
                        .bg(theme::accent()),
                )
            });
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .child(bar)
            .when(narrow, |browser_page| {
                browser_page.child(
                    div()
                        .flex_none()
                        .px(px(10.))
                        .pb(px(6.))
                        .child(Input::new(&browser.address)),
                )
            })
            .child(progress)
            .children(
                browser
                    .problem
                    .as_ref()
                    .map(|problem| render_problem(problem, cx)),
            )
            .child(match &browser.page {
                Some(page) => div()
                    .flex_1()
                    .min_h_0()
                    // Room for the handle that resizes the panel.
                    .pl(px(3.))
                    .child(page.native.clone())
                    .into_any_element(),
                None => self.render_servers(browser, cx),
            })
            .into_any_element()
    }

    fn on_page(
        &self,
        cx: &mut Context<Self>,
        act: fn(&WebView),
    ) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
        cx.listener(move |this, _, _, cx| {
            if let Some((_, browser)) = this.browser()
                && let Some(page) = &browser.page
            {
                act(&page.web);
                cx.notify();
            }
        })
    }

    /// What the browser shows before a page is opened.
    fn render_servers(&self, browser: &Browser, cx: &mut Context<Self>) -> AnyElement {
        let servers = browser.servers.as_deref().unwrap_or_default();
        div()
            .id("browser-start")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .px(px(14.))
            .py(px(10.))
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(section_label(t!(cx, "browser-servers")))
            .children(servers.iter().take(MAX_SERVERS).map(|server| {
                let url = format!("http://localhost:{}/", server.port);
                div()
                    .id(("browser-server", server.port as usize))
                    .px(px(8.))
                    .py(px(7.))
                    .rounded(px(7.))
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .cursor_pointer()
                    .hover(|style| style.bg(theme::hover()))
                    .child(
                        svg()
                            .flex_none()
                            .path("icons/globe.svg")
                            .size(px(15.))
                            .text_color(theme::muted()),
                    )
                    .child(
                        div()
                            .flex_1()
                            .text_size(theme::body())
                            .child(format!("localhost:{}", server.port)),
                    )
                    .child(
                        div()
                            .flex_none()
                            .text_size(theme::small())
                            .text_color(theme::faint())
                            .child(server.program.clone()),
                    )
                    .on_click(cx.listener(move |this, _, window, cx| this.browse(&url, window, cx)))
            }))
            .when(servers.is_empty(), |start| {
                start.child(
                    div()
                        .text_size(theme::body())
                        .text_color(theme::muted())
                        .child(if browser.servers.is_none() {
                            t!(cx, "ext-loading")
                        } else {
                            t!(cx, "browser-no-servers")
                        }),
                )
            })
            .child(
                div()
                    .pt(px(10.))
                    .text_size(theme::small())
                    .text_color(theme::faint())
                    .child(t!(cx, "browser-about")),
            )
            .into_any_element()
    }
}

fn bar_button(id: &'static str, icon: &'static str, enabled: bool) -> Stateful<Div> {
    icon_button(id, icon).when(!enabled, |button| button.opacity(0.35).cursor_default())
}

fn render_problem(problem: &Problem, cx: &mut Context<Workspace>) -> AnyElement {
    let (text, open) = match problem {
        Problem::Failed(reason) => (t!(cx, "browser-failed", reason = reason.as_str()), None),
        Problem::Crashed => (t!(cx, "browser-crashed"), None),
        Problem::OtherApp(url) => (
            t!(cx, "browser-other-app", url = url.as_str()),
            Some(url.clone()),
        ),
        Problem::NotShown(url) => (
            t!(cx, "browser-not-shown", url = url.as_str()),
            Some(url.clone()),
        ),
    };
    div()
        .flex_none()
        .mx(px(10.))
        .my(px(6.))
        .p(px(10.))
        .rounded(px(8.))
        .bg(theme::surface())
        .border_1()
        .border_color(theme::border())
        .flex()
        .items_center()
        .gap(px(8.))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_size(theme::small())
                .text_color(theme::text())
                .child(text),
        )
        .children(open.map(|url| {
            button("browser-open-other", t!(cx, "side-files-open"))
                .on_click(move |_, _, cx| cx.open_url(&url))
        }))
        .into_any_element()
}

/// Whether a link leads to a program on this computer, which is what the browser is for.
pub(crate) fn is_local(url: &str) -> bool {
    let Some((scheme, rest)) = url.split_once("://") else {
        return false;
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    // With a name before it, "localhost" can be made to look like the host when it is not.
    !authority.contains('@')
        && (scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https"))
        && is_local_host(host(authority))
}

fn host(authority: &str) -> &str {
    match authority.strip_prefix('[') {
        Some(rest) => rest.split(']').next().unwrap_or_default(),
        None => authority.split(':').next().unwrap_or_default(),
    }
}

fn is_local_host(host: &str) -> bool {
    let host = host.to_ascii_lowercase();
    host == "localhost"
        || host.ends_with(".localhost")
        || host == "::1"
        || host
            .parse::<std::net::Ipv4Addr>()
            .is_ok_and(|address| address.is_loopback() || address.is_unspecified())
}

/// The address meant by what the user typed. Relative files are looked for in `folder`.
fn address(typed: &str, folder: &Path) -> Option<String> {
    let typed = typed.trim();
    if typed.is_empty() {
        return None;
    }
    let lower = typed.to_ascii_lowercase();
    if ["http://", "https://", "file://"]
        .iter()
        .any(|scheme| lower.starts_with(scheme))
        || lower == "about:blank"
    {
        return Some(typed.to_owned());
    }
    let path = match typed.strip_prefix("~/") {
        Some(rest) => std::env::home_dir().map(|home| home.join(rest)),
        None => Some(folder.join(typed)),
    };
    if let Some(path) = path.filter(|path| path.is_file()) {
        return Some(format!("file://{}", path.display()));
    }
    if typed.bytes().all(|byte| byte.is_ascii_digit())
        && typed.parse::<u16>().is_ok_and(|port| port > 1023)
    {
        return Some(format!("http://localhost:{typed}/"));
    }
    let authority = typed.split(['/', '?', '#']).next().unwrap_or_default();
    let name = host(authority);
    if !typed.contains(char::is_whitespace) {
        if is_local_host(name) || name.parse::<std::net::Ipv4Addr>().is_ok() {
            return Some(format!("http://{typed}"));
        }
        let labels: Vec<&str> = name.split('.').collect();
        if labels.len() > 1
            && labels.iter().all(|label| !label.is_empty())
            && !authority.contains('@')
        {
            return Some(format!("https://{typed}"));
        }
    }
    Some(format!("{SEARCH}{}", encoded(typed)))
}

fn encoded(text: &str) -> String {
    use std::fmt::Write as _;
    text.bytes().fold(String::new(), |mut out, byte| {
        if byte.is_ascii_alphanumeric() || b"-._~".contains(&byte) {
            out.push(byte as char);
        } else {
            let _ = write!(out, "%{byte:02X}");
        }
        out
    })
}

/// The servers running in `folder`: programs of the user's that wait for connections and
/// were started there.
fn servers(folder: &Path) -> Vec<Server> {
    // SAFETY: `getuid` cannot fail.
    let user = unsafe { libc::getuid() }.to_string();
    let listening = lsof(&["-nP", "-iTCP", "-sTCP:LISTEN", "-a", "-u", &user, "-Fcn"]);
    let programs = listeners(&listening);
    if programs.is_empty() {
        return Vec::new();
    }
    let pids: Vec<String> = programs.keys().map(u32::to_string).collect();
    let folders = working_folders(&lsof(&["-a", "-d", "cwd", "-p", &pids.join(","), "-Fn"]));
    let real = folder.canonicalize().unwrap_or(folder.to_owned());
    let mut found: BTreeMap<u16, String> = BTreeMap::new();
    for (pid, (program, ports)) in programs {
        if folders
            .get(&pid)
            .is_some_and(|folder| folder.starts_with(&real))
        {
            for port in ports {
                found.entry(port).or_insert_with(|| program.clone());
            }
        }
    }
    found
        .into_iter()
        .map(|(port, program)| Server { port, program })
        .collect()
}

fn lsof(arguments: &[&str]) -> String {
    Command::new("/usr/sbin/lsof")
        .args(arguments)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .map(|output| String::from_utf8_lossy(&output.stdout).into_owned())
        .unwrap_or_default()
}

/// Reads `lsof -Fcn`: a line for each process, its name, then one for each connection.
fn listeners(output: &str) -> BTreeMap<u32, (String, BTreeSet<u16>)> {
    let mut found: BTreeMap<u32, (String, BTreeSet<u16>)> = BTreeMap::new();
    let mut current = None;
    for line in output.lines() {
        let Some((kind, value)) = line.split_at_checked(1) else {
            continue;
        };
        match (kind, current) {
            ("p", _) => current = value.parse().ok(),
            ("c", Some(pid)) => found.entry(pid).or_default().0 = value.to_owned(),
            ("n", Some(pid)) => {
                if let Some(port) = value.rsplit(':').next().and_then(|port| port.parse().ok()) {
                    found.entry(pid).or_default().1.insert(port);
                }
            }
            _ => {}
        }
    }
    found
}

fn working_folders(output: &str) -> BTreeMap<u32, PathBuf> {
    let mut found = BTreeMap::new();
    let mut current = None;
    for line in output.lines() {
        if let Some(pid) = line.strip_prefix('p') {
            current = pid.parse().ok();
        } else if let (Some(folder), Some(pid)) = (line.strip_prefix('n'), current) {
            found.insert(pid, PathBuf::from(folder));
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::path::PathBuf;

    use super::{SEARCH, address, is_local, listeners, servers, working_folders};

    #[test]
    fn typed_addresses() {
        let folder = std::env::temp_dir().join(format!("mansio-browser-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("index.html"), "").unwrap();
        let to = |typed: &str| address(typed, &folder);
        assert_eq!(to("  "), None);
        assert_eq!(to("https://a.b/c d").unwrap(), "https://a.b/c d");
        assert_eq!(to("localhost:5173/x").unwrap(), "http://localhost:5173/x");
        assert_eq!(to("[::1]:80").unwrap(), "http://[::1]:80");
        assert_eq!(to("192.168.1.2:80").unwrap(), "http://192.168.1.2:80");
        assert_eq!(to("5173").unwrap(), "http://localhost:5173/");
        assert_eq!(to("example.com/a?b").unwrap(), "https://example.com/a?b");
        assert_eq!(
            to("rust 语言").unwrap(),
            format!("{SEARCH}rust%20%E8%AF%AD%E8%A8%80")
        );
        assert_eq!(to("why.").unwrap(), format!("{SEARCH}why."));
        assert!(to("index.html").unwrap().starts_with("file:///"));
        std::fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn links_to_this_computer() {
        for url in [
            "http://localhost:3000",
            "https://app.localhost/x",
            "http://127.0.0.1:8080/?q",
            "http://[::1]:5173/",
            "http://0.0.0.0:8000",
        ] {
            assert!(is_local(url), "{url}");
        }
        for url in [
            "https://example.com",
            "http://localhost@example.com",
            "http://localhost.example.com",
            "file:///etc/hosts",
            "localhost",
        ] {
            assert!(!is_local(url), "{url}");
        }
    }

    #[test]
    fn reads_lsof() {
        let output =
            "p10\ncnode\nf23\nn*:5173\nf24\nn[::1]:5174\np11\ncpython3.12\nf3\nn127.0.0.1:8000\n";
        let found = listeners(output);
        assert_eq!(found[&10], ("node".into(), BTreeSet::from([5173, 5174])));
        assert_eq!(found[&11], ("python3.12".into(), BTreeSet::from([8000])));
        let folders = working_folders("p10\nfcwd\nn/a/b c\np11\nfcwd\nn/d\n");
        assert_eq!(folders[&10], PathBuf::from("/a/b c"));
        assert_eq!(folders[&11], PathBuf::from("/d"));
    }

    #[test]
    fn finds_a_server_of_the_folder() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let here = std::env::current_dir().unwrap();
        assert!(servers(&here).iter().any(|server| server.port == port));
        assert!(
            !servers(&here.join("src"))
                .iter()
                .any(|server| server.port == port)
        );
    }
}
