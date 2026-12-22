//! A web page in a view of macOS's own WebKit, for the browser in the side panel.
//!
//! Its cookies and other website data are Mansio's alone: Safari's are not used, and
//! Safari does not see these.

use std::cell::RefCell;
use std::ffi::c_void;
use std::path::Path;
use std::ptr::{self, NonNull};

use block2::{DynBlock, RcBlock};
use futures::channel::{mpsc, oneshot};
use gpui_kit::{App, NativeView, Window};
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, Bool, NSObjectProtocol, ProtocolObject};
use objc2::{DefinedClass as _, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSAlert, NSAlertFirstButtonReturn, NSBitmapImageFileType, NSBitmapImageRep, NSImage,
    NSModalResponse, NSModalResponseOK, NSOpenPanel,
};
use objc2_foundation::{
    NSArray, NSDate, NSDictionary, NSError, NSKeyValueObservingOptions, NSNumber, NSObject,
    NSObjectNSKeyValueObserverRegistration as _, NSPoint, NSRect, NSSize, NSString, NSURL,
    NSURLRequest, ns_string,
};
use objc2_web_kit::{
    WKFrameInfo, WKNavigation, WKNavigationAction, WKNavigationActionPolicy, WKNavigationDelegate,
    WKNavigationResponse, WKNavigationResponsePolicy, WKNavigationType, WKOpenPanelParameters,
    WKSnapshotConfiguration, WKUIDelegate, WKWebView, WKWebViewConfiguration, WKWebsiteDataStore,
    WKWindowFeatures,
};

/// What websites are told besides WebKit's name. Some refuse a browser that does not say
/// which Safari it is like.
const USER_AGENT: &str = concat!(
    "Version/18.6 Safari/605.1.15 Mansio/",
    env!("CARGO_PKG_VERSION")
);

/// The parts of the page's state that [`WebEvent::Changed`] tells of.
const WATCHED: [&str; 6] = [
    "URL",
    "title",
    "loading",
    "estimatedProgress",
    "canGoBack",
    "canGoForward",
];

/// Errors of navigations that something else took the place of. Nothing is wrong then.
const URL_CANCELLED: isize = -999;
const FRAME_LOAD_INTERRUPTED: isize = 102;

