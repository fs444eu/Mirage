//! Mirage: a minimal private browser on the system web engine
//! (WebView2 on Windows, WebKitGTK on Linux, Android System WebView).
//!
//! What it never does:
//! - tell a site that you left its tab: `stealth.js` runs in every frame before the page and
//!   answers the Page Visibility API, focus / blur, pagehide / freeze, exit-intent mouse
//!   events, the visibility-state timeline and exit beacons as "still here";
//! - hide inactive tabs from the engine: on the desktop they are parked outside the window
//!   instead, so the engine itself keeps them visible and unthrottled;
//! - keep anything: private (InPrivate / ephemeral) sessions in a throw-away data folder,
//!   no history, no telemetry, no permissions, HTTPS by default. The one exception is opt-in:
//!   "keep cookies" keeps cookies and site storage (so logins survive), never the rest.

use std::borrow::Cow;
use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use serde_json::{Value, json};
use tao::event_loop::EventLoopProxy;
use wry::http::{Request, Response, header::CONTENT_TYPE};
use wry::{NewWindowResponse, PageLoadEvent, PermissionResponse, WebViewBuilder};

pub(crate) const STEALTH: &str = include_str!("stealth.js");
const UI: &str = include_str!("ui.html");
const SEARCH: &str = "https://duckduckgo.com/?q=";
const UI_CSP: &str = "default-src 'none'; style-src 'unsafe-inline'; script-src 'unsafe-inline'; \
                      img-src data:; form-action https://duckduckgo.com; frame-ancestors 'none'";

/// Everything the web views report back to the event loop.
#[derive(Debug)]
pub enum UserEvent {
    /// A message from Mirage's own UI page.
    Ui(String),
    Title(u32, String),
    /// Tab, finished?, URL.
    Load(u32, bool, String),
    /// A page asked for a new window: it becomes a new tab.
    Open(String),
    /// A plain-http navigation, retried over https.
    Upgrade(u32, String),
    /// A tracker request of this tab was blocked.
    Blocked(u32),
    /// Android: the stored "keep cookies" switch, read from MainActivity at start.
    #[cfg_attr(not(target_os = "android"), allow(dead_code))]
    Keep(bool),
    /// Android: the stored look ("expressive" or "classic") and the phone's Material You
    /// colours as JSON ({"light": {role: "#rrggbb"}, "dark": {...}}), or "" before Android 12.
    #[cfg_attr(not(target_os = "android"), allow(dead_code))]
    Look(String, String),
}

/// Desktop: this run keeps cookies in a lasting profile instead of a private session.
/// Decided once at start (the engine's profile cannot change while it runs).
pub(crate) static KEEP_COOKIES: AtomicBool = AtomicBool::new(false);

// ---------------------------------------------------------------------------
//  URLs
// ---------------------------------------------------------------------------

/// Address of one of Mirage's own pages ("bar", "new" or "" for the Android home).
/// WebView2 and Android serve custom protocols as https://<scheme>.<host>/.
pub fn ui_url(page: &str) -> String {
    if cfg!(any(windows, target_os = "android")) {
        format!("https://mirage.home/{page}")
    } else {
        format!("mirage://home/{page}")
    }
}

pub fn is_ui(url: &str) -> bool {
    url.starts_with("https://mirage.home/") || url.starts_with("mirage://home/")
}

fn from_ui<T>(req: &Request<T>) -> bool {
    let uri = req.uri();
    matches!((uri.scheme_str(), uri.host()), (Some("https"), Some("mirage.home")) | (Some("mirage"), Some("home")))
}

/// Host of an http(s) URL, without user info and port.
fn host(url: &str) -> &str {
    let rest = url.split_once("://").map_or(url, |(_, r)| r);
    let auth = rest.split(['/', '?', '#']).next().unwrap_or("");
    let auth = auth.rsplit_once('@').map_or(auth, |(_, h)| h);
    if auth.starts_with('[') {
        return auth.split_inclusive(']').next().unwrap_or(auth);
    }
    auth.split(':').next().unwrap_or(auth)
}

/// Hosts that may stay on plain http: this machine and the local network.
fn is_local(h: &str) -> bool {
    h == "localhost" || h.ends_with(".localhost") || h.ends_with(".local") || h == "[::1]"
        || h.starts_with("127.") || h.starts_with("10.") || h.starts_with("192.168.")
        || h.strip_prefix("172.").and_then(|r| r.split('.').next()?.parse::<u8>().ok())
            .is_some_and(|n| (16..32).contains(&n))
}

