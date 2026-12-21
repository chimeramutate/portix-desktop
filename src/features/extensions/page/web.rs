//! A web page inside a view: the system's web view (WKWebView, WebView2, or
//! WebKitGTK on X11) laid over the place the page leaves for it. GPUI cannot
//! draw over a native view, so it is hidden whenever the place is not drawn
//! or something is open over the page. Built without the `webview` feature
//! (the AppImage), the page says it cannot be shown here.

use std::cell::RefCell;
#[cfg(feature = "webview")]
use std::collections::HashMap;
#[cfg(feature = "webview")]
use std::hash::{DefaultHasher, Hash, Hasher};
use std::rc::Rc;

use portix_ui::{Palette, gpui};
use gpui::{AnyElement, div, prelude::*, rgb};
#[cfg(feature = "webview")]
use gpui::{Bounds, Pixels, Window, canvas, px};
#[cfg(feature = "webview")]
use wry::dpi::{PhysicalPosition, PhysicalSize};
#[cfg(feature = "webview")]
use wry::{NewWindowResponse, Rect, WebContext, WebView, WebViewBuilder};
use portix_extension::manifest::Capability;
#[cfg(feature = "webview")]
use portix_extension::manifest::{ANY_ORIGIN, may_connect};

use super::Key;

#[cfg(feature = "webview")]
struct Web {
    view: WebView,
    _context: WebContext,
    capabilities: Vec<Capability>,
    /// The hash of the HTML it shows, so a redraw with the same page does not reload it.
    html: u64,
    /// Where it sits on screen, in device pixels (as `Pixels`); None while hidden.
    placed: Option<Bounds<Pixels>>,
    /// Where this frame drew its place, if it did.
    wanted: Option<Bounds<Pixels>>,
}

#[derive(Default)]
struct State {
    #[cfg(feature = "webview")]
    webs: HashMap<Key, Web>,
    /// A page that could not be shown, by its hash, and why: said in its place until the page changes.
    #[cfg(feature = "webview")]
    failed: HashMap<Key, (u64, String)>,
    #[cfg(all(feature = "webview", target_os = "linux"))]
    pumping: bool,
}

/// The web views of every view, kept across redraws.
#[derive(Clone, Default)]
#[cfg_attr(not(feature = "webview"), allow(dead_code))]
pub(super) struct Webs(Rc<RefCell<State>>);

impl Webs {
    /// Drops the web views of views that no longer show one.
    pub fn retain(&self, mut keep: impl FnMut(&Key) -> bool) {
        #[cfg(feature = "webview")]
        {
            let mut s = self.0.borrow_mut();
            s.failed.retain(|k, _| keep(k));
            s.webs.retain(|k, _| keep(k));
        }
        #[cfg(not(feature = "webview"))]
        let _ = &mut keep;
    }

    /// The place a page is drawn in: `height` tall, or the height left.
    pub fn element(&self, key: &Key, html: &str, base: Option<&str>, height: Option<f32>, capabilities: &[Capability], p: &'static Palette) -> AnyElement {
        let note = |why: String| div().text_xs().text_color(rgb(p.muted)).child(why).into_any_element();
        #[cfg(not(feature = "webview"))]
        {
            let _ = (key, html, base, height, capabilities);
            note("This build of Portix cannot show the page here.".into())
        }
        #[cfg(feature = "webview")]
        {
            let html = secure_html(html, capabilities);
            let html = base.map_or_else(|| html.to_owned(), |b| with_base(&html, b));
            let hash = hash(&html);
            if let Some((_, why)) = self.0.borrow().failed.get(key).filter(|(h, _)| *h == hash) {
                return note(why.clone());
            }
            self.place(key.clone(), html, hash, height, capabilities.to_vec())
        }
    }

