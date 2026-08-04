# Browser Tools (Chromium-based Web Capture)

Three tools drive a real Chromium browser to fetch web pages that plain HTTP
fetching (`convert_from_source`) cannot handle: JavaScript-rendered content,
bot checks, cookie walls, CAPTCHAs, and login-gated pages.

The browser session is **shared across tool calls**, enabling a
human-in-the-loop workflow: open a visible window, interact with the page
yourself, then capture the result as Markdown.

## Requirements

A Chromium-based browser installed locally — Google Chrome, Chromium, or
Microsoft Edge. Auto-detected from standard locations (e.g.
`/Applications/Google Chrome.app` on macOS); override with the `CHROME`
environment variable pointing at the browser executable.

## Tools

### `browser_open_url`

Launch Chromium and navigate to a URL. Returns once the requested readiness
condition is met, leaving the session open.

| Parameter | Type | Required | Default | Description |
|-----------|------|----------|---------|-------------|
| url | string | yes | – | URL to open. A bare host (`example.com`) gets `https://`; non-http(s) schemes are refused |
| visible | boolean | no | false | Show the browser window for human interaction |
| wait_until | string | no | load | `load`, `domcontentloaded`, `networkidle`, or `selector` |
| wait_for_selector | string | no | – | CSS selector to wait for; implies `wait_until: selector` |
| wait_seconds | integer | no | 0 | Extra settle time after the wait condition is met |
| timeout_seconds | integer | no | 30 | Navigation timeout |
| viewport_width | integer | no | 1440 | Viewport width in px |
| viewport_height | integer | no | 900 | Viewport height in px |
| user_agent | string | no | – | Custom User-Agent string |
| stealth | boolean | no | false | Mask `navigator.webdriver` and related automation fingerprints |
| extra_headers | object | no | – | Extra HTTP headers sent with every request |
| locale | string | no | – | Locale override, e.g. `de-DE` |
| timezone | string | no | – | Timezone override, e.g. `Europe/Madrid` |
| profile_dir | string | no | – | Persistent Chrome profile so logins survive between sessions |

The result reports the final URL, page title, **HTTP status**, the wait
condition that was satisfied, and the viewport. A status of 400 or above is
called out explicitly, so an error page is not silently converted as content.

**Choosing `wait_until`:**

- `load` — the default; every subresource has loaded.
- `domcontentloaded` — faster, for server-rendered pages where you only need markup.
- `networkidle` — for single-page apps that fetch their content *after* load.
- `selector` — most precise: wait for the element that holds the content.

Waits are polled rather than event-driven, so a page that finishes before the
wait begins is detected immediately instead of blocking until the timeout.

On navigation timeout the session **stays open** so you can retry or capture
the partial page; the error names which condition was not met. Calling
`browser_open_url` again replaces the existing session.

**Viewport matters.** The Chromium default of 800x600 makes many sites serve
their mobile layout and leaves viewport-lazy images unloaded, so the default
here is a desktop 1440x900.

### `browser_capture_markdown`

Capture the current rendered DOM (`page.content()`) and convert it to
Markdown through the same HTML pipeline as `convert_from_source`.

| Parameter | Type | Required | Default | Description |
|-----------|------|----------|---------|-------------|
| url | string | no | – | Navigate here first; opens a headless session if none exists |
| wait_until | string | no | load | Readiness condition when `url` is given (see above) |
| wait_for_selector | string | no | – | CSS selector to wait for before capturing |
| wait_seconds | integer | no | 0 | Extra settle time when `url` is given |
| timeout_seconds | integer | no | 30 | Navigation timeout when `url` is given |
| resolve_relative_urls | boolean | no | true | Rewrite relative links/images to absolute URLs |
| extract_metadata | boolean | no | false | YAML frontmatter from page metadata |
| preserve_css_hints | boolean | no | false | CSS hints as HTML comments |
| generate_toc | boolean | no | false | Table of contents from headings |
| toc_max_level | integer | no | 3 | Max TOC heading level (1–6) |
| extract_images | boolean | no | false | Process images |
| image_format | string | no | link | `link`, `reference`, or `base64` |
| convert_tables | boolean | no | false | HTML tables → Markdown tables |
| extract_forms | boolean | no | false | Extract form structure |
| preserve_comments | boolean | no | false | Preserve HTML comments |
| extract_links | boolean | no | false | Link summary |
| analyze_headings | boolean | no | false | Heading structure analysis |
| extract_definition_lists | boolean | no | false | Definition list extraction |
| extract_blockquotes | boolean | no | false | Blockquote extraction |

### `browser_close`

Close the browser session and free resources. No parameters.

The session is also closed automatically when the MCP server's stdin closes, so
a client that disconnects without calling `browser_close` does not leave a
Chromium process or a temp profile behind.

## Workflows

**One-shot JS-rendered page (headless):**

```json
{"name": "browser_capture_markdown", "arguments": {"url": "https://spa-site.example", "wait_until": "networkidle", "convert_tables": true}}
```

**Wait for the element that holds the content:**

```json
{"name": "browser_open_url", "arguments": {"url": "https://app.example/report", "wait_until": "selector", "wait_for_selector": "table.results"}}
```

**Reuse a login across runs:**

1. `browser_open_url` with `{"url": "https://gated.example/login", "visible": true, "profile_dir": "/path/to/profile"}` and log in.
2. Later runs pass the same `profile_dir` and are already authenticated. The
   directory is *not* deleted on `browser_close`.

**Human-in-the-loop (CAPTCHA / login):**

1. `browser_open_url` with `{"url": "https://gated.example", "visible": true}` — a Chrome window opens.
2. You solve the CAPTCHA / log in / dismiss banners in that window.
3. `browser_capture_markdown` with `{}` — converts the page as it now stands.
4. `browser_close` when done.

Because `browser_open_url` returns as soon as the page loads, the MCP server
is never blocked while you interact with the window.

## Implementation notes

- Built on [`chromiumoxide`](https://crates.io/crates/chromiumoxide) (Chrome
  DevTools Protocol, tokio runtime) in `src/browser.rs`.
- One global session (`tokio::sync::Mutex<Option<BrowserSession>>`); the CDP
  event loop runs on a spawned tokio task for the browser's lifetime. The lock
  is released before navigating, so a concurrent library caller can close a
  session while a slow page is still loading. (The MCP stdio server handles
  requests sequentially, so this matters only to embedders of the crate.)
- The event-loop task records when it ends. A session whose browser died — the
  user closed the window, Chromium crashed — is reported as
  "the browser session has ended" rather than a raw CDP protocol error.
- HTTP status comes from the page's own Navigation Timing entry
  (`responseStatus`), available in Chromium 109+. It is best-effort and simply
  omitted on older builds.
- Chromium is launched with `--disable-dev-shm-usage` (containers have a tiny
  `/dev/shm`) and, when running as root, `--no-sandbox` — Chromium refuses to
  sandbox as root, which is the default user in many images. Force it with
  `CHROME_NO_SANDBOX=1`.
- Temp profiles are named `to_markdown_mcp-browser-<uuid>`; each launch sweeps
  ones older than an hour so a crashed run does not accumulate profiles.
- HTML → Markdown conversion reuses `convert_html_with_flags` in
  `src/main.rs`, the same pipeline `convert_from_source` uses.