fn encode(q: &str) -> String {
    q.bytes().map(|b| match b {
        b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => (b as char).to_string(),
        b' ' => "+".into(),
        _ => format!("%{b:02X}"),
    }).collect()
}

/// Phone keyboards put a space after every dot ("youtube. com"): when that is the only
/// whitespace and the result ends in a lowercase TLD, it was an address, not a search.
fn unspace(s: &str) -> Option<String> {
    if !s.contains(". ") {
        return None;
    }
    let t = s.replace(". ", ".");
    let tld = host(&t).rsplit('.').next().unwrap_or("");
    let tld_ok = (2..=24).contains(&tld.len()) && tld.bytes().all(|b| b.is_ascii_lowercase());
    (!t.contains(char::is_whitespace) && tld_ok).then_some(t)
}

/// What the address bar typed means: a URL (https unless http:// is written out) or a search.
/// An explicit http:// lets that host stay on http.
pub fn resolve(input: &str, http_ok: &Mutex<HashSet<String>>) -> String {
    let joined = unspace(input.trim());
    let s = joined.as_deref().unwrap_or(input.trim());
    let lower = s.to_ascii_lowercase();
    if lower.starts_with("http://") {
        http_ok.lock().unwrap().insert(host(s).to_ascii_lowercase());
        return s.into();
    }
    if lower.starts_with("https://") || lower.starts_with("about:") {
        return s.into();
    }
    let h = host(s);
    let looks_like_host = !s.contains(char::is_whitespace)
        && (h.contains('.') || h == "localhost" || h.starts_with('['))
        && !h.starts_with('.') && !h.ends_with('.');
    if looks_like_host {
        if is_local(&h.to_ascii_lowercase()) { format!("http://{s}") } else { format!("https://{s}") }
    } else {
        format!("{SEARCH}{}", encode(s))
    }
}

// ---------------------------------------------------------------------------
//  Web view setup shared by every platform
// ---------------------------------------------------------------------------

/// Mirage's own pages, served from memory with a strict CSP.
/// The system accent colour ("#rrggbb": GTK theme on Linux, Windows accent), set once at start.
/// Mirage's pages build their Material / Fluent colours from it (<html data-accent>).
pub(crate) static ACCENT: std::sync::OnceLock<String> = std::sync::OnceLock::new();

fn serve_ui(_id: wry::WebViewId, _req: Request<Vec<u8>>) -> Response<Cow<'static, [u8]>> {
    let body: Cow<'static, [u8]> = match ACCENT.get() {
        Some(a) => Cow::Owned(UI.replacen("<html>", &format!("<html data-accent=\"{a}\">"), 1).into_bytes()),
        None => Cow::Borrowed(UI.as_bytes()),
    };
    Response::builder()
        .header(CONTENT_TYPE, "text/html; charset=utf-8")
        .header("Content-Security-Policy", UI_CSP)
        .header("Cache-Control", "no-store")
        .body(body)
        .unwrap()
}