    #[cfg(feature = "webview")]
    fn place(&self, key: Key, html: String, hash: u64, height: Option<f32>, capabilities: Vec<Capability>) -> AnyElement {
        let state = self.0.clone();
        let place = canvas(|_, _, _| {}, move |bounds, _, window, cx| {
            let fail = |state: &RefCell<State>, why: String, window: &mut Window| {
                state.borrow_mut().failed.insert(key.clone(), (hash, why));
                window.refresh();
            };
            let policy_changed = state.borrow().webs.get(&key).is_some_and(|web| web.capabilities != capabilities);
            if !state.borrow().webs.contains_key(&key) || policy_changed {
                // Not borrowed while it is made: WebView2 runs the window's messages meanwhile.
                match make(&html, &capabilities, window) {
                    Ok((view, context)) => drop(state.borrow_mut().webs.insert(key.clone(), Web { view, _context: context, capabilities: capabilities.clone(), html: hash, placed: None, wanted: None })),
                    Err(e) => return fail(&state, e, window),
                }
                #[cfg(target_os = "linux")]
                if !std::mem::replace(&mut state.borrow_mut().pumping, true) {
                    pump(state.clone(), cx);
                }
            }
            #[cfg(not(target_os = "linux"))]
            let _ = cx; // GTK's loop is the only thing that needs the app.
            let mut s = state.borrow_mut();
            let web = s.webs.get_mut(&key).expect("made above");
            if web.html != hash {
                web.html = hash;
                // Such as a page over WebView2's 2 MB: said, not left blank.
                if let Err(e) = web.view.load_html(&html) {
                    drop(s);
                    return fail(&state, format!("The page cannot be shown here: {e}."), window);
                }
            }
            // A part scrolled out of its pane is cut off, not drawn over what is beside it.
            let shown = window.content_mask().bounds.intersect(&bounds);
            // Device pixels: gpui's scale has the UI zoom in it, and X11's may be fractional where GTK's is whole.
            let scale = window.scale_factor();
            web.wanted = (shown.size.width > px(1.) && shown.size.height > px(1.)).then(|| shown.scale(scale).map(|v| px(f64::from(v) as f32)));
        })
        .size_full();
        div().w_full().map(|d| match height {
            Some(h) => d.h(px(h.clamp(16., 4096.))),
            None => d.flex_1().min_h(px(240.)),
        }).child(place).into_any_element()
    }

    /// Drawn last in the window: puts each web view where its place was drawn
    /// this frame, and hides the rest, or all of them while `covered`.
    pub fn sync(&self, covered: bool) -> impl IntoElement + use<> {
        #[cfg(not(feature = "webview"))]
        let _ = covered;
        #[cfg(feature = "webview")]
        let state = self.0.clone();
        #[cfg(feature = "webview")]
        return canvas(|_, _, _| {}, move |_, _, _, _| {
            for web in state.borrow_mut().webs.values_mut() {
                match web.wanted.take().filter(|_| !covered) {
                    Some(b) if web.placed != Some(b) => {
                        let rect = Rect { position: PhysicalPosition::new(f32::from(b.origin.x), f32::from(b.origin.y)).into(), size: PhysicalSize::new(f32::from(b.size.width), f32::from(b.size.height)).into() };
                        let _ = web.view.set_bounds(rect);
                        if web.placed.is_none() {
                            let _ = web.view.set_visible(true);
                        }
                        web.placed = Some(b);
                    }
                    Some(_) => {}
                    None if web.placed.take().is_some() => drop(web.view.set_visible(false)),
                    None => {}
                }
            }
        })
        .absolute()
        .size_0()
        .into_any_element();
        #[cfg(not(feature = "webview"))]
        div().into_any_element()
    }
}

#[cfg(feature = "webview")]
fn hash(s: &str) -> u64 {
    let mut h = DefaultHasher::new();
    s.hash(&mut h);
    h.finish()
}