#[derive(Debug)]
pub enum WebEvent {
    /// The address, the title or the progress changed.
    Changed,
    /// The page starts to load.
    Started,
    /// The page could not be loaded, and why.
    Failed(String),
    /// The page ended by itself, as when it used too much memory.
    Crashed,
    /// The user clicked a link that another app opens, such as `mailto:`.
    OtherApp(String),
    /// A file that is not shown as a page, such as an archive.
    NotShown(String),
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct PageState {
    pub url: String,
    pub title: String,
    pub loading: bool,
    /// From 0 to 1.
    pub progress: f32,
    pub can_go_back: bool,
    pub can_go_forward: bool,
}

/// The words on the buttons of a page's questions.
pub struct Labels {
    pub ok: String,
    pub cancel: String,
}

struct Ivars {
    events: mpsc::UnboundedSender<WebEvent>,
    labels: Labels,
}

define_class!(
    // SAFETY: `NSObject` has no requirements for its subclasses, and `Delegate` does not
    // implement `Drop`.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = Ivars]
    struct Delegate;

    impl Delegate {
        #[unsafe(method(observeValueForKeyPath:ofObject:change:context:))]
        fn observe(
            &self,
            _key: Option<&NSString>,
            _object: Option<&AnyObject>,
            _change: Option<&AnyObject>,
            _context: *mut c_void,
        ) {
            self.send(WebEvent::Changed);
        }
    }

    unsafe impl NSObjectProtocol for Delegate {}

    unsafe impl WKNavigationDelegate for Delegate {
        #[unsafe(method(webView:decidePolicyForNavigationAction:decisionHandler:))]
        fn decide_action(
            &self,
            _view: &WKWebView,
            action: &WKNavigationAction,
            decide: &DynBlock<dyn Fn(WKNavigationActionPolicy)>,
        ) {
            // SAFETY: Plain getters of a live object, on the main thread.
            let (url, clicked, download) = unsafe {
                (
                    text(action.request().URL().and_then(|url| url.absoluteString())),
                    action.navigationType() == WKNavigationType::LinkActivated,
                    action.shouldPerformDownload(),
                )
            };
            let policy = if download {
                self.send(WebEvent::NotShown(url));
                WKNavigationActionPolicy::Cancel
            } else if is_shown_here(&url) {
                WKNavigationActionPolicy::Allow
            } else {
                // Without a click, a page could start other apps as it likes.
                if clicked {
                    self.send(WebEvent::OtherApp(url));
                }
                WKNavigationActionPolicy::Cancel
            };
            decide.call((policy,));
        }

        #[unsafe(method(webView:decidePolicyForNavigationResponse:decisionHandler:))]
        fn decide_response(
            &self,
            _view: &WKWebView,
            response: &WKNavigationResponse,
            decide: &DynBlock<dyn Fn(WKNavigationResponsePolicy)>,
        ) {
            // SAFETY: As above.
            let (shown, main, url) = unsafe {
                (
                    response.canShowMIMEType(),
                    response.isForMainFrame(),
                    response.response().URL().and_then(|url| url.absoluteString()),
                )
            };
            if !shown && main {
                self.send(WebEvent::NotShown(text(url)));
            }
            decide.call((if shown {
                WKNavigationResponsePolicy::Allow
            } else {
                WKNavigationResponsePolicy::Cancel
            },));
        }

        #[unsafe(method(webView:didStartProvisionalNavigation:))]
        fn started(&self, _view: &WKWebView, _navigation: Option<&WKNavigation>) {
            self.send(WebEvent::Started);
        }

        #[unsafe(method(webView:didFailProvisionalNavigation:withError:))]
        fn failed_to_start(
            &self,
            _view: &WKWebView,
            _navigation: Option<&WKNavigation>,
            error: &NSError,
        ) {
            self.failed(error);
        }

        #[unsafe(method(webView:didFailNavigation:withError:))]
        fn failed_to_finish(
            &self,
            _view: &WKWebView,
            _navigation: Option<&WKNavigation>,
            error: &NSError,
        ) {
            self.failed(error);
        }

        #[unsafe(method(webViewWebContentProcessDidTerminate:))]
        fn crashed(&self, _view: &WKWebView) {
            self.send(WebEvent::Crashed);
        }
    }

    unsafe impl WKUIDelegate for Delegate {
        /// Links that ask for a window of their own open in this one.
        #[unsafe(method_id(webView:createWebViewWithConfiguration:forNavigationAction:windowFeatures:))]
        fn new_window(
            &self,
            view: &WKWebView,
            _configuration: &WKWebViewConfiguration,
            action: &WKNavigationAction,
            _features: &WKWindowFeatures,
        ) -> Option<Retained<WKWebView>> {
            // SAFETY: The request comes from WebKit itself, on the main thread.
            unsafe { view.loadRequest(&action.request()) };
            None
        }

        #[unsafe(method(webView:runJavaScriptAlertPanelWithMessage:initiatedByFrame:completionHandler:))]
        fn alert(
            &self,
            view: &WKWebView,
            message: &NSString,
            _frame: &WKFrameInfo,
            done: &DynBlock<dyn Fn()>,
        ) {
            let done = done.copy();
            self.ask(view, message, false, move |_| done.call(()));
        }

        #[unsafe(method(webView:runJavaScriptConfirmPanelWithMessage:initiatedByFrame:completionHandler:))]
        fn confirm(
            &self,
            view: &WKWebView,
            message: &NSString,
            _frame: &WKFrameInfo,
            done: &DynBlock<dyn Fn(Bool)>,
        ) {
            let done = done.copy();
            self.ask(view, message, true, move |agreed| done.call((Bool::new(agreed),)));
        }

        #[unsafe(method(webView:runOpenPanelWithParameters:initiatedByFrame:completionHandler:))]
        fn choose_files(
            &self,
            view: &WKWebView,
            parameters: &WKOpenPanelParameters,
            _frame: &WKFrameInfo,
            done: &DynBlock<dyn Fn(*mut NSArray<NSURL>)>,
        ) {
            let Some(window) = view.window() else {
                done.call((ptr::null_mut(),));
                return;
            };
            let panel = NSOpenPanel::openPanel(self.mtm());
            // SAFETY: Plain getters of a live object, on the main thread.
            let (several, folders) = unsafe {
                (
                    parameters.allowsMultipleSelection(),
                    parameters.allowsDirectories(),
                )
            };
            panel.setAllowsMultipleSelection(several);
            panel.setCanChooseDirectories(folders);
            let done = done.copy();
            let chosen = panel.clone();
            let handler = RcBlock::new(move |answer: NSModalResponse| {
                let files = (answer == NSModalResponseOK).then(|| chosen.URLs());
                let files = files.as_deref().map_or(ptr::null(), ptr::from_ref);
                done.call((files.cast_mut(),));
            });
            panel.beginSheetModalForWindow_completionHandler(&window, &handler);
        }
    }
);

impl Delegate {
    fn new(ivars: Ivars, main_thread: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(main_thread).set_ivars(ivars);
        // SAFETY: `NSObject`'s `init` takes nothing and has no requirements.
        unsafe { msg_send![super(this), init] }
    }