/// Settings every web view gets: private session, Mirage's pages, no devtools, no zoom keys.
fn base(b: WebViewBuilder<'_>) -> WebViewBuilder<'_> {
    let b = b
        .with_incognito(!KEEP_COOKIES.load(Ordering::Relaxed))
        .with_devtools(cfg!(debug_assertions))
        .with_autoplay(false)
        .with_custom_protocol("mirage".into(), serve_ui)
        .with_permission_handler(|_| PermissionResponse::Deny);
    #[cfg(windows)]
    let b = {
        use wry::WebViewBuilderExtWindows;
        b.with_https_scheme(true).with_additional_browser_args(concat!(
            // wry's defaults (no mini menu, no SmartScreen URL lookups), plus: never compute
            // window occlusion, so a covered or parked view is never reported hidden.
            "--disable-features=msWebOOUI,msPdfOOUI,msSmartScreenProtection,CalculateNativeWinOcclusion ",
            "--disable-backgrounding-occluded-windows --disable-renderer-backgrounding ",
            "--disable-background-timer-throttling --no-pings --disable-domain-reliability ",
            "--disable-breakpad",
        ))
    };
    #[cfg(target_os = "android")]
    let b = {
        use wry::WebViewBuilderExtAndroid;
        b.with_https_scheme(true)
    };
    b
}

/// A web view that shows sites: the stealth script, HTTPS upgrades, scheme filter,
/// pop-ups turned into tabs, title / load reports.
fn content<'a>(
    b: WebViewBuilder<'a>,
    id: u32,
    proxy: &EventLoopProxy<UserEvent>,
    http_ok: &Arc<Mutex<HashSet<String>>>,
) -> WebViewBuilder<'a> {
    let (p1, p2, p3, p4) = (proxy.clone(), proxy.clone(), proxy.clone(), proxy.clone());
    let http_ok = http_ok.clone();
    // Android adds the stealth script itself, so it can be switched off (see mobile.rs).
    let b = if cfg!(target_os = "android") { base(b) } else { base(b).with_initialization_script_for_main_only(STEALTH, false) };
    b
        .with_navigation_handler(move |url| {
            let lower = url.to_ascii_lowercase();
            if lower.starts_with("https://") || is_ui(&url)
                || ["about:", "blob:", "data:"].iter().any(|s| lower.starts_with(s)) {
                return true;
            }
            if lower.starts_with("http://") {
                let h = host(&url).to_ascii_lowercase();
                if is_local(&h) || http_ok.lock().unwrap().contains(&h) {
                    return true;
                }
                let _ = p1.send_event(UserEvent::Upgrade(id, format!("https://{}", &url[7..])));
            }
            // file:, javascript:, mailto:, app links and every other scheme stay closed.
            false
        })
        .with_new_window_req_handler(move |url, _| {
            let _ = p2.send_event(UserEvent::Open(url));
            NewWindowResponse::Deny
        })
        .with_document_title_changed_handler(move |t| {
            let _ = p3.send_event(UserEvent::Title(id, t));
        })
        .with_on_page_load_handler(move |e, url| {
            let _ = p4.send_event(UserEvent::Load(id, matches!(e, PageLoadEvent::Finished), url));
        })
}

/// Handler for messages from Mirage's own page; anything posted by another origin is dropped.
fn ui_ipc<'a>(b: WebViewBuilder<'a>, proxy: &EventLoopProxy<UserEvent>) -> WebViewBuilder<'a> {
    let proxy = proxy.clone();
    b.with_ipc_handler(move |req: Request<String>| {
        if from_ui(&req) {
            let _ = proxy.send_event(UserEvent::Ui(req.into_body()));
        }
    })
}

/// A message from the UI: {"cmd": ..., "id"?, "input"?, "step"?}.
#[cfg_attr(target_os = "android", allow(dead_code))]
struct Cmd {
    cmd: String,
    id: u32,
    input: String,
    step: i64,
}

fn parse(msg: &str) -> Option<Cmd> {
    let v: Value = serde_json::from_str(msg).ok()?;
    Some(Cmd {
        cmd: v["cmd"].as_str()?.to_string(),
        id: v["id"].as_u64().unwrap_or(0) as u32,
        input: v["input"].as_str().unwrap_or("").to_string(),
        step: v["step"].as_i64().unwrap_or(1),
    })
}