#[cfg(feature = "webview")]
/// `html` with a `<base>` to `base` in its head, unless it has one.
fn with_base(html: &str, base: &str) -> String {
    let lower = html.to_ascii_lowercase();
    if lower.contains("<base") {
        return html.to_owned();
    }
    let tag = format!("<base href=\"{}\">", base.replace('"', "%22"));
    match lower.find("<head").and_then(|at| html[at..].find('>').map(|end| at + end + 1)) {
        Some(at) => format!("{}{tag}{}", &html[..at], &html[at..]),
        None => format!("{tag}{html}"),
    }
}

/// A web view in `window`, hidden until placed, showing `html`.
#[cfg(feature = "webview")]
fn make(html: &str, capabilities: &[Capability], window: &Window) -> Result<(WebView, WebContext), String> {
    // WebView2 keeps its data beside the exe unless told; that may be read-only.
    // Its cookies and storage are this user's alone, never a folder on a shared /tmp.
    let data = crate::infra::sftp::open_copies::private_dir("portix-webview").map_err(|e| format!("This page is not shown: {e}, so another account may be able to read it. Delete that folder, then open the page again."))?;
    let mut context = WebContext::new(Some(data));
    let new_window_allowed = capabilities.to_vec();
    let builder = WebViewBuilder::new_with_web_context(&mut context)
        .with_html(html)
        .with_visible(false)
        // Only the page's own load: a document from elsewhere would not carry the CSP.
        // WebView2 may report its HTML as a data: URL, so that is allowed too.
        .with_navigation_handler(|url| ["about:", "data:", "blob:"].iter().any(|s| url.get(..s.len()).is_some_and(|u| u.eq_ignore_ascii_case(s))))
        // A link that opens a new window goes to the system's browser only when
        // its origin is one the extension asked Portix to allow.
        .with_new_window_req_handler(move |url, _| {
            if may_connect(&new_window_allowed, url.as_str()) {
                let _ = crate::infra::sftp::apps::open_url(&url);
            }
            NewWindowResponse::Deny
        });
    #[cfg(target_os = "linux")]
    let view = builder.build_as_child(&linux::parent(window)?);
    #[cfg(not(target_os = "linux"))]
    let view = builder.build_as_child(window);
    let view = view.map_err(|e| format!("The page cannot be shown here: {e}."))?;
    Ok((view, context))
}

#[cfg(feature = "webview")]
/// A CSP that lets the page reach only the extension's `network` origins;
/// with none it reaches nothing off-device.
#[cfg(feature = "webview")]
fn policy(capabilities: &[Capability]) -> String {
    let origins = capabilities.iter().filter_map(|cap| match cap {
        Capability::Network(origin) if origin == ANY_ORIGIN => Some("*"),
        Capability::Network(origin) => Some(origin.as_str()),
        _ => None,
    }).collect::<Vec<_>>().join(" ");
    let connect = if origins.is_empty() { "'none'" } else { origins.as_str() };
    format!("default-src 'none'; img-src data: {origins}; media-src data: {origins}; font-src data: {origins}; style-src 'unsafe-inline' {origins}; script-src 'unsafe-inline' {origins}; connect-src {connect}; form-action 'none'; frame-src 'none'; object-src 'none'")
}

#[cfg(feature = "webview")]
fn secure_html(html: &str, capabilities: &[Capability]) -> String {
    let policy = policy(capabilities);
    let meta = format!("<meta http-equiv=\"Content-Security-Policy\" content=\"{}\">", policy.replace('&', "&amp;").replace('"', "&quot;"));
    // Place it before every extension-controlled tag so even an early script
    // is covered. Keep a leading doctype first so standards mode is preserved.
    let lower = html.to_ascii_lowercase();
    let at = lower.find("<!doctype").and_then(|start| html[start..].find('>').map(|end| start + end + 1)).unwrap_or(0);
    format!("{}{meta}{}", &html[..at], &html[at..])
}