    fn send(&self, event: WebEvent) {
        // The browser is being closed when nobody listens any more.
        let _ = self.ivars().events.unbounded_send(event);
    }

    fn failed(&self, error: &NSError) {
        if !matches!(error.code(), URL_CANCELLED | FRAME_LOAD_INTERRUPTED) {
            self.send(WebEvent::Failed(error.localizedDescription().to_string()));
        }
    }

    /// Shows what the page says on a sheet, with a way to refuse if `refusable`.
    fn ask(
        &self,
        view: &WKWebView,
        message: &NSString,
        refusable: bool,
        done: impl Fn(bool) + 'static,
    ) {
        let Some(window) = view.window() else {
            done(false);
            return;
        };
        let alert = NSAlert::new(self.mtm());
        // SAFETY: A plain getter of a live object, on the main thread.
        let host = unsafe { view.URL() }.and_then(|url| url.host());
        alert.setMessageText(&host.unwrap_or_else(|| NSString::from_str("Mansio")));
        alert.setInformativeText(message);
        alert.addButtonWithTitle(&NSString::from_str(&self.ivars().labels.ok));
        if refusable {
            alert.addButtonWithTitle(&NSString::from_str(&self.ivars().labels.cancel));
        }
        let handler =
            RcBlock::new(move |answer: NSModalResponse| done(answer == NSAlertFirstButtonReturn));
        alert.beginSheetModalForWindow_completionHandler(&window, Some(&handler));
    }
}

fn text(string: Option<Retained<NSString>>) -> String {
    string.map(|string| string.to_string()).unwrap_or_default()
}

/// Whether an address is a page's, rather than one another app opens.
fn is_shown_here(url: &str) -> bool {
    let scheme = url.split(':').next().unwrap_or_default();
    ["http", "https", "about", "blob", "data", "file"]
        .iter()
        .any(|known| scheme.eq_ignore_ascii_case(known))
}

pub struct WebView {
    view: Retained<WKWebView>,
    /// The view holds it weakly.
    delegate: Retained<Delegate>,
}

impl WebView {
    /// Makes an empty page in `window`. Its events go to `events`.
    pub fn new(
        events: mpsc::UnboundedSender<WebEvent>,
        labels: Labels,
        window: &mut Window,
        cx: &mut App,
    ) -> anyhow::Result<(Self, NativeView)> {
        let main_thread =
            MainThreadMarker::new().ok_or_else(|| anyhow::anyhow!("not on the main thread"))?;
        let delegate = Delegate::new(Ivars { events, labels }, main_thread);
        let frame = NSRect::new(NSPoint::new(0., 0.), NSSize::new(400., 600.));
        // SAFETY: WebKit's classes used as documented, on the main thread. The key set on
        // the preferences is the one that adds "Inspect Element" to the page's menu, and
        // takes a boolean number.
        let view = unsafe {
            let configuration = WKWebViewConfiguration::new(main_thread);
            configuration.setApplicationNameForUserAgent(Some(&NSString::from_str(USER_AGENT)));
            let preferences = configuration.preferences();
            let _: () = msg_send![
                &*preferences,
                setValue: &*NSNumber::new_bool(true),
                forKey: ns_string!("developerExtrasEnabled")
            ];
            let view = WKWebView::initWithFrame_configuration(
                WKWebView::alloc(main_thread),
                frame,
                &configuration,
            );
            view.setNavigationDelegate(Some(ProtocolObject::from_ref(&*delegate)));
            view.setUIDelegate(Some(ProtocolObject::from_ref(&*delegate)));
            view.setAllowsBackForwardNavigationGestures(true);
            // Since macOS 13.3, only pages that say so can be looked at with Safari's tools.
            if view.respondsToSelector(sel!(setInspectable:)) {
                view.setInspectable(true);
            }
            for key in WATCHED {
                view.addObserver_forKeyPath_options_context(
                    &delegate,
                    &NSString::from_str(key),
                    NSKeyValueObservingOptions::New,
                    ptr::null_mut(),
                );
            }
            view
        };
        let this = Self { view, delegate };
        // SAFETY: The pointer is that of a live view that is in no window yet.
        let native =
            unsafe { NativeView::new(NonNull::from(&*this.view).cast::<c_void>(), window, cx) }?;
        Ok((this, native))
    }

