//! Desktop window: Mirage's toolbar page on top, one web view per tab below it.
//!
//! Inactive tabs are not hidden (a hidden view is reported to the page as a hidden
//! document and gets its timers throttled): they are parked just outside the window.

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};

use tao::event::{Event, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoopBuilder, EventLoopProxy};
use tao::window::{Icon, Window, WindowBuilder};
use wry::dpi::{LogicalPosition, LogicalSize};
use wry::{Rect, WebContext, WebView, WebViewBuilder};

use crate::{KEEP_COOKIES, UserEvent, base, content, icon_rgba, is_ui, js_render, parse, resolve, ui_ipc, ui_url};

/// Tab strip 40 + toolbar 50 + progress line 2 (logical px), as laid out in ui.html.
const BAR_H: f64 = 92.0;

struct Tab {
    id: u32,
    view: WebView,
    title: String,
    url: String,
    loading: bool,
    /// Tracker requests blocked since the tab's last page load.
    blocked: u32,
}

/// Where child web views live: the window itself, or a GtkFixed inside it on Linux
/// (WebKitGTK has no X11-only child views on Wayland).
struct Host {
    window: Window,
    #[cfg(target_os = "linux")]
    fixed: gtk::Fixed,
}

impl Host {
    fn new(window: Window) -> Self {
        #[cfg(target_os = "linux")]
        {
            use gtk::prelude::*;
            use tao::platform::unix::WindowExtUnix;
            let fixed = gtk::Fixed::new();
            let vbox = window.default_vbox().expect("tao window without a vbox");
            vbox.pack_start(&fixed, true, true, 0);
            fixed.show_all();
            Self { window, fixed }
        }
        #[cfg(not(target_os = "linux"))]
        Self { window }
    }

    fn build(&self, b: WebViewBuilder<'_>) -> wry::Result<WebView> {
        #[cfg(target_os = "linux")]
        {
            use wry::WebViewBuilderExtUnix;
            b.build_gtk(&self.fixed)
        }
        #[cfg(not(target_os = "linux"))]
        b.build_as_child(&self.window)
    }

    /// The system accent colour as "#rrggbb": the GTK theme's accent (GTK 3 themes that follow
    /// libadwaita name it accent_bg_color, older ones only theme_selected_bg_color) on Linux,
    /// the accent of Settings > Personalisation > Colours on Windows.
    fn accent(&self) -> Option<String> {
        #[cfg(target_os = "linux")]
        {
            use gtk::prelude::*;
            let style = self.fixed.style_context();
            let c = style.lookup_color("accent_bg_color").or_else(|| style.lookup_color("theme_selected_bg_color"))?;
            let to = |v: f64| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
            Some(format!("#{:02x}{:02x}{:02x}", to(c.red()), to(c.green()), to(c.blue())))
        }
        #[cfg(windows)]
        {
            use windows::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW};
            use windows::core::w;
            let mut abgr = 0u32;
            let mut size = 4u32;
            let r = unsafe {
                RegGetValueW(HKEY_CURRENT_USER, w!(r"Software\Microsoft\Windows\DWM"), w!("AccentColor"),
                    RRF_RT_REG_DWORD, None, Some(&mut abgr as *mut u32 as *mut _), Some(&mut size))
            };
            r.is_ok().then(|| format!("#{:02x}{:02x}{:02x}", abgr & 0xFF, (abgr >> 8) & 0xFF, (abgr >> 16) & 0xFF))
        }
        #[cfg(not(any(target_os = "linux", windows)))]
        None
    }

    /// Size of the area the views fill, in logical px.
    fn size(&self) -> (f64, f64) {
        #[cfg(target_os = "linux")]
        {
            use gtk::prelude::*;
            let a = self.fixed.allocation();
            if a.width() > 1 && a.height() > 1 {
                return (a.width() as f64, a.height() as f64);
            }
        }
        let s = self.window.inner_size().to_logical::<f64>(self.window.scale_factor());
        (s.width, s.height)
    }

    /// A view's bounds at (x, y) of that area. On Linux wry places a view in toplevel-window
    /// coordinates, so the GtkFixed's own offset (below GTK's client-side title bar) is added.
    fn rect(&self, x: f64, y: f64, w: f64, h: f64) -> Rect {
        #[cfg(target_os = "linux")]
        {
            use gtk::prelude::*;
            let a = self.fixed.allocation();
            if a.width() > 1 && a.height() > 1 {
                return rect(x + a.x() as f64, y + a.y() as f64, w, h);
            }
        }
        rect(x, y, w, h)
    }
}

