//! Privacy + memory defaults: Chromium switches and profile preferences.

use cef::*;

/// Switches for the browser process (children inherit what they need).
pub fn switches() -> Vec<String> {
    let mem = crate::settings::started_memory();
    let mut v: Vec<String> = [
        // ── memory ──
        "--in-process-gpu",
        "--js-flags=--max-semi-space-size=1",
        // Chromium would ask the desktop keyring (D-Bus) for the cookie key and,
        // with no keyring running, block every page load forever
        "--password-store=basic",
        // ── nothing phones home ──
        "--disable-background-networking",
        "--disable-component-update",
        "--disable-domain-reliability",
        "--disable-sync",
        "--disable-breakpad",
        "--no-pings",
        // Chromium's own clock / update pings go there; pages never need it
        "--host-resolver-rules=MAP clients2.google.com ~NOTFOUND, MAP update.googleapis.com ~NOTFOUND",
        "--no-default-browser-check",
        "--disable-client-side-phishing-detection",
        // WebRTC can't reveal your local / real IP
        "--force-webrtc-ip-handling-policy=disable_non_proxied_udp",
        "--webrtc-ip-handling-policy=disable_non_proxied_udp",
        // no autoplaying videos with sound
        "--autoplay-policy=document-user-activation-required",
        // weep does its own clipboard (Wayland), Chromium stays off X11
        "--ozone-platform=headless",
        "--disable-features=SpareRendererForSitePerProcess,BackForwardCache,OptimizationHints,OptimizationGuideModelDownloading,MediaRouter,Translate,InterestFeedContentSuggestions,AutofillServerCommunication,PrivacySandboxSettings4,BrowsingTopics,FledgeInterestGroups,AttributionReportingCrossAppWeb,InterestGroupStorage,FedCm,DialMediaRouteProvider,UseChromeOSDirectVideoDecoder",
        "--enable-features=ReducedReferrerGranularity,PartitionedCookies,ThirdPartyStoragePartitioning,HttpsUpgrades",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    use crate::settings::Memory;
    if mem != Memory::Performance {
        // pages are copied to weep's window through the CPU anyway: drawing them
        // on the CPU too skips a GPU context and its buffers (~30 MB measured)
        v.extend(["--disable-gpu", "--disable-gpu-compositing"].map(String::from));
    }
    if mem == Memory::Saver {
        // all sites share one page process (~50 MB less for 3 tabs, measured),
        // at the cost of the walls Chromium puts between sites
        v.extend(["--disable-site-isolation-trials", "--renderer-process-limit=1"].map(String::from));
    }
    if let Ok(skip) = std::env::var("WEEP_SKIP") {
        v.retain(|f| !skip.split(',').any(|k| !k.is_empty() && f.contains(k)));
    }
    if let Ok(extra) = std::env::var("WEEP_FLAGS") {
        v.extend(extra.split_whitespace().map(String::from));
    }
    v
}

/// Set one profile pref. (Calls CEF's C function directly: the cef crate's
/// wrapper for set_preference fails every time in 158.1.)
fn set(ctx: &RequestContext, name: &str, f: impl FnOnce(&Value) -> i32) {
    let Some(val) = value_create() else { return };
    f(&val);
    unsafe {
        let raw = ImplPreferenceManager::get_raw(ctx);
        let Some(setf) = (*raw).set_preference else { return };
        let n: CefString = name.into();
        let mut e: sys::cef_string_t = std::mem::zeroed();
        val.add_ref(); // CEF takes this reference
        let ok = setf(raw, cef::rc::ConvertParam::into_raw(&n), ImplValue::get_raw(&val), &mut e);
        if ok != 1 {
            let msg = if e.str_.is_null() { String::new() } else { String::from_utf16_lossy(std::slice::from_raw_parts(e.str_, e.length)) };
            if let Some(d) = e.dtor {
                d(e.str_);
            }
            eprintln!("weep: couldn't set {name}: {msg}");
        }
    }
}

/// Profile preferences from the settings, applied once CEF is up and again
/// whenever a privacy setting changes.
pub fn apply_prefs() {
    if let Some(ctx) = request_context_get_global_context() {
        apply_to(&ctx);
    }
    PRIVATE.with(|p| {
        if let Some(ctx) = p.borrow().as_ref() {
            apply_to(ctx);
        }
    });
}

fn apply_to(ctx: &RequestContext) {
    let cfg = crate::settings::get();
    // third-party cookies off, Do-Not-Track on
    set(ctx, "profile.cookie_controls_mode", |v| v.set_int(if cfg.block_third_party_cookies { 1 } else { 0 }));
    set(ctx, "enable_do_not_track", |v| v.set_bool(cfg.do_not_track as i32));
    // https:// only: plain http asks first
    set(ctx, "https_only_mode_enabled", |v| v.set_bool(cfg.https_only as i32));
    // 1 allow, 2 block
    set(ctx, "profile.default_content_setting_values.javascript", |v| v.set_int(if cfg.javascript { 1 } else { 2 }));
    // no password / card / address saving into Chromium, no prediction
    set(ctx, "credentials_enable_service", |v| v.set_bool(0));
    set(ctx, "autofill.profile_enabled", |v| v.set_bool(0));
    set(ctx, "autofill.credit_card_enabled", |v| v.set_bool(0));
    set(ctx, "net.network_prediction_options", |v| v.set_int(2));
    set(ctx, "search.suggest_enabled", |v| v.set_bool(0));
    // no built-in search engine: weep's address bar searches itself, and
    // Chromium stops preconnecting to / querying google.com in the background
    set(ctx, "default_search_provider.enabled", |v| v.set_bool(0));
    // Chromium's "AI mode" asks google.com whether you're eligible on every start
    set(ctx, "omnibox.ai_mode_settings", |v| v.set_int(1));
    set(ctx, "alternate_error_pages.enabled", |v| v.set_bool(0));
    set(ctx, "safebrowsing.enabled", |v| v.set_bool(0));
    set(ctx, "privacy_sandbox.m1.topics_enabled", |v| v.set_bool(0));
    set(ctx, "privacy_sandbox.m1.fledge_enabled", |v| v.set_bool(0));
    set(ctx, "privacy_sandbox.m1.ad_measurement_enabled", |v| v.set_bool(0));
    crate::engine::dbg(|| {
        let b = |n: &str| ctx.preference(Some(&n.into())).map(|v| v.int().max(v.bool()));
        format!("prefs: do_not_track={:?} cookie_controls_mode={:?} https_only={:?} js={:?}", b("enable_do_not_track"), b("profile.cookie_controls_mode"), b("https_only_mode_enabled"), b("profile.default_content_setting_values.javascript"))
    });
}

thread_local! {
    static PRIVATE: std::cell::RefCell<Option<RequestContext>> = const { std::cell::RefCell::new(None) };
}

wrap_request_context_handler! {
    struct PrivateInit {}
    impl RequestContextHandler {
        fn on_request_context_initialized(&self, ctx: Option<&mut RequestContext>) {
            if let Some(c) = ctx {
                apply_to(c);
            }
        }
    }
}

/// The context private tabs share: nothing is written to disk (no cookies,
/// cache or history), and it's all gone when the last private tab closes.
pub fn private_context() -> Option<RequestContext> {
    PRIVATE.with(|p| {
        let mut p = p.borrow_mut();
        if p.is_none() {
            let settings = RequestContextSettings { accept_language_list: "en-US,en".into(), ..Default::default() };
            *p = request_context_create_context(Some(&settings), Some(&mut PrivateInit::new()));
        }
        p.clone()
    })
}

/// Forget the private session (called when no private tab is left).
pub fn drop_private_context() {
    PRIVATE.with(|p| *p.borrow_mut() = None);
}
