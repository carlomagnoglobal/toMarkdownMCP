//! A live Chromium session, shared across MCP tool calls so a human can
//! interact with the page (CAPTCHA, login, cookie banner) between
//! `browser_open_url` and `browser_capture_markdown`.

use anyhow::{anyhow, Context, Result};
use chromiumoxide::browser::{Browser, BrowserConfig};
use chromiumoxide::cdp::browser_protocol::emulation::{
    SetLocaleOverrideParams, SetTimezoneOverrideParams,
};
use chromiumoxide::cdp::browser_protocol::network::{Headers, SetExtraHttpHeadersParams};
use chromiumoxide::handler::viewport::Viewport;
use chromiumoxide::Page;
use futures::StreamExt;
use once_cell::sync::Lazy;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::Mutex;
use tokio::task::JoinHandle;

pub struct BrowserSession {
    browser: Browser,
    handler_task: JoinHandle<()>,
    page: Page,
    user_data_dir: PathBuf,
    /// False when the caller supplied `profile_dir`, in which case the profile
    /// must survive so logins persist between sessions.
    ephemeral_profile: bool,
    /// Cleared by the CDP event loop when it ends, i.e. when the browser dies
    /// or the user closes the window.
    alive: Arc<AtomicBool>,
}

static SESSION: Lazy<Mutex<Option<BrowserSession>>> = Lazy::new(|| Mutex::new(None));

pub const DEFAULT_NAV_TIMEOUT_SECS: u64 = 30;
/// The headless default of 800x600 makes sites serve mobile layouts and
/// leaves viewport-lazy images unloaded; a desktop size captures far more.
pub const DEFAULT_VIEWPORT: (u32, u32) = (1440, 900);
/// Temp profile directories are named with this prefix so stale ones left by a
/// crashed run can be identified and swept.
const PROFILE_PREFIX: &str = "to_markdown_mcp-browser-";

/// How the session's browser process is configured. Only applies when a new
/// browser is launched.
#[derive(Debug, Clone)]
pub struct BrowserOptions {
    pub visible: bool,
    pub user_agent: Option<String>,
    pub viewport: (u32, u32),
    /// Reuse a persistent profile directory so cookies and logins survive.
    pub profile_dir: Option<PathBuf>,
    /// Mask the automation fingerprints most bot walls check.
    pub stealth: bool,
    pub extra_headers: BTreeMap<String, String>,
    pub locale: Option<String>,
    pub timezone: Option<String>,
    pub timeout: Duration,
}

impl Default for BrowserOptions {
    fn default() -> Self {
        Self {
            visible: false,
            user_agent: None,
            viewport: DEFAULT_VIEWPORT,
            profile_dir: None,
            stealth: false,
            extra_headers: BTreeMap::new(),
            locale: None,
            timezone: None,
            timeout: Duration::from_secs(DEFAULT_NAV_TIMEOUT_SECS),
        }
    }
}

/// When a navigation is considered finished.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WaitUntil {
    /// `document.readyState === "complete"` — every subresource loaded.
    Load,
    /// `document.readyState` is at least `interactive` — the DOM is parsed.
    DomContentLoaded,
    /// Loaded, and no new subresource requests for a quiet period. Best for
    /// single-page apps that fetch their content after load.
    NetworkIdle,
    /// A CSS selector matches, for pages that render content asynchronously.
    Selector(String),
}

impl WaitUntil {
    /// Parse the `wait_until` tool parameter, pairing `selector` with
    /// `wait_for_selector`.
    pub fn parse(wait_until: Option<&str>, selector: Option<&str>) -> Result<Self> {
        // A selector alone implies the selector strategy.
        if wait_until.is_none() {
            if let Some(sel) = selector.filter(|s| !s.trim().is_empty()) {
                return Ok(Self::Selector(sel.to_string()));
            }
            return Ok(Self::Load);
        }

        match wait_until.unwrap_or("").trim().to_ascii_lowercase().as_str() {
            "" | "load" => Ok(Self::Load),
            "domcontentloaded" | "dom" => Ok(Self::DomContentLoaded),
            "networkidle" | "networkidle0" | "idle" => Ok(Self::NetworkIdle),
            "selector" => selector
                .filter(|s| !s.trim().is_empty())
                .map(|s| Self::Selector(s.to_string()))
                .ok_or_else(|| {
                    anyhow!("wait_until=\"selector\" requires wait_for_selector to be set")
                }),
            other => Err(anyhow!(
                "Unknown wait_until \"{}\". Use load, domcontentloaded, networkidle, or selector.",
                other
            )),
        }
    }

