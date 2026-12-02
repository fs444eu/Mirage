//! Android: the system WebView fills the activity and there is only one of it, so tabs are
//! remembered addresses. Mirage's home page (https://mirage.home/) is the address bar and tab
//! switcher; a small floating button on every site leads back to it.

use std::collections::HashSet;
use std::sync::{Arc, Mutex};

use tao::event::{Event, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoopBuilder};
use tao::window::WindowBuilder;
use wry::{WebView, WebViewBuilder};

use crate::{UserEvent, content, is_ui, js_render, parse, resolve, ui_ipc, ui_url};

/// The way back to the tab switcher, in a closed shadow root (main frame only).
const TABS_BUTTON: &str = r#"(() => {
  if (window.top !== window || location.host === "mirage.home") return;
  const add = () => {
    const host = document.createElement("mirage-tabs");
    const root = host.attachShadow({ mode: "closed" });
    root.innerHTML = `<style>
      button{position:fixed;right:16px;bottom:24px;z-index:2147483647;width:52px;height:52px;
        border-radius:26px;border:1px solid rgba(255,255,255,.14);padding:0;-webkit-tap-highlight-color:transparent;outline:none;display:grid;place-items:center;
        background:rgba(26,26,28,.72);-webkit-backdrop-filter:blur(20px);backdrop-filter:blur(20px);
        box-shadow:0 8px 24px rgba(0,0,0,.28);transition:transform .25s cubic-bezier(.25,1.1,.5,1)}
      button:active{transform:scale(.95)}
      svg{width:22px;height:22px;fill:none;stroke:#FFFFFF;stroke-width:2;stroke-linejoin:round}
    </style><button aria-label="Mirage"><svg viewBox="0 0 24 24"><rect x="4" y="7" width="12" height="13" rx="3"/>
      <path d="M8 4h9a3 3 0 0 1 3 3v9"/></svg></button>`;
    root.querySelector("button").onclick = () => { location.href = "https://mirage.home/"; };
    document.documentElement.appendChild(host);
  };
  if (document.documentElement) add(); else document.addEventListener("DOMContentLoaded", add);
})();"#;

struct Tab {
    id: u32,
    title: String,
    url: String,
}

struct Mobile {
    view: WebView,
    tabs: Vec<Tab>,
    active: u32,
    next_id: u32,
    on_home: bool,
    http_ok: Arc<Mutex<HashSet<String>>>,
    /// Hide leaving the tab (stealth.js) / block trackers: switched on Mirage's home page.
    stealth: bool,
    trackers: bool,
    /// Keep cookies and site storage across restarts and "erase everything" (MainActivity
    /// stores it and does the wiping).
    keep: bool,
}

impl Mobile {
    fn render(&self) {
        let tabs: Vec<_> = self.tabs.iter().map(|t| (t.id, t.title.as_str(), t.url.as_str(), false)).collect();
        let _ = self.view.evaluate_script(&js_render(&tabs, self.active));
    }

    fn render_settings(&self) {
        let _ = self.view.evaluate_script(&format!(
            "window.mirage && mirage.settings({{stealth: {}, trackers: {}, cookies: {}}})",
            self.stealth, self.trackers, self.keep
        ));
    }

    /// Hands the switches to MainActivity.configure(stealthScript, trackerDomains):
    /// an empty string turns that protection off. Applies from the next page load.
    fn apply(&self) {
        use wry::WebViewExtAndroid;
        let script = if self.stealth { crate::STEALTH.to_string() } else { String::new() };
        let domains = if self.trackers { crate::trackers::DOMAINS.join(",") } else { String::new() };
        self.view.handle().exec(move |env, activity, _webview| {
            let (Ok(script), Ok(domains)) = (env.new_string(script), env.new_string(domains)) else { return };
            let _ = env.call_method(
                activity,
                "configure",
                "(Ljava/lang/String;Ljava/lang/String;)V",
                &[(&script).into(), (&domains).into()],
            );
        });
    }

    /// Calls a no-argument void method of MainActivity.
    fn call(&self, method: &'static str) {
        use wry::WebViewExtAndroid;
        self.view.handle().exec(move |env, activity, _webview| {
            let _ = env.call_method(activity, method, "()V", &[]);
        });
    }

    fn set_keep(&self) {
        use wry::WebViewExtAndroid;
        let keep = self.keep;
        self.view.handle().exec(move |env, activity, _webview| {
            let _ = env.call_method(activity, "setKeepCookies", "(Z)V", &[keep.into()]);
        });
    }

    fn current(&mut self) -> Option<&mut Tab> {
        let id = self.active;
        self.tabs.iter_mut().find(|t| t.id == id)
    }

