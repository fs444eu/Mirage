//! Tracker blocking: requests to analytics, ad and session-recording hosts never leave
//! the machine. A host is blocked when it equals a listed domain or is a subdomain of it.

/// Analytics, tag managers, ad networks, data brokers and session recorders.
pub(crate) const DOMAINS: &[&str] = &[
    // Google
    "google-analytics.com", "analytics.google.com", "googletagmanager.com", "googletagservices.com",
    "doubleclick.net", "googlesyndication.com", "googleadservices.com", "adservice.google.com",
    // Yandex, Mail.ru, LiveInternet
    "mc.yandex.ru", "mc.yandex.com", "an.yandex.ru", "top-fwz1.mail.ru", "counter.yadro.ru",
    // Meta, Microsoft, LinkedIn, X, TikTok, Snap, Amazon
    "connect.facebook.net", "pixel.facebook.com", "clarity.ms", "bat.bing.com",
    "px.ads.linkedin.com", "snap.licdn.com", "ads-twitter.com", "analytics.twitter.com",
    "analytics.tiktok.com", "ads.tiktok.com", "tr.snapchat.com", "amazon-adsystem.com",
    // Product analytics and session recording
    "hotjar.com", "hotjar.io", "mixpanel.com", "segment.io", "cdn.segment.com", "amplitude.com",
    "heapanalytics.com", "fullstory.com", "mouseflow.com", "crazyegg.com", "luckyorange.com",
    "smartlook.com", "inspectlet.com", "logrocket.io", "nr-data.net", "statcounter.com",
    "chartbeat.com", "chartbeat.net", "logx.optimizely.com", "tealiumiq.com",
    // Ad exchanges, verification, data brokers
    "criteo.com", "criteo.net", "taboola.com", "outbrain.com", "adnxs.com", "rubiconproject.com",
    "pubmatic.com", "openx.net", "adsrvr.org", "moatads.com", "doubleverify.com",
    "adsafeprotected.com", "scorecardresearch.com", "quantserve.com", "demdex.net", "omtrdc.net",
    "everesttech.net", "bluekai.com", "krxd.net", "exelator.com", "addthis.com", "sharethis.com",
    // Mobile attribution
    "adjust.com", "appsflyer.com", "kochava.com", "branch.io",
];

/// Is this request URL addressed to a tracker?
#[cfg_attr(not(windows), allow(dead_code))]
pub fn blocked(url: &str) -> bool {
    let host = crate::host(url).trim_end_matches('.').to_ascii_lowercase();
    DOMAINS.iter().any(|d| {
        host.strip_suffix(d).is_some_and(|rest| rest.is_empty() || rest.ends_with('.'))
    })
}

/// WebView2: answer every tracker request (except a page you open yourself) with an empty 403.
#[cfg(windows)]
pub fn install(view: &wry::WebView, on_block: impl Fn() + 'static) -> windows::core::Result<()> {
    use webview2_com::Microsoft::Web::WebView2::Win32::*;
    use webview2_com::{WebResourceRequestedEventHandler, take_pwstr};
    use windows::core::{PWSTR, w};
    use wry::WebViewExtWindows;

    let webview = view.webview();
    let env = view.environment();
    unsafe {
        webview.AddWebResourceRequestedFilter(w!("*"), COREWEBVIEW2_WEB_RESOURCE_CONTEXT_ALL)?;
        let mut token = Default::default();
        webview.add_WebResourceRequested(
            &WebResourceRequestedEventHandler::create(Box::new(move |_, args| {
                let Some(args) = args else { return Ok(()) };
                let mut context = COREWEBVIEW2_WEB_RESOURCE_CONTEXT_ALL;
                args.ResourceContext(&mut context)?;
                if context == COREWEBVIEW2_WEB_RESOURCE_CONTEXT_DOCUMENT {
                    return Ok(());
                }
                let mut uri = PWSTR::null();
                args.Request()?.Uri(&mut uri)?;
                if blocked(&take_pwstr(uri)) {
                    let response = env.CreateWebResourceResponse(None, 403, w!("Blocked"), w!(""))?;
                    args.SetResponse(&response)?;
                    on_block();
                }
                Ok(())
            })),
            &mut token,
        )?;
    }
    Ok(())
}