fn rect(x: f64, y: f64, w: f64, h: f64) -> Rect {
    Rect { position: LogicalPosition::new(x, y).into(), size: LogicalSize::new(w, h.max(0.0)).into() }
}

struct Browser {
    // Views before the context and the window: fields drop in order.
    ui: WebView,
    tabs: Vec<Tab>,
    active: u32,
    next_id: u32,
    ctx: WebContext,
    host: Host,
    proxy: EventLoopProxy<UserEvent>,
    http_ok: Arc<Mutex<HashSet<String>>>,
    _lock: Option<std::fs::File>,
    /// "Keep cookies" as set now; this run follows KEEP_COOKIES (the setting at start).
    keep: bool,
}

impl Browser {
    fn new(host: Host, proxy: EventLoopProxy<UserEvent>) -> wry::Result<Self> {
        let keep = load_keep();
        let kept = keep.then(kept_profile).flatten();
        KEEP_COOKIES.store(kept.is_some(), Ordering::Relaxed);
        let (dir, lock) = match kept {
            Some(dir) => (dir, None),
            None => data_dir(),
        };
        if let Some(accent) = host.accent() {
            let _ = crate::ACCENT.set(accent);
        }
        let mut ctx = WebContext::new(Some(dir));
        let (w, _) = host.size();
        let ui = host.build(
            ui_ipc(base(WebViewBuilder::new_with_web_context(&mut ctx)), &proxy)
                .with_url(ui_url("bar"))
                .with_bounds(host.rect(0.0, 0.0, w, BAR_H)),
        )?;
        // A kept profile still never keeps cache, history or form data from last time.
        if KEEP_COOKIES.load(Ordering::Relaxed) {
            wipe_all_but_logins(&ui);
        }
        Ok(Self {
            ui, tabs: Vec::new(), active: 0, next_id: 1, ctx, host, proxy,
            http_ok: Arc::new(Mutex::new(HashSet::new())), _lock: lock, keep,
        })
    }

    fn render_settings(&self) {
        let restart = self.keep != KEEP_COOKIES.load(Ordering::Relaxed);
        let _ = self.ui.evaluate_script(&format!(
            "window.mirage && mirage.settings({{cookies: {}, restart: {restart}}})", self.keep
        ));
    }

    fn tab(&self, id: u32) -> Option<&Tab> {
        self.tabs.iter().find(|t| t.id == id)
    }

    fn tab_mut(&mut self, id: u32) -> Option<&mut Tab> {
        self.tabs.iter_mut().find(|t| t.id == id)
    }

    fn current(&self) -> Option<&Tab> {
        self.tab(self.active)
    }

    fn layout(&self) {
        let (w, h) = self.host.size();
        let _ = self.ui.set_bounds(self.host.rect(0.0, 0.0, w, BAR_H));
        for t in &self.tabs {
            let x = if t.id == self.active { 0.0 } else { -(w + 64.0) };
            let _ = t.view.set_bounds(self.host.rect(x, BAR_H, w, h - BAR_H));
        }
    }

    fn render(&self) {
        let tabs: Vec<_> = self.tabs.iter()
            .map(|t| (t.id, t.title.as_str(), t.url.as_str(), t.loading)).collect();
        let _ = self.ui.evaluate_script(&js_render(&tabs, self.active));
        let blocked = self.current().map_or(0, |t| t.blocked);
        let _ = self.ui.evaluate_script(&format!("window.mirage && mirage.blocked({blocked})"));
        let title = self.current().map(|t| t.title.as_str()).unwrap_or("");
        self.host.window.set_title(&if title.is_empty() { "Mirage".into() } else { format!("{title} — Mirage") });
    }