    fn describe(&self) -> String {
        match self {
            Self::Load => "load".to_string(),
            Self::DomContentLoaded => "domcontentloaded".to_string(),
            Self::NetworkIdle => "networkidle".to_string(),
            Self::Selector(sel) => format!("selector `{}`", sel),
        }
    }
}

#[derive(Debug, Clone)]
pub struct NavOptions {
    pub wait_until: WaitUntil,
    /// Extra settle time after the wait condition is met.
    pub wait_seconds: u64,
    pub timeout: Duration,
}

impl Default for NavOptions {
    fn default() -> Self {
        Self {
            wait_until: WaitUntil::Load,
            wait_seconds: 0,
            timeout: Duration::from_secs(DEFAULT_NAV_TIMEOUT_SECS),
        }
    }
}

#[derive(Debug, Default)]
pub struct PageInfo {
    pub url: String,
    pub title: Option<String>,
    /// HTTP status of the main document, when the browser reports one.
    pub status: Option<u16>,
    /// Which wait condition was satisfied.
    pub waited_for: Option<String>,
}

fn chrome_not_found_hint(err: impl std::fmt::Display) -> anyhow::Error {
    anyhow!(
        "Failed to start Chromium: {}. Install Google Chrome or Chromium \
         (e.g. \"/Applications/Google Chrome.app\") or set the CHROME environment \
         variable to the browser executable path.",
        err
    )
}

fn session_ended_error() -> anyhow::Error {
    anyhow!(
        "The browser session has ended — the window was closed or Chromium exited. \
         Call browser_open_url to start a new session."
    )
}

/// Accept a bare host (`example.com/path`) and reject schemes the browser
/// tools must not open. Without this, a bad scheme surfaced as a raw CDP error.
pub fn normalize_url(input: &str) -> Result<String> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Err(anyhow!("url must not be empty"));
    }

    let candidate = match url::Url::parse(trimmed) {
        Ok(parsed) => parsed,
        // No scheme at all: assume https, the overwhelmingly likely intent.
        Err(url::ParseError::RelativeUrlWithoutBase) => url::Url::parse(&format!("https://{}", trimmed))
            .map_err(|e| anyhow!("Invalid URL '{}': {}", trimmed, e))?,
        Err(e) => return Err(anyhow!("Invalid URL '{}': {}", trimmed, e)),
    };

    match candidate.scheme() {
        "http" | "https" => Ok(candidate.to_string()),
        other => Err(anyhow!(
            "Refusing to open a '{}:' URL. browser_open_url accepts http:// and https:// only; \
             use convert_file for local files.",
            other
        )),
    }
}