    /// Goes to `url`. Files may use others in `folder`.
    pub fn load(&self, url: &str, folder: Option<&Path>) {
        // SAFETY: WebKit's methods used as documented, on the main thread.
        unsafe {
            if let Some(path) = url.strip_prefix("file://") {
                let file = NSURL::fileURLWithPath(&NSString::from_str(path));
                let folder = folder
                    .filter(|folder| Path::new(path).starts_with(folder))
                    .or_else(|| Path::new(path).parent())
                    .unwrap_or(Path::new(path));
                let folder = NSURL::fileURLWithPath_isDirectory(
                    &NSString::from_str(&folder.to_string_lossy()),
                    true,
                );
                self.view
                    .loadFileURL_allowingReadAccessToURL(&file, &folder);
            } else if let Some(url) = NSURL::URLWithString(&NSString::from_str(url)) {
                self.view.loadRequest(&NSURLRequest::requestWithURL(&url));
            } else {
                self.delegate.send(WebEvent::Failed(url.to_owned()));
            }
        }
    }

    pub fn go_back(&self) {
        // SAFETY: As in `load`; so are the methods below.
        unsafe { self.view.goBack() };
    }

    pub fn go_forward(&self) {
        unsafe { self.view.goForward() };
    }

    pub fn reload(&self) {
        unsafe { self.view.reload() };
    }

    pub fn stop(&self) {
        unsafe { self.view.stopLoading() };
    }

    pub fn state(&self) -> PageState {
        unsafe {
            PageState {
                url: text(self.view.URL().and_then(|url| url.absoluteString())),
                title: text(self.view.title()),
                loading: self.view.isLoading(),
                progress: self.view.estimatedProgress() as f32,
                can_go_back: self.view.canGoBack(),
                can_go_forward: self.view.canGoForward(),
            }
        }
    }

    /// A picture of the part of the page in view, as a PNG file. Nothing arrives when there
    /// is none.
    pub fn screenshot(&self) -> oneshot::Receiver<Vec<u8>> {
        let (sender, receiver) = oneshot::channel();
        let sender = RefCell::new(Some(sender));
        let handler = RcBlock::new(move |image: *mut NSImage, _error: *mut NSError| {
            // SAFETY: WebKit passes an image or null.
            let png = unsafe { image.as_ref() }.and_then(png);
            if let (Some(png), Some(sender)) = (png, sender.take()) {
                let _ = sender.send(png);
            }
        });
        unsafe {
            let configuration = WKSnapshotConfiguration::new(self.view.mtm());
            self.view
                .takeSnapshotWithConfiguration_completionHandler(Some(&configuration), &handler);
        }
        receiver
    }
}

impl Drop for WebView {
    fn drop(&mut self) {
        // SAFETY: These are the observers added in `new`, removed once.
        unsafe {
            self.view.stopLoading();
            self.view.setNavigationDelegate(None);
            self.view.setUIDelegate(None);
            for key in WATCHED {
                self.view
                    .removeObserver_forKeyPath(&self.delegate, &NSString::from_str(key));
            }
        }
    }
}

fn png(image: &NSImage) -> Option<Vec<u8>> {
    let bitmap = NSBitmapImageRep::imageRepWithData(&*image.TIFFRepresentation()?)?;
    // SAFETY: No properties are given, so none has the wrong type.
    let data = unsafe {
        bitmap.representationUsingType_properties(NSBitmapImageFileType::PNG, &NSDictionary::new())
    }?;
    Some(data.to_vec())
}

/// Removes the cookies and everything else websites stored in Mansio.
pub fn forget_websites() -> oneshot::Receiver<()> {
    let (sender, receiver) = oneshot::channel();
    let Some(main_thread) = MainThreadMarker::new() else {
        return receiver;
    };
    let sender = RefCell::new(Some(sender));
    let handler = RcBlock::new(move || {
        if let Some(sender) = sender.take() {
            let _ = sender.send(());
        }
    });
    // SAFETY: WebKit's methods used as documented, on the main thread.
    unsafe {
        WKWebsiteDataStore::defaultDataStore(main_thread)
            .removeDataOfTypes_modifiedSince_completionHandler(
                &WKWebsiteDataStore::allWebsiteDataTypes(main_thread),
                &NSDate::distantPast(),
                &handler,
            );
    }
    receiver
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pages_are_told_from_what_other_apps_open() {
        for url in [
            "http://localhost:5173/",
            "HTTPS://example.com",
            "about:blank",
            "file:///a",
        ] {
            assert!(is_shown_here(url), "{url}");
        }
        for url in [
            "mailto:someone@example.com",
            "vscode://file/a",
            "javascript:1",
            "",
        ] {
            assert!(!is_shown_here(url), "{url}");
        }
    }
}