    fn new_tab(&mut self, url: Option<String>) {
        let id = self.next_id;
        self.next_id += 1;
        let blank = url.is_none();
        let url = url.unwrap_or_else(|| ui_url("new"));
        let (w, h) = self.host.size();
        let builder = content(WebViewBuilder::new_with_web_context(&mut self.ctx), id, &self.proxy, &self.http_ok)
            .with_url(url.clone())
            .with_bounds(self.host.rect(-(w + 64.0), BAR_H, w, h - BAR_H));
        match self.host.build(builder) {
            Ok(view) => {
                #[cfg(any(windows, target_os = "linux"))]
                {
                    let proxy = self.proxy.clone();
                    if let Err(e) = crate::trackers::install(&view, move || {
                        let _ = proxy.send_event(UserEvent::Blocked(id));
                    }) {
                        eprintln!("mirage: tracker blocking is off in this tab: {e}");
                    }
                }
                let at = self.tabs.iter().position(|t| t.id == self.active).map_or(self.tabs.len(), |i| i + 1);
                self.tabs.insert(at, Tab { id, view, title: String::new(), url, loading: !blank, blocked: 0 });
                self.select(id);
                if blank {
                    let _ = self.ui.focus();
                    let _ = self.ui.evaluate_script("window.mirage && mirage.focusAddress()");
                }
            }
            Err(e) => eprintln!("mirage: cannot open a tab: {e}"),
        }
    }

    fn select(&mut self, id: u32) {
        if self.tab(id).is_none() {
            return;
        }
        self.active = id;
        self.layout();
        if let Some(t) = self.current() {
            let _ = t.view.focus();
        }
        self.render();
    }

    fn close(&mut self, id: u32) {
        let Some(i) = self.tabs.iter().position(|t| t.id == id) else { return };
        self.tabs.remove(i);
        if self.tabs.is_empty() {
            self.new_tab(None);
        } else if id == self.active {
            let next = self.tabs[i.min(self.tabs.len() - 1)].id;
            self.select(next);
        } else {
            self.render();
        }
    }

    /// Close every tab and wipe cookies, cache and storage of the session
    /// (cookies and site storage stay when this run keeps them).
    fn burn(&mut self) {
        if KEEP_COOKIES.load(Ordering::Relaxed) {
            wipe_all_but_logins(&self.ui);
        } else {
            let _ = self.ui.clear_all_browsing_data();
            for t in &self.tabs {
                let _ = t.view.clear_all_browsing_data();
            }
        }
        self.tabs.clear();
        self.http_ok.lock().unwrap().clear();
        self.new_tab(None);
    }

    fn handle(&mut self, event: UserEvent) {
        match event {
            UserEvent::Ui(msg) => {
                if let Some(c) = parse(&msg) {
                    self.command(c);
                }
            }
            UserEvent::Title(id, title) => {
                if let Some(t) = self.tab_mut(id) {
                    // Mirage's own new-tab page has no title of its own in the tab strip.
                    t.title = if is_ui(&title) || is_ui(&t.url) { String::new() } else { title };
                }
                self.render();
            }
            UserEvent::Load(id, finished, url) => {
                if let Some(t) = self.tab_mut(id) {
                    if !finished && t.url != url {
                        t.blocked = 0;
                    }
                    t.loading = !finished;
                    if !url.is_empty() {
                        if is_ui(&url) && t.url != url {
                            t.title.clear();
                        }
                        t.url = url;
                    }
                }
                self.render();
            }
            UserEvent::Blocked(id) => {
                if let Some(t) = self.tab_mut(id) {
                    t.blocked += 1;
                }
                if id == self.active {
                    let blocked = self.current().map_or(0, |t| t.blocked);
                    let _ = self.ui.evaluate_script(&format!("window.mirage && mirage.blocked({blocked})"));
                }
            }
            UserEvent::Open(url) => self.new_tab(Some(url)),
            UserEvent::Upgrade(id, url) => {
                if let Some(t) = self.tab(id) {
                    let _ = t.view.load_url(&url);
                }
            }
            UserEvent::Keep(_) | UserEvent::Look(..) => {}
        }
    }

    fn command(&mut self, c: crate::Cmd) {
        let script = |b: &Self, js: &str| {
            if let Some(t) = b.current() {
                let _ = t.view.evaluate_script(js);
            }
        };
        match c.cmd.as_str() {
            "ready" => {
                self.render();
                self.render_settings();
            }
            "toggle" if c.input == "cookies" => {
                self.keep = !self.keep;
                save_keep(self.keep);
                self.render_settings();
            }
            "go" => {
                let url = resolve(&c.input, &self.http_ok);
                if let Some(t) = self.tab_mut(self.active) {
                    t.url = url.clone();
                    let _ = t.view.load_url(&url);
                    let _ = t.view.focus();
                }
                self.render();
            }
            "back" => script(self, "history.back()"),
            "forward" => script(self, "history.forward()"),
            "stop" => script(self, "window.stop()"),
            "reload" => {
                if let Some(t) = self.current() {
                    let _ = t.view.reload();
                }
            }
            "focusPage" => {
                if let Some(t) = self.current() {
                    let _ = t.view.focus();
                }
            }
            "new" => self.new_tab(None),
            "close" => self.close(c.id),
            "select" => self.select(c.id),
            "cycle" => {
                if let Some(i) = self.tabs.iter().position(|t| t.id == self.active) {
                    let n = self.tabs.len() as i64;
                    let next = self.tabs[(i as i64 + c.step).rem_euclid(n) as usize].id;
                    self.select(next);
                }
            }
            "burn" => self.burn(),
            _ => {}
        }
    }
}