/// Remove profile directories left behind by runs that exited without calling
/// `browser_close`. Anything touched in the last hour is left alone so a
/// concurrent session is never disturbed.
fn sweep_stale_profiles() {
    let Ok(entries) = std::fs::read_dir(std::env::temp_dir()) else { return };
    let cutoff = std::time::SystemTime::now() - Duration::from_secs(3600);

    for entry in entries.flatten() {
        let name = entry.file_name();
        if !name.to_string_lossy().starts_with(PROFILE_PREFIX) {
            continue;
        }
        let stale = entry
            .metadata()
            .and_then(|m| m.modified())
            .map(|modified| modified < cutoff)
            .unwrap_or(false);
        if stale {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
}

/// True when Chromium's sandbox cannot be used. Chromium refuses to sandbox as
/// root, which is the default user in most container images, so a
/// `docker run --user root` would otherwise fail to launch at all.
fn needs_no_sandbox() -> bool {
    if std::env::var("CHROME_NO_SANDBOX").is_ok_and(|v| v != "0") {
        return true;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        // /proc/self is owned by the calling process's uid; absent on
        // non-Linux unices, where we simply assume a sandbox is usable.
        return std::fs::metadata("/proc/self")
            .map(|m| m.uid() == 0)
            .unwrap_or(false);
    }
    #[cfg(not(unix))]
    false
}

async fn launch(opts: &BrowserOptions) -> Result<BrowserSession> {
    sweep_stale_profiles();

    // A unique profile dir per session avoids Chrome's ProcessSingleton lock
    // colliding with the user's running Chrome or a previous crashed session.
    let (user_data_dir, ephemeral_profile) = match &opts.profile_dir {
        Some(dir) => (dir.clone(), false),
        None => (
            std::env::temp_dir().join(format!("{}{}", PROFILE_PREFIX, uuid::Uuid::new_v4())),
            true,
        ),
    };
    if !ephemeral_profile {
        std::fs::create_dir_all(&user_data_dir)
            .with_context(|| format!("Failed to create profile dir {}", user_data_dir.display()))?;
    }

    let (width, height) = opts.viewport;
    let mut builder = BrowserConfig::builder()
        .user_data_dir(&user_data_dir)
        .viewport(Viewport {
            width,
            height,
            ..Viewport::default()
        })
        .window_size(width, height)
        .launch_timeout(opts.timeout.max(Duration::from_secs(20)))
        .request_timeout(opts.timeout)
        // /dev/shm is tiny in most containers; without this Chrome crashes on
        // content-heavy pages.
        .arg("--disable-dev-shm-usage")
        .arg("--hide-scrollbars");

    if opts.visible {
        builder = builder.with_head();
    } else {
        builder = builder.arg("--disable-gpu");
    }
    if needs_no_sandbox() {
        builder = builder.no_sandbox();
    }

    let config = builder.build().map_err(chrome_not_found_hint)?;

    let (browser, mut handler) = Browser::launch(config)
        .await
        .map_err(chrome_not_found_hint)?;

    // Drive the CDP event loop for the lifetime of the browser, recording when
    // it ends so a later capture can explain itself instead of failing with a
    // raw protocol error.
    let alive = Arc::new(AtomicBool::new(true));
    let alive_flag = Arc::clone(&alive);
    let handler_task = tokio::spawn(async move {
        while let Some(event) = handler.next().await {
            if event.is_err() {
                break;
            }
        }
        alive_flag.store(false, Ordering::SeqCst);
    });

    // Both fallible steps below tear the browser down on failure. The previous
    // implementation returned early here, leaking the Chrome process and the
    // temp profile directory.
    let page = match browser.new_page("about:blank").await {
        Ok(page) => page,
        Err(e) => {
            teardown(browser, handler_task, &user_data_dir, ephemeral_profile).await;
            return Err(anyhow!("Failed to open a browser tab: {}", e));
        }
    };

    let session = BrowserSession {
        browser,
        handler_task,
        page,
        user_data_dir,
        ephemeral_profile,
        alive,
    };

    if let Err(e) = configure_page(&session.page, opts).await {
        close_session(session).await;
        return Err(anyhow!("Failed to configure the browser page: {}", e));
    }

    Ok(session)
}

async fn configure_page(page: &Page, opts: &BrowserOptions) -> Result<()> {
    match (&opts.user_agent, opts.stealth) {
        // Stealth mode patches navigator.webdriver and friends, which is what
        // most bot checks actually look at.
        (Some(ua), true) => {
            page.enable_stealth_mode_with_agent(ua).await?;
        }
        (None, true) => page.enable_stealth_mode().await?,
        (Some(ua), false) => {
            page.set_user_agent(ua.as_str()).await?;
        }
        (None, false) => {}
    }

    if !opts.extra_headers.is_empty() {
        let headers = Headers::new(serde_json::to_value(&opts.extra_headers)?);
        page.execute(SetExtraHttpHeadersParams::new(headers)).await?;
    }
    if let Some(locale) = &opts.locale {
        page.emulate_locale(SetLocaleOverrideParams {
            locale: Some(locale.clone()),
        })
        .await?;
    }
    if let Some(timezone) = &opts.timezone {
        page.emulate_timezone(SetTimezoneOverrideParams::new(timezone.clone()))
            .await?;
    }
    Ok(())
}

/// Navigate and wait for the requested readiness condition.
///
/// The wait is *polled* rather than event-driven: a page that finishes loading
/// before a listener is registered would leave an event wait hanging until the
/// timeout, whereas the first poll simply observes that it is already done.
async fn navigate(page: &Page, url: &str, opts: &NavOptions) -> Result<()> {
    let navigation = async {
        page.goto(url).await?;
        wait_for_condition(page, &opts.wait_until).await
    };

    tokio::time::timeout(opts.timeout, navigation)
        .await
        .map_err(|_| {
            anyhow!(
                "Navigation to {} did not reach `{}` within {}s. The browser session remains \
                 open; retry, relax wait_until, raise timeout_seconds, or call \
                 browser_capture_markdown to capture whatever loaded.",
                url,
                opts.wait_until.describe(),
                opts.timeout.as_secs()
            )
        })??;

    if opts.wait_seconds > 0 {
        tokio::time::sleep(Duration::from_secs(opts.wait_seconds)).await;
    }
    Ok(())
}

const POLL_INTERVAL: Duration = Duration::from_millis(100);
/// A network is "idle" once no new subresource has been requested for this long.
const IDLE_QUIET_PERIOD: Duration = Duration::from_millis(500);

/// Poll until the readiness condition holds. Caller-imposed timeout bounds this.
async fn wait_for_condition(page: &Page, wait_until: &WaitUntil) -> Result<()> {
    match wait_until {
        WaitUntil::DomContentLoaded => {
            poll_until(page, "document.readyState !== 'loading'").await
        }
        WaitUntil::Load => poll_until(page, "document.readyState === 'complete'").await,
        WaitUntil::Selector(selector) => {
            // JSON-encode so a selector containing quotes cannot break out of
            // the expression.
            let literal = serde_json::to_string(selector)?;
            poll_until(
                page,
                &format!("document.querySelector({}) !== null", literal),
            )
            .await
        }
        WaitUntil::NetworkIdle => {
            poll_until(page, "document.readyState === 'complete'").await?;
            wait_for_network_idle(page).await
        }
    }
}

/// Evaluate a boolean expression repeatedly until it is true.
async fn poll_until(page: &Page, expression: &str) -> Result<()> {
    loop {
        let satisfied = page
            .evaluate_expression(expression)
            .await
            .ok()
            .and_then(|result| result.into_value::<bool>().ok())
            .unwrap_or(false);
        if satisfied {
            return Ok(());
        }
        tokio::time::sleep(POLL_INTERVAL).await;
    }
}

/// Wait until the resource count stops growing — the signal that a
/// single-page app has finished fetching its content.
async fn wait_for_network_idle(page: &Page) -> Result<()> {
    let count = || async {
        page.evaluate_expression("performance.getEntriesByType('resource').length")
            .await
            .ok()
            .and_then(|result| result.into_value::<u64>().ok())
    };

    let mut previous = count().await;
    loop {
        tokio::time::sleep(IDLE_QUIET_PERIOD).await;
        let current = count().await;
        if current.is_some() && current == previous {
            return Ok(());
        }
        previous = current;
    }
}

async fn page_info(page: &Page, waited_for: Option<String>) -> PageInfo {
    PageInfo {
        url: page
            .url()
            .await
            .ok()
            .flatten()
            .unwrap_or_else(|| "unknown".to_string()),
        title: page.get_title().await.ok().flatten(),
        status: http_status(page).await,
        waited_for,
    }
}

/// Read the main document's HTTP status from the Navigation Timing API, so a
/// 404 or 500 is reported instead of silently converting an error page.
/// Best-effort: older Chromium builds do not expose `responseStatus`.
async fn http_status(page: &Page) -> Option<u16> {
    page.evaluate_expression(
        "(performance.getEntriesByType('navigation')[0] || {}).responseStatus || 0",
    )
    .await
    .ok()
    .and_then(|result| result.into_value::<u64>().ok())
    .filter(|status| *status > 0)
    .map(|status| status as u16)
}

/// Open (or replace) the global browser session and navigate to `url`.
/// The session stays alive after this returns so the user can interact
/// with the page before capturing it.
pub async fn open(url: &str, browser_opts: &BrowserOptions, nav: &NavOptions) -> Result<PageInfo> {
    let url = normalize_url(url)?;

    // Tear the old session down before launching, so a failed launch does not
    // leave two browsers running.
    close().await;

    // Install the session *before* navigating, then release the lock. Holding
    // it across a slow load would block browser_close, leaving no way to cancel
    // a page that never finishes.
    let page = install(launch(browser_opts).await?).await;

    let nav_result = navigate(&page, &url, nav).await;
    let info = page_info(&page, Some(nav.wait_until.describe())).await;
    // Keep the session open even on a navigation timeout so the user can
    // intervene or capture the partial page.
    nav_result?;
    Ok(info)
}

/// Capture the rendered HTML of the current page. If `navigate_to` is given,
/// navigates there first (opening a headless session if none exists).
pub async fn capture_html(
    navigate_to: Option<&str>,
    nav: &NavOptions,
) -> Result<(String, PageInfo)> {
    let url = navigate_to.map(normalize_url).transpose()?;

    let page = match session_state().await {
        SessionState::Live(page) => page,
        SessionState::Dead => {
            close().await;
            return Err(session_ended_error());
        }
        SessionState::Absent => {
            if url.is_none() {
                return Err(anyhow!(
                    "No browser session is open. Call browser_open_url first \
                     (or pass a url to browser_capture_markdown)."
                ));
            }
            // A url with no existing session means a one-shot headless capture.
            install(launch(&BrowserOptions::default()).await?).await
        }
    };

    if let Some(url) = url.as_deref() {
        navigate(&page, url, nav).await?;
    }
    finish_capture(&page, nav).await
}

enum SessionState {
    Live(Page),
    Dead,
    Absent,
}

/// Inspect the global session under a short lock. Every slow step — launching,
/// navigating, capturing — happens after this returns, so the lock is never
/// held across an await that could take seconds.
async fn session_state() -> SessionState {
    let mut guard = SESSION.lock().await;
    // A pattern guard cannot borrow mutably, so the liveness check is a body.
    match guard.as_mut() {
        Some(session) => match session.is_alive() {
            true => SessionState::Live(session.page.clone()),
            false => SessionState::Dead,
        },
        None => SessionState::Absent,
    }
}

/// Install a freshly launched session, closing whatever it replaces, and hand
/// back a handle to its page.
async fn install(session: BrowserSession) -> Page {
    let page = session.page.clone();
    let previous = SESSION.lock().await.replace(session);
    if let Some(previous) = previous {
        close_session(previous).await;
    }
    page
}

async fn finish_capture(page: &Page, nav: &NavOptions) -> Result<(String, PageInfo)> {
    let html = page.content().await.map_err(|e| {
        anyhow!(
            "Failed to capture page content: {}. The browser window may have been \
             closed; call browser_open_url to start a new session.",
            e
        )
    })?;
    let info = page_info(page, Some(nav.wait_until.describe())).await;
    Ok((html, info))
}

impl BrowserSession {
    fn is_alive(&mut self) -> bool {
        if !self.alive.load(Ordering::SeqCst) {
            return false;
        }
        // A browser the user closed has exited; try_wait reports that without
        // blocking.
        !matches!(self.browser.try_wait(), Ok(Some(_)))
    }
}

/// Shut a browser down and reclaim its temp profile. A caller-supplied
/// `profile_dir` is kept so logins survive to the next session.
async fn teardown(
    mut browser: Browser,
    handler_task: JoinHandle<()>,
    user_data_dir: &std::path::Path,
    ephemeral_profile: bool,
) {
    let _ = browser.close().await;
    let _ = browser.wait().await;
    handler_task.abort();
    if ephemeral_profile {
        let _ = tokio::fs::remove_dir_all(user_data_dir).await;
    }
}

async fn close_session(session: BrowserSession) {
    teardown(
        session.browser,
        session.handler_task,
        &session.user_data_dir,
        session.ephemeral_profile,
    )
    .await;
}

/// Close the global browser session if one is open. Returns true if a
/// session was closed.
pub async fn close() -> bool {
    let session = SESSION.lock().await.take();
    match session {
        Some(session) => {
            close_session(session).await;
            true
        }
        None => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn capture_without_session_or_url_errors() {
        // Ensure no session is open, then verify the instructive error.
        close().await;
        let err = capture_html(None, &NavOptions::default())
            .await
            .expect_err("expected error when no session is open");
        assert!(err.to_string().contains("browser_open_url"));
    }

    #[test]
    fn chrome_hint_mentions_env_var() {
        let err = chrome_not_found_hint("no executable found");
        assert!(err.to_string().contains("CHROME"));
        assert!(err.to_string().contains("no executable found"));
    }

    #[test]
    fn bare_hosts_get_an_https_scheme() {
        assert_eq!(normalize_url("example.com").unwrap(), "https://example.com/");
        assert_eq!(
            normalize_url("  example.com/a/b?q=1 ").unwrap(),
            "https://example.com/a/b?q=1"
        );
    }

    #[test]
    fn http_and_https_pass_through() {
        assert_eq!(normalize_url("http://example.com/x").unwrap(), "http://example.com/x");
        assert_eq!(normalize_url("https://example.com/x").unwrap(), "https://example.com/x");
    }

    #[test]
    fn non_web_schemes_are_refused_with_an_explanation() {
        for url in ["file:///etc/passwd", "javascript:alert(1)", "data:text/html,<b>x"] {
            let err = normalize_url(url).unwrap_err().to_string();
            assert!(err.contains("http://"), "{} -> {}", url, err);
        }
        assert!(normalize_url("   ").unwrap_err().to_string().contains("empty"));
    }

    #[test]
    fn wait_until_parses_every_documented_value() {
        assert_eq!(WaitUntil::parse(None, None).unwrap(), WaitUntil::Load);
        assert_eq!(WaitUntil::parse(Some("load"), None).unwrap(), WaitUntil::Load);
        assert_eq!(
            WaitUntil::parse(Some("domcontentloaded"), None).unwrap(),
            WaitUntil::DomContentLoaded
        );
        assert_eq!(
            WaitUntil::parse(Some("NetworkIdle"), None).unwrap(),
            WaitUntil::NetworkIdle
        );
        assert_eq!(
            WaitUntil::parse(Some("selector"), Some("#main")).unwrap(),
            WaitUntil::Selector("#main".into())
        );
    }

    #[test]
    fn a_selector_alone_implies_the_selector_strategy() {
        assert_eq!(
            WaitUntil::parse(None, Some(".article")).unwrap(),
            WaitUntil::Selector(".article".into())
        );
    }

    #[test]
    fn wait_until_rejects_unusable_input() {
        assert!(WaitUntil::parse(Some("selector"), None).is_err());
        let err = WaitUntil::parse(Some("whenever"), None).unwrap_err().to_string();
        assert!(err.contains("networkidle"), "error should list valid values: {}", err);
    }

    #[test]
    fn stale_profile_sweep_keeps_fresh_directories() {
        let fresh = std::env::temp_dir().join(format!("{}sweep-test", PROFILE_PREFIX));
        std::fs::create_dir_all(&fresh).unwrap();
        sweep_stale_profiles();
        assert!(fresh.exists(), "a just-created profile must not be swept");
        std::fs::remove_dir_all(&fresh).ok();
    }

    #[test]
    fn default_viewport_is_desktop_sized() {
        // The chromiumoxide default of 800x600 triggers mobile layouts.
        assert_eq!(BrowserOptions::default().viewport, (1440, 900));
    }
}
