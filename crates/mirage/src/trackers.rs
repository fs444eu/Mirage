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

#[cfg(test)]
mod tests {
    use super::blocked;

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