// ---------------------------------------------------------------------------
//  Keeping cookies (opt-in)
// ---------------------------------------------------------------------------

/// Mirage's own folder: settings and the kept profile.
/// %LOCALAPPDATA%\Mirage on Windows (the uninstaller removes it), ~/.local/share/mirage elsewhere.
fn mirage_dir() -> Option<PathBuf> {
    #[cfg(windows)]
    let base = std::env::var_os("LOCALAPPDATA").map(PathBuf::from);
    #[cfg(not(windows))]
    let base = std::env::var_os("XDG_DATA_HOME").filter(|p| !p.is_empty()).map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")));
    base.map(|b| b.join(if cfg!(windows) { "Mirage" } else { "mirage" }))
}

fn settings_file() -> Option<PathBuf> {
    mirage_dir().map(|d| d.join("settings.json"))
}

fn load_keep() -> bool {
    settings_file()
        .and_then(|f| std::fs::read_to_string(f).ok())
        .and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok())
        .and_then(|v| v["keep_cookies"].as_bool())
        .unwrap_or(false)
}

fn save_keep(keep: bool) {
    let Some(file) = settings_file() else { return };
    if let Some(dir) = file.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let _ = std::fs::write(file, serde_json::json!({ "keep_cookies": keep }).to_string());
}

/// The lasting profile used while cookies are kept.
fn kept_profile() -> Option<PathBuf> {
    let dir = mirage_dir()?.join("profile");
    std::fs::create_dir_all(&dir).ok()?;
    Some(dir)
}

/// Clears what Mirage never keeps (cache, history, downloads, autofill, saved passwords)
/// from the whole profile; cookies and site storage, which hold the logins, stay.
#[cfg(windows)]
fn wipe_all_but_logins(view: &WebView) {
    use webview2_com::ClearBrowsingDataCompletedHandler;
    use webview2_com::Microsoft::Web::WebView2::Win32::*;
    use windows::core::Interface;
    use wry::WebViewExtWindows;

    let kinds = COREWEBVIEW2_BROWSING_DATA_KINDS(
        COREWEBVIEW2_BROWSING_DATA_KINDS_DISK_CACHE.0
            | COREWEBVIEW2_BROWSING_DATA_KINDS_DOWNLOAD_HISTORY.0
            | COREWEBVIEW2_BROWSING_DATA_KINDS_GENERAL_AUTOFILL.0
            | COREWEBVIEW2_BROWSING_DATA_KINDS_PASSWORD_AUTOSAVE.0
            | COREWEBVIEW2_BROWSING_DATA_KINDS_BROWSING_HISTORY.0
            | COREWEBVIEW2_BROWSING_DATA_KINDS_SETTINGS.0,
    );
    let result: windows::core::Result<()> = (|| unsafe {
        view.webview().cast::<ICoreWebView2_13>()?.Profile()?.cast::<ICoreWebView2Profile2>()?
            .ClearBrowsingData(kinds, &ClearBrowsingDataCompletedHandler::create(Box::new(|_| Ok(()))))
    })();
    if let Err(e) = result {
        eprintln!("mirage: cannot clear the cache: {e}");
    }
}

#[cfg(target_os = "linux")]
fn wipe_all_but_logins(view: &WebView) {
    use gtk::glib::translate::{IntoGlib, ToGlibPtr};
    use webkit2gtk::{WebContextExt, WebViewExt, WebsiteDataTypes};
    use wry::WebViewExtUnix;

    let types = WebsiteDataTypes::MEMORY_CACHE
        | WebsiteDataTypes::DISK_CACHE
        | WebsiteDataTypes::OFFLINE_APPLICATION_CACHE
        | WebsiteDataTypes::SESSION_STORAGE;
    if let Some(manager) = view.webview().context().and_then(|c| c.website_data_manager()) {
        // The binding leaves webkit_website_data_manager_clear out; timespan 0 = all of it.
        unsafe {
            webkit2gtk_sys::webkit_website_data_manager_clear(
                manager.to_glib_none().0, types.into_glib(), 0,
                std::ptr::null_mut(), None, std::ptr::null_mut(),
            );
        }
    }
}