    fn add(&mut self, url: String) {
        let id = self.next_id;
        self.next_id += 1;
        self.tabs.push(Tab { id, title: String::new(), url });
        self.active = id;
    }

    fn open(&mut self, url: &str) {
        if url.is_empty() {
            let _ = self.view.load_url(&ui_url(""));
        } else {
            let _ = self.view.load_url(url);
        }
    }

    fn handle(&mut self, event: UserEvent) {
        match event {
            UserEvent::Ui(msg) => {
                let Some(c) = parse(&msg) else { return };
                match c.cmd.as_str() {
                    "ready" => {
                        self.render();
                        self.render_settings();
                    }
                    "toggle" => {
                        match c.input.as_str() {
                            "stealth" => self.stealth = !self.stealth,
                            "trackers" => self.trackers = !self.trackers,
                            "cookies" => {
                                self.keep = !self.keep;
                                self.set_keep();
                                self.render_settings();
                                return;
                            }
                            _ => return,
                        }
                        self.apply();
                        self.render_settings();
                    }
                    "go" => {
                        let url = resolve(&c.input, &self.http_ok);
                        if let Some(t) = self.current() {
                            t.url = url.clone();
                            t.title.clear();
                        }
                        self.open(&url);
                    }
                    "new" => {
                        // One empty tab at most: reuse it instead of piling up blank ones.
                        match self.tabs.iter().find(|t| t.url.is_empty()).map(|t| t.id) {
                            Some(id) => self.active = id,
                            None => self.add(String::new()),
                        }
                        self.render();
                    }
                    "select" => {
                        if let Some(url) = self.tabs.iter().find(|t| t.id == c.id).map(|t| t.url.clone()) {
                            self.active = c.id;
                            if url.is_empty() { self.render() } else { self.open(&url) }
                        }
                    }
                    "close" => {
                        self.tabs.retain(|t| t.id != c.id);
                        if self.tabs.is_empty() {
                            self.add(String::new());
                        } else if c.id == self.active {
                            self.active = self.tabs[0].id;
                        }
                        self.render();
                    }
                    "burn" => {
                        // Everything, or everything but cookies and site storage (see wipe()).
                        self.call("wipe");
                        self.tabs.clear();
                        self.http_ok.lock().unwrap().clear();
                        self.add(String::new());
                        self.render();
                    }
                    _ => {}
                }
            }
            UserEvent::Title(_, title) => {
                if !self.on_home && !is_ui(&title) {
                    if let Some(t) = self.current() {
                        t.title = title;
                    }
                }
            }
            UserEvent::Load(_, finished, url) => {
                self.on_home = is_ui(&url);
                if self.on_home {
                    if finished {
                        self.render();
                    }
                } else if let Some(t) = self.current() {
                    if t.url != url {
                        t.url = url;
                    }
                }
            }
            UserEvent::Open(url) => {
                self.add(url.clone());
                self.open(&url);
            }
            UserEvent::Upgrade(_, url) => self.open(&url),
            UserEvent::Blocked(_) => {}
            UserEvent::Keep(keep) => {
                self.keep = keep;
                if self.on_home {
                    self.render_settings();
                }
            }
        }
    }
}

pub fn run() {
    let event_loop = EventLoopBuilder::<UserEvent>::with_user_event().build();
    let proxy = event_loop.create_proxy();
    let window = WindowBuilder::new().with_title("Mirage").build(&event_loop).expect("cannot create the window");
    let http_ok = Arc::new(Mutex::new(HashSet::new()));
    let view = ui_ipc(content(WebViewBuilder::new(), 0, &proxy, &http_ok), &proxy)
        .with_initialization_script(TABS_BUTTON)
        .with_url(ui_url(""))
        .build(&window)
        .expect("cannot start the web engine");
    let mut app = Mobile {
        view, tabs: Vec::new(), active: 0, next_id: 1, on_home: true, http_ok, stealth: true, trackers: true,
        keep: false,
    };
    app.add(String::new());
    app.apply();
    // The stored "keep cookies" switch comes back as UserEvent::Keep.
    {
        use wry::WebViewExtAndroid;
        let proxy = proxy.clone();
        app.view.handle().exec(move |env, activity, _webview| {
            if let Ok(keep) = env.call_method(activity, "keepCookies", "()Z", &[]).and_then(|v| v.z()) {
                let _ = proxy.send_event(UserEvent::Keep(keep));
            }
        });
    }

    event_loop.run(move |event, _, flow| {
        *flow = ControlFlow::Wait;
        let _ = &window;
        match event {
            Event::WindowEvent { event: WindowEvent::CloseRequested, .. } => *flow = ControlFlow::Exit,
            Event::UserEvent(e) => app.handle(e),
            _ => {}
        }
    });
}