/// The window icon: Mirage's logo (a crossed-out eye on a black rounded square), drawn
/// 4x supersampled from the same geometry as the SVG in ui.html (256 x 256 units).
#[cfg_attr(target_os = "android", allow(dead_code))]
fn icon_rgba(size: u32) -> Vec<u8> {
    const K: u32 = 4;
    let lens_r = 101.55_f64;
    let seg = |px: f64, py: f64, (ax, ay): (f64, f64), (bx, by): (f64, f64)| {
        let (dx, dy) = (bx - ax, by - ay);
        let t = (((px - ax) * dx + (py - ay) * dy) / (dx * dx + dy * dy)).clamp(0.0, 1.0);
        ((px - ax - t * dx).powi(2) + (py - ay - t * dy).powi(2)).sqrt()
    };
    let mut out = Vec::with_capacity((size * size * 4) as usize);
    for y in 0..size {
        for x in 0..size {
            let (mut cov, mut ink, mut shade) = (0.0, 0.0, 0.0);
            for sy in 0..K {
                for sx in 0..K {
                    let u = (x as f64 + (sx as f64 + 0.5) / K as f64) * 256.0 / size as f64;
                    let v = (y as f64 + (sy as f64 + 0.5) / K as f64) * 256.0 / size as f64;
                    // rounded square, corner radius 60
                    let (qx, qy) = ((u - 128.0).abs() - 68.0, (v - 128.0).abs() - 68.0);
                    let d = (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt() + qx.max(qy).min(0.0) - 60.0;
                    if d > 0.0 {
                        continue;
                    }
                    cov += 1.0;
                    shade += (u + v) / 512.0;
                    let arc_top = v <= 128.0 && ((u - 128.0).hypot(v - 190.55) - lens_r).abs() <= 7.0;
                    let arc_bot = v >= 128.0 && ((u - 128.0).hypot(v - 65.45) - lens_r).abs() <= 7.0;
                    let slash = seg(u, v, (72.0, 184.0), (184.0, 72.0)) <= 7.0;
                    let dot = (u - 128.0).hypot(v - 128.0) <= 20.0;
                    if (arc_top || arc_bot) && (48.0..=208.0).contains(&u) || slash || dot {
                        ink += 1.0;
                    }
                }
            }
            let n = (K * K) as f64;
            if cov == 0.0 {
                out.extend_from_slice(&[0, 0, 0, 0]);
                continue;
            }
            let t = shade / cov; // gradient #2C2C2C -> #0A0A0A
            let bg = 44.0 + (10.0 - 44.0) * t;
            let c = bg + (255.0 - bg) * (ink / cov);
            out.extend_from_slice(&[c as u8, c as u8, c as u8, (255.0 * cov / n) as u8]);
        }
    }
    out
}

pub fn js_render(tabs: &[(u32, &str, &str, bool)], active: u32) -> String {
    let tabs: Vec<Value> = tabs.iter().map(|&(id, title, url, loading)| json!({
        "id": id, "title": title, "url": url, "loading": loading, "back": true, "fwd": true,
    })).collect();
    format!("window.mirage && mirage.render({})", json!({ "tabs": tabs, "active": active }))
}

// ---------------------------------------------------------------------------
//  Platforms: desktop (Windows, Linux) and Android
// ---------------------------------------------------------------------------

#[cfg_attr(not(any(windows, target_os = "linux")), allow(dead_code))]
mod trackers;

#[cfg(not(target_os = "android"))]
mod desktop;
#[cfg(not(target_os = "android"))]
pub use desktop::run;

#[cfg(target_os = "android")]
mod mobile;
#[cfg(target_os = "android")]
pub use mobile::run;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_input() {
        let ok = Mutex::new(HashSet::new());
        assert_eq!(resolve("example.com", &ok), "https://example.com");
        assert_eq!(resolve("example.com/a b", &ok), format!("{SEARCH}example.com%2Fa+b"));
        assert_eq!(resolve("rust borrow checker", &ok), format!("{SEARCH}rust+borrow+checker"));
        assert_eq!(resolve("localhost:8080", &ok), "http://localhost:8080");
        assert_eq!(resolve("192.168.1.1", &ok), "http://192.168.1.1");
        assert_eq!(resolve("HTTP://old.example/x", &ok), "HTTP://old.example/x");
        assert!(ok.lock().unwrap().contains("old.example"));
        assert_eq!(resolve("café", &ok), format!("{SEARCH}caf%C3%A9"));
        assert_eq!(resolve("youtube. com", &ok), "https://youtube.com");
        assert_eq!(resolve("m. youtube. com/watch", &ok), "https://m.youtube.com/watch");
        assert_eq!(resolve("ok. let's go", &ok), format!("{SEARCH}ok.+let%27s+go"));
        assert_eq!(resolve("Mr. Smith", &ok), format!("{SEARCH}Mr.+Smith"));
    }

    #[test]
    fn hosts() {
        assert_eq!(host("https://user:pw@a.b.c:8443/x?y#z"), "a.b.c");
        assert_eq!(host("http://[::1]:80/"), "[::1]");
        assert!(is_local("172.20.0.1") && !is_local("172.32.0.1") && !is_local("example.com"));
    }

    #[test]
    fn icon_is_opaque_inside() {
        let px = icon_rgba(32);
        assert_eq!(px.len(), 32 * 32 * 4);
        assert_eq!(px[3], 0); // corner is transparent
        assert_eq!(px[(16 * 32 + 16) * 4 + 3], 255); // centre is solid
    }
}

// ---------------------------------------------------------------------------
//  Android entry points (the Kotlin side, WryActivity and Rust, is generated by wry)
// ---------------------------------------------------------------------------

#[cfg(target_os = "android")]
fn android_main() {
    // A panic must not unwind across the JNI boundary.
    if std::panic::catch_unwind(run).is_err() {
        std::process::abort();
    }
}

#[cfg(target_os = "android")]
#[unsafe(no_mangle)]
#[inline(never)]
pub extern "C" fn start_app() {
    tao::android_binding!(app_mirage, browser, Rust, wry::android_setup, android_main, tao);
    wry::android_binding!(app_mirage, browser, wry);
}