#[cfg(not(any(windows, target_os = "linux")))]
fn wipe_all_but_logins(view: &WebView) {
    let _ = view;
}

/// A throw-away profile folder for this run, and the lock that marks it as in use.
/// Folders left by earlier runs (whose engine processes still held them at exit) are
/// removed on the next start; folders of Mirage windows still open are left alone.
fn data_dir() -> (std::path::PathBuf, Option<std::fs::File>) {
    let tmp = std::env::temp_dir();
    if let Ok(entries) = std::fs::read_dir(&tmp) {
        for e in entries.flatten() {
            if e.file_name().to_string_lossy().starts_with("mirage-profile-") && !in_use(&e.path()) {
                let _ = std::fs::remove_dir_all(e.path());
            }
        }
    }
    let dir = tmp.join(format!("mirage-profile-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&dir);
    (dir.clone(), lock(&dir))
}

/// Windows: an exclusive handle on <profile>/.lock, held while the window is open.
#[cfg(windows)]
fn lock(dir: &std::path::Path) -> Option<std::fs::File> {
    use std::os::windows::fs::OpenOptionsExt;
    std::fs::OpenOptions::new().write(true).create(true).truncate(true).share_mode(0)
        .open(dir.join(".lock")).ok()
}

#[cfg(windows)]
fn in_use(dir: &std::path::Path) -> bool {
    dir.join(".lock").exists() && lock(dir).is_none()
}

/// Elsewhere the folder name carries the pid: in use while that process lives.
#[cfg(not(windows))]
fn lock(_dir: &std::path::Path) -> Option<std::fs::File> {
    None
}

#[cfg(not(windows))]
fn in_use(dir: &std::path::Path) -> bool {
    let name = dir.file_name().unwrap_or_default().to_string_lossy();
    let pid = name.trim_start_matches("mirage-profile-");
    std::path::Path::new("/proc").join(pid).exists()
}

pub fn run() {
    let event_loop = EventLoopBuilder::<UserEvent>::with_user_event().build();
    let window = WindowBuilder::new()
        .with_title("Mirage")
        .with_inner_size(tao::dpi::LogicalSize::new(1200.0, 800.0))
        .with_min_inner_size(tao::dpi::LogicalSize::new(480.0, 320.0))
        .with_window_icon(Icon::from_rgba(icon_rgba(64), 64, 64).ok())
        .build(&event_loop)
        .expect("cannot create the window");
    let mut browser = Browser::new(Host::new(window), event_loop.create_proxy())
        .expect("cannot start the web engine");
    // Addresses on the command line (a link opened with Mirage) become tabs.
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() {
        browser.new_tab(None);
    }
    for a in args {
        let url = if a.starts_with("data:") { a } else { resolve(&a, &browser.http_ok) };
        browser.new_tab(Some(url));
    }

    let mut browser = Some(browser);
    event_loop.run(move |event, _, flow| {
        *flow = ControlFlow::Wait;
        let Some(b) = browser.as_mut() else { return };
        match event {
            Event::WindowEvent { event: WindowEvent::CloseRequested, .. } => {
                if KEEP_COOKIES.load(Ordering::Relaxed) {
                    // The kept profile stays; what it must not keep is cleared again at start.
                    wipe_all_but_logins(&b.ui);
                    browser = None;
                } else {
                    let _ = b.ui.clear_all_browsing_data();
                    let dir = b.ctx.data_directory().map(|p| p.to_path_buf());
                    browser = None; // drops every view, then the profile
                    if let Some(dir) = dir {
                        let _ = std::fs::remove_dir_all(dir);
                    }
                }
                *flow = ControlFlow::Exit;
            }
            Event::WindowEvent { event: WindowEvent::Resized(_) | WindowEvent::ScaleFactorChanged { .. }, .. } => {
                b.layout()
            }
            Event::UserEvent(e) => b.handle(e),
            _ => {}
        }
    });
}