/// GTK's events, run on Portix's own loop while any web view is open.
#[cfg(all(feature = "webview", target_os = "linux"))]
fn pump(state: Rc<RefCell<State>>, cx: &mut gpui::App) {
    cx.spawn(async move |cx| {
        loop {
            cx.background_executor().timer(std::time::Duration::from_millis(16)).await;
            while gtk::events_pending() {
                gtk::main_iteration_do(false);
            }
            let mut s = state.borrow_mut();
            if s.webs.is_empty() {
                s.pumping = false;
                break;
            }
        }
    })
    .detach();
}

#[cfg(all(feature = "webview", target_os = "linux"))]
mod linux {
    use std::num::NonZero;

    use wry::raw_window_handle::{HandleError, HasWindowHandle, RawWindowHandle, WindowHandle, XlibWindowHandle};

    use super::Window;

    /// The X11 window wry places its view in. gpui hands out an XCB handle;
    /// wry takes Xlib's, which names the same window.
    pub struct Parent(std::ffi::c_ulong);

    impl HasWindowHandle for Parent {
        fn window_handle(&self) -> Result<WindowHandle<'_>, HandleError> {
            // SAFETY: the window outlives this borrow; it is the one being drawn.
            Ok(unsafe { WindowHandle::borrow_raw(RawWindowHandle::Xlib(XlibWindowHandle::new(self.0))) })
        }
    }

    // ponytail: WebKitGTK child views need X11; on Wayland the page says so and its Open button is the way.
    // Upgrade path: a GTK window of our own over gpui's, or a web view drawn into a texture.
    pub fn parent(window: &Window) -> Result<Parent, String> {
        let id = match HasWindowHandle::window_handle(window).map(|h| h.as_raw()) {
            Ok(RawWindowHandle::Xcb(h)) => NonZero::get(h.window) as std::ffi::c_ulong,
            Ok(RawWindowHandle::Xlib(h)) => h.window,
            _ => return Err("The page shows here only when Portix runs on X11, not Wayland.".into()),
        };
        thread_local!(static STARTED: Result<(), String> = {
            // WebKitGTK must share gpui's X server, even under a Wayland session.
            gtk::gdk::set_allowed_backends("x11");
            gtk::init().map_err(|e| format!("The page cannot be shown here: GTK did not start ({e})."))
        });
        STARTED.with(Clone::clone)?;
        Ok(Parent(id))
    }
}

#[cfg(all(test, feature = "webview"))]
mod tests {
    use super::*;

    #[test]
    fn a_base_goes_in_the_head_once() {
        assert_eq!(with_base("<html><head><title>x</title></head></html>", "https://a.b/c"), "<html><head><base href=\"https://a.b/c\"><title>x</title></head></html>");
        assert_eq!(with_base("<p>hi</p>", "https://a.b/"), "<base href=\"https://a.b/\"><p>hi</p>");
        assert_eq!(with_base("<head><BASE href=x></head>", "https://a.b/"), "<head><BASE href=x></head>");
    }

    #[test]
    fn csp_denies_network_without_a_capability() {
        let none = policy(&[Capability::Storage]);
        assert!(none.contains("connect-src 'none'") && none.contains("default-src 'none'") && none.contains("form-action 'none'"), "{none}");
        assert!(!none.contains("http"), "{none}");
        let one = policy(&[Capability::Network("https://api.example.com".into())]);
        assert!(one.contains("connect-src https://api.example.com;"), "{one}");
        assert!(policy(&[Capability::Network(ANY_ORIGIN.into())]).contains("connect-src *;"));
    }

    #[test]
    fn the_csp_comes_before_the_page() {
        let out = secure_html("<!DOCTYPE html><html><head><script>x()</script>", &[]);
        assert!(out.starts_with("<!DOCTYPE html><meta http-equiv=\"Content-Security-Policy\""), "{out}");
        assert!(out.find("Content-Security-Policy").unwrap() < out.find("<script>").unwrap());
    }
}