/// WebKit content-blocker rules: every listed domain and its subdomains, for everything
/// a page loads except a page you open yourself (resource type "document").
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn content_rules() -> String {
    let rules: Vec<serde_json::Value> = DOMAINS.iter().map(|d| serde_json::json!({
        "trigger": {
            "url-filter": format!("^https?://([^/]*\\.)?{}[:/]", d.replace('.', "\\.")),
            "resource-type": ["image", "style-sheet", "script", "font", "raw", "svg-document", "media", "popup"],
        },
        "action": { "type": "block" },
    })).collect();
    serde_json::Value::Array(rules).to_string()
}

/// WebKitGTK: the rules compiled once per run into a content filter the engine enforces
/// itself (requests never reach the network); a pointer, shared by every tab.
#[cfg(target_os = "linux")]
fn content_filter() -> Result<usize, String> {
    use std::cell::{OnceCell, RefCell};
    use gtk::glib::{self, translate::*};
    use webkit2gtk_sys as ffi;

    thread_local!(static FILTER: OnceCell<Result<usize, String>> = const { OnceCell::new() });

    type Slot = RefCell<Option<Result<usize, String>>>;
    unsafe extern "C" fn done(src: *mut glib::gobject_ffi::GObject, res: *mut gtk::gio::ffi::GAsyncResult, data: glib::ffi::gpointer) {
        let slot = unsafe { &*(data as *const Slot) };
        let mut err = std::ptr::null_mut();
        let filter = unsafe { ffi::webkit_user_content_filter_store_save_finish(src as *mut _, res, &mut err) };
        *slot.borrow_mut() = Some(if filter.is_null() {
            Err(unsafe { glib::Error::from_glib_full(err) }.to_string())
        } else {
            Ok(filter as usize)
        });
    }

    FILTER.with(|cell| cell.get_or_init(|| {
        let dir = std::env::var_os("XDG_CACHE_HOME").filter(|p| !p.is_empty()).map(std::path::PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| std::path::PathBuf::from(h).join(".cache")))
            .ok_or("no cache folder")?
            .join("mirage/filters");
        let _ = std::fs::create_dir_all(&dir);
        let rules = glib::Bytes::from_owned(content_rules().into_bytes());
        let slot: Slot = RefCell::new(None);
        unsafe {
            let store = ffi::webkit_user_content_filter_store_new(dir.to_string_lossy().to_glib_none().0);
            ffi::webkit_user_content_filter_store_save(
                store, c"mirage-trackers".as_ptr(), rules.to_glib_none().0, std::ptr::null_mut(),
                Some(done), &slot as *const Slot as glib::ffi::gpointer,
            );
            // Runs before the first tab shows: wait here, the window is not drawn yet.
            let ctx = glib::MainContext::default();
            while slot.borrow().is_none() {
                ctx.iteration(true);
            }
            glib::gobject_ffi::g_object_unref(store as *mut _);
        }
        slot.into_inner().unwrap()
    }).clone())
}

/// WebKitGTK: the content filter on this tab. The engine blocks silently (no signal for a
/// blocked load), so on Linux the shield shows no count; `on_block` is never called.
#[cfg(target_os = "linux")]
pub fn install(view: &wry::WebView, on_block: impl Fn() + 'static) -> Result<(), String> {
    use gtk::glib::translate::ToGlibPtr;
    use webkit2gtk::WebViewExt;
    use wry::WebViewExtUnix;

    let _ = on_block;
    let manager = view.webview().user_content_manager().ok_or("no content manager")?;
    let filter = content_filter()?;
    unsafe {
        webkit2gtk_sys::webkit_user_content_manager_add_filter(manager.to_glib_none().0, filter as *mut _);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{blocked, content_rules};

    #[test]
    fn rules_cover_every_domain() {
        let rules: serde_json::Value = serde_json::from_str(&content_rules()).unwrap();
        let rules = rules.as_array().unwrap();
        assert_eq!(rules.len(), super::DOMAINS.len());
        assert_eq!(rules[0]["trigger"]["url-filter"], "^https?://([^/]*\\.)?google-analytics\\.com[:/]");
        assert!(rules.iter().all(|r| r["action"]["type"] == "block"));
    }

    #[test]
    fn matches_domains_and_subdomains_only() {
        assert!(blocked("https://www.google-analytics.com/g/collect?v=2"));
        assert!(blocked("https://mc.yandex.ru/watch/123"));
        assert!(blocked("https://static.hotjar.com/c/hotjar.js"));
        assert!(blocked("https://region1.analytics.google.com/x"));
        assert!(!blocked("https://ya.ru/"));
        assert!(!blocked("https://yandex.ru/search"));
        assert!(!blocked("https://nothotjar.com/"));
        assert!(!blocked("https://google.com/"));
        assert!(!blocked("https://facebook.com/"));
    }
}
