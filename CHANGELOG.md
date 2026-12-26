# Changelog

All notable changes to toMarkdownMCP.

## Unreleased

### Added — GUI: drop into notes and link localization

- **Drop into notes**: Drag files, images, or URLs into the note editor to add content. Image files are instantly embedded into the vault's attachment folder; other files and URLs show a four-action dialog (Copy into vault & link / Link original location / Convert to new linked note / Convert inline, with oversized content requiring confirmation). Multi-file drops apply a single action to all files. Safari/browser image drags download and embed, with a link fallback if offline.
- **Link localization**: Right-click external links or remote images in the reader to "Store in vault" (download and rewrite the link) or "Convert to markdown note" (create an Imports/ note and rewrite as a wikilink). Palette command "Localize External Links…" scans the entire note for external targets, lists them with per-item actions (images default to Store, links default to Skip), and processes sequentially with failure tolerance.

## v0.5.0 — 2026-12-25

### Fixed

- `convert` (and the `convert_from_source` tool) now converts PDF, office, email, ebook, CSV and markup sources from files, URLs and stdin. Previously it printed their raw content in a code block.
- `batch` (and `batch_convert_files`) now converts HTML, MHTML, webarchive and markup files instead of printing their source.
- `convert_file` accepts `.xhtml` and `.mht`, and upper-case HTML extensions.
- `--title` is applied to RSS and Atom feeds.
- `--base-dir` now applies to `convert`, `batch` and `search`, which accepted it but ignored it. `search` without `--dir` searches the first base directory.
- `search`, and every RAG and knowledge tool that reads files, now sees web pages as converted text instead of HTML source. Existing embeddings indexes are rebuilt on next use.

### Changed

- `--type` / `file_type` with a document or markup format name (`docx`, `rst`, `latex`, ...) converts from that format. Use `text` to get the source in a code block.

### Added

- Manual as a man page, Markdown and HTML in `docs/manual/`.

## v0.4.0 — 2026-12-15

### Security — dependency upgrade

- Upgraded all direct dependencies to their latest releases, clearing the 19 vulnerabilities `cargo audit` reported (in `zip`, `quick-xml`, `calamine`, `lopdf`, `rustls`, `rustls-webpki`, `h2`, `zstd-safe`).
- Replaced the deprecated `serde_yaml` with its maintained fork `serde_norway`.
- **Minimum Rust version is now 1.98.** The Docker image moved to Debian trixie.

### Fixed

- Code block language detection could give a different answer on each run when two languages scored equally. Ties now resolve in a fixed order.
- Re-enabled four ignored tests.

### Changed

- `Cargo.lock` is committed and release builds use `--locked`.
- CI audits dependencies on every push and pull request, and weekly.
- Removed the leftover GUI release workflow and Docker stub (the GUI lives in its own repository).

## v0.3.8 — 2026-08-04

### Fixed — `cargo install` failed on a fresh Linux machine

`reqwest`'s default TLS backend (`default-tls`) links `native-tls`, which on
Linux needs a system OpenSSL plus the `pkg-config` build tool. Neither is
present on a minimal Debian/Ubuntu image, so `cargo install to_markdown_mcp`
failed there with a build-script error that gave no hint the fix was an `apt`
package — `error: failed to run custom build command for openssl-sys`,
`pkg-config` not found.

Switched to `rustls-tls-native-roots`: a pure-Rust TLS stack with no system
library dependency, so `cargo install` now works on a bare machine with only
the Rust toolchain. It still trusts the OS certificate store rather than a
bundled root list (`rustls-tls-webpki-roots` would not), matching
`native-tls`'s behaviour — so this does not change which certificate
authorities are trusted, including custom internal CAs some environments
install into the OS store.

Verified `openssl-sys` and `native-tls` no longer appear anywhere in the
dependency tree, on every target — not just the Linux one that failed.

## v0.3.7 — 2026-08-04

Version bump only. No functional changes since v0.3.0 — the code, the tool
catalogue, and the conversion behaviour are identical. Versions 0.3.1 through
0.3.6 were never published.

## v0.3.0 — 2026-08-04

Rebuilds the two web-ingestion paths. **This release changes default
behaviour**: a URL now converts as HTML instead of being wrapped in a code
fence, `script`/`style` text is stripped, and relative links are made absolute.
Each is controllable by a new optional parameter, but callers relying on the
old output will see different results — hence the minor bump rather than a
patch.

### Fixed — web ingestion: `convert_from_source` and `browser_open_url`

**`convert_from_source` now reads bytes, not text, and detects the format from
the content.** It previously decoded every source as UTF-8 and picked a
converter from the file extension alone.

- **A plain URL now converts as HTML.** `https://example.com` has no path
  extension, so the raw HTML used to be dumped inside a bare code fence. The
  format is now resolved from `file_type` → `Content-Disposition` filename →
  URL/file extension → `Content-Type` → a content sniff.
- **`.mhtml` and `.webarchive` are supported by `convert_from_source`**, not
  just `convert_file`. `.webarchive` is a binary plist and previously failed
  outright on `read_to_string`.
- **MHTML is really MIME-decoded.** The old scanner did no
  `Content-Transfer-Encoding` handling at all, so Chrome-saved archives — which
  are `quoted-printable` — converted to `=3D`-littered text with soft line
  breaks intact. Parsing now goes through `mail_parser`, handling
  quoted-printable/base64, per-part charsets, nested multiparts, and both
  quoted and bare `boundary=` (the old code required a quoted boundary, so a
  Chrome archive failed with "No MIME boundary found"). On a framed page the
  part named by `Snapshot-Content-Location` is used rather than the first
  `text/html` part.
- **Safari webarchives actually load.** Only the bare `MainResource`/`Data` key
  names were handled; real Safari archives use
  `WebMainResource`/`WebResourceData`. Both spellings are now accepted, with a
  case-insensitive fallback.
- **Character encodings follow the browser rules** — BOM → declared charset
  (HTTP header, MIME part, or webarchive `WebResourceTextEncodingName`) →
  `<meta charset>` → UTF-8 with a windows-1252 fallback. Non-UTF-8 pages used
  to fail hard via `String::from_utf8`.
- **`script`/`style`/`noscript`/`template` text no longer leaks** into the
  Markdown (`strip_scripts: false` to opt out).
- **Relative links and images are made absolute** against the document's own
  address, honouring `<base href>` (`resolve_relative_urls: false` to opt out).
  Local files are left alone, where relative links still point somewhere useful.
- **`extract_blockquotes` was advertised but ignored.** The schema listed it;
  `convert_html_with_flags` never read it. Now wired up, which also fixes it for
  `browser_capture_markdown`.
- **Fixed a panic** in `get_webarchive_info`: `&url[..47]` sliced a UTF-8 string
  at a byte offset and crashed on any resource URL with a multi-byte character
  near position 47.
- Added `timeout_seconds` (URL fetches previously had **no timeout at all**),
  `max_bytes`, `user_agent`, `strip_scripts`, `resolve_relative_urls`, and
  `include_resource_manifest`. A single shared HTTP client now reuses
  connections instead of building one per request.
- The directory-source error named `list_files_in_directory`, a tool that does
  not exist; it now names `list_directory_files`.

**HTML output correctness** (found converting real pages):

- **Conversion is now byte-stable.** `scraper` stores element attributes in a
  `HashMap` unless its `deterministic` feature is enabled, and the body
  round-trip re-serializes them — so Rust's per-process hash seed reordered
  attributes on every run. Converting the same page twice produced a spurious
  diff, which matters for notes kept in git or a synced vault. The feature is
  now on, and source attribute order is preserved.
- **`<title>` entities are decoded.** `inner_html()` left character references
  encoded, so a page titled `A &gt; B` produced a literal `# A &gt; B` heading.
  Titles are also collapsed to one line — a multi-line `<title>` silently broke
  the heading at the first newline. Same fix applied to extracted `<h1>` text.
- **YAML frontmatter is valid.** `metadata_to_yaml_frontmatter` quoted only
  values containing `:`, `"`, newlines, or edge spaces. Real metadata broke it:
  `twitter:creator: @handle` was unparseable (`@` cannot start a plain scalar,
  failing the *whole* block), and `theme-color: #FFFFFF` silently became `null`
  because an unquoted `#` starts a comment. Quoting now covers every YAML
  indicator character, `": "`/trailing `:`/`" #"`, and control characters, with
  proper escaping. Keys no longer contain a colon either — nested Open Graph
  properties produced the ambiguous key `og-image:height`.

**`browser_open_url`:**

- **New `wait_until` strategy** — `load`, `domcontentloaded`, `networkidle`, or
  `selector` (with `wait_for_selector`) — replacing a fixed sleep. Waits are
  polled, so a page that finishes before the wait starts is detected at once
  instead of blocking until the timeout.
- **The HTTP status is reported**, so a 404 or 500 is called out instead of the
  error page being silently converted as content.
- **URLs are validated**: a bare host gets `https://`, and `file:`/`javascript:`/
  `data:` are refused with an explanation instead of a raw CDP error.
- **Default viewport is now 1440x900.** Chromium's 800x600 default made sites
  serve mobile layouts and left viewport-lazy images unloaded.
- **A dead browser is reported as such.** The CDP event loop's exit is now
  tracked, so a session whose window the user closed says so rather than
  failing with a protocol error.
- **No more leaks.** A failure after launch used to orphan the Chromium process
  and its temp profile; every error path now tears both down. Stale
  `to_markdown_mcp-browser-*` profiles older than an hour are swept at launch.
- **The server no longer hangs on exit** with a browser session open — it closed
  neither the browser nor the session when stdin closed, so the process stayed
  alive holding an orphaned Chromium.
- New `viewport_width`/`viewport_height`, `stealth`, `extra_headers`, `locale`,
  `timezone`, and `profile_dir` (a persistent profile, so logins survive between
  sessions). Chromium now launches with `--disable-dev-shm-usage`, and with
  `--no-sandbox` when running as root, so containers work.
- The global session lock is released before navigating, so a concurrent library
  caller can close a session while a slow page is still loading. (The MCP stdio
  server handles requests sequentially, so this matters only to embedders.)

## gui-v0.3.0 — 2026-07-18 (GUI-only release)

toMarkdown Viewer 0.3.0. The `to_markdown_mcp` crate is unchanged (stays 0.2.0 on crates.io).

### Added — GUI: reading polish

- **Image lightbox**: click any image in the reader to zoom; Esc or click closes
- **Reading-progress bar** at the top of the reader pane
- **Keyboard-shortcut cheat sheet**: press `?` for a complete overlay of every binding
- **Text sizing**: Cmd/Ctrl+= / − / 0 (clamped 11–24 px) plus a line-height setting, both persisted
- **Print polish**: clean page output with no app chrome and no mid-block page breaks in code/tables

### Added — GUI: Rust-first hybrid editing

- **Rust-computed syntax highlighting** in split-source mode (backdrop overlay): headings, bold, italic, inline code, wikilinks, links, blockquotes, list markers, fenced code blocks, and frontmatter rendered live as you type
- **Live-block highlighting**: in Typora-style live mode, the active editing block is highlighted for better focus
- **`[[` wikilink autocomplete** (shared between source and live modes): ranked results by title prefix, substring, then alias; navigate with Arrow Up/Down, accept with Enter/Tab, dismiss with Escape
- **Silent autosave**: 1.2-second debounce after typing stops; saves atomically without toast notifications in split mode
- **Proportional scroll sync**: editor ↔ preview in split mode stay aligned as you scroll either pane
- **Render-block caching**: performance optimization for long notes and frequent mode switches

## gui-v0.2.0 — 2026-07-16 (GUI-only release)

toMarkdown Viewer 0.2.0. The `to_markdown_mcp` crate is unchanged (stays 0.2.0 on crates.io).

### Added

- **Import / convert bar**: Import… toolbar panel plus drag-and-drop conversion of any pipeline-supported file (PDF, DOCX, XLSX, PPTX, EPUB, EML, HTML, CSV, AsciiDoc, Org, LaTeX, …) and pasted URLs to Markdown; auto-saves into the vault's `Imports/` folder (deduped filenames) and opens in a new tab, or Save As when no vault is open
- **Text analysis**: tabbed overlay (Summary / Words / Characters / Tokens) with exact OpenAI token counts, an Anthropic/Claude estimate, and complete frequency tables (rank, item, count, share %); opened from the clickable status-bar counter or the palette; the status bar shows a live token estimate
- **Feedback**: toast notifications, busy spinners on long actions, human-readable error messages, empty-state hints in Search/Tags/Tasks/backlinks panes
- **Accessibility**: ARIA dialogs with focus trap + restore, keyboard-activatable tree/tabs/results with visible focus outlines
- **Zen mode shortcut** (Cmd+Shift+Z; also hides the tab bar); always-visible themed scrollbars

### Fixed

- Dark-theme syntax highlighting was unreadable for JSON (and other deep-selector grammars): light-theme CSS rules with very high specificity leaked into dark mode; light rules are now hard-scoped per theme
- Import Save As dialog could deadlock the app (blocking dialog on the main thread)
- Note content (frontmatter, tags, backlink context, search snippets) is HTML-escaped in the sidebar; theme colors (errors, callouts, highlights, shadows) are token-driven across all four themes

## v0.2.0 — 2026-07-16

### Added — CLI

The binary is now a standalone CLI alongside its MCP-server and TUI roles (argument parsing moved to clap; `--base-dir`, `tui`, and no-args server mode unchanged):

- `convert <SOURCE> [-o FILE] [--type LANG] [--line-numbers] [--title T]` — file, URL, or stdin → Markdown
- `batch <FILES>... [-o FILE]` — combined document for up to 10 files
- `search <QUERY> --dir <DIR>` — ranked full-text search
- `tools [TOOL_NAME]` — tool catalog / per-tool help. Detailed help now works for **all 62 tools**: unknown names fall back to rendering the tool's schema (previously most tools answered "Unknown tool")

### Added — MCP protocol depth

- `resources/list` / `resources/read`: files under the `--base-dir` vault(s) exposed as `file://` resources (capped at 1000; reads confined to the base dirs; non-Markdown formats converted to Markdown on read)
- `prompts/list` / `prompts/get`: `summarize_note`, `ingest_url`, `vault_health` templates
- `initialize` now declares `resources` and `prompts` capabilities

### Added — vector embeddings (opt-in)

- `retrieve_context`, `find_related_notes`, `find_duplicates`, `cluster_documents` accept `embeddings: true` for vector-similarity ranking
- Real sentence embeddings (all-MiniLM-L6-v2 via fastembed/ONNX) behind the optional `embeddings` cargo feature; deterministic hashed-vector fallback otherwise, so the flag never fails outright
- Chunk vectors persist per directory in `.tomarkdown/embeddings_index.json`, re-embedded incrementally by mtime
- `find_duplicates` gains `min_similarity` (cosine, default 0.9) for embeddings mode

### Added — desktop GUI (in-repo, not part of the published crate)

`gui/` contains **toMarkdown Viewer**, a Tauri desktop app sharing this crate as a library: file-tree/vault browsing, live preview with file watching, Obsidian-grade navigation (wikilinks, backlinks, tags, graph, quick switcher), Typora-style in-place block editing, callouts/math/Mermaid/syntax-highlighted rendering, AI actions, DOCX/RTF/HTML export, native macOS menu and `.md` file associations. Build with `cargo run -p to_markdown_gui`; bundle with `cargo tauri build` from `gui/`. See `docs/gui/GUI.md`.

### Changed / hardening

- Files over 10 MB: plain text/code streams through a single pre-sized buffer; structured formats (HTML/documents/markup) are refused with guidance and a `max_bytes` override on `convert_file`; the same gate protects RAG directory scans
- JSON-RPC error taxonomy: missing/invalid arguments return `-32602 Invalid params` naming the parameter; execution failures return `-32603` with the real cause (previously a generic "Internal error")
- Crate restructured as a library + binary (Cargo workspace); `cargo clippy -D warnings` clean and enforced in CI; end-to-end JSON-RPC integration tests per tool family

## v0.1.1 — 2026-07-10

### Fixed — MCP protocol compliance (critical)

v0.1.0 could not connect to Claude Desktop or other strict MCP clients:

- Implemented the `initialize` handshake (returns protocolVersion echoing the client's, tools capability, serverInfo) and `ping`
- Request `id` now accepts numbers as well as strings (clients send `id: 0`); responses echo it verbatim; parse errors respond with `id: null`
- JSON-RPC notifications (e.g. `notifications/initialized`) are consumed silently instead of receiving Method-not-found errors
- Responses no longer emit a `null` for the unused `result`/`error` key — strict client schemas reject messages carrying both

### Added

- `--base-dir DIR` server flag (repeatable / comma-separated for multiple vaults): relative tool paths resolve against the configured directories (first existing match wins; new files go to the first dir), `vault_path`/`directory` parameters become optional (default to the first dir), and `tui` with no path opens the first dir. Fully backward compatible when the flag is absent.

## v0.1.0 — 2026-07-06

First public release. 🎉

### MCP server — 62 tools over JSON-RPC 2.0 stdio

- **Format conversion**: 60+ programming languages; HTML/HTM/MHTML/webarchive with rich extraction options (metadata frontmatter, tables, links, images, forms, comments, definition lists, TOC, code-language detection); documents (PDF, DOCX, DOC, RTF, ODT), spreadsheets (XLSX, XLS, ODS, CSV), presentations (PPTX, ODP), email (EML), ebooks (EPUB, MOBI), feeds (RSS/Atom), and markup (MediaWiki, RST, AsciiDoc, Org, LaTeX, Textile); sources: files, URLs, stdin, directories.
- **Browser web capture** (Chromium via chromiumoxide): `browser_open_url` / `browser_capture_markdown` / `browser_close` with human-in-the-loop support — open a visible window, solve CAPTCHAs or log in, then capture the rendered DOM as Markdown. One-shot headless mode for JS-rendered pages.
- **Obsidian vault suite** (11 tools): full wikilink grammar (`[[target#heading|alias]]`, `#^block`, embeds, code-fence awareness), shortest-path link resolution, backlinks with context, vault index (tags, aliases, broken/ambiguous links, orphans), search (tag/alias/frontmatter-field/text), tasks with all checkbox states + Tasks-plugin dates, `.canvas` → Markdown, Dataview inline fields, `.obsidian` config, templated note/daily-note creation, and link-rewriting rename (dry-run default).
- **RAG & knowledge toolkit**: heading-aware chunking, retrieval with budgeting and citations, knowledge index, outlines, ranked content search, tags/keywords/entities/Q&A extraction, related-notes similarity, near-duplicate detection, clustering, readability and language detection, corpus statistics.
- **Text analytics**: `analyze_text` — words/characters/spaces/tokens plus sorted frequency tables for words, characters, and tokens; modular provider-aware tokenization (OpenAI tiktoken exact; Anthropic cl100k proxy clearly flagged as estimate; Meta/Qwen/DeepSeek exact via HuggingFace tokenizer.json; Grok/heuristic estimates flagged).
- **File & vault operations**: token-efficient file summaries, batch conversion, search with context, frontmatter property editing, section-safe appends, table upserts, TODO extraction, and more.
- **Claude-backed generation** (optional, `ANTHROPIC_API_KEY`): abstractive summaries, RAG Q&A with citations, tagging, translation, classification.

### Terminal UI (`to_markdown_mcp tui <path>`)

- Typographic Markdown rendering: styled headings (ATX + setext), boxed frontmatter properties, re-aligned pipe tables, syntax-highlighted code fences (syntect), callout boxes with icons, checkbox glyphs, bullet/number lists with hanging indents, link/URL cleanup.
- Vault-aware navigation: file tree grouped by directory, `[[wikilink]]` following with Obsidian resolution, backlink/tag title bar, breadcrumbs.
- Interaction: in-note search with match highlighting (`/`, `n/N`), mouse support (scroll, click-to-open, click-twice-to-follow), zen mode (`z`), dark/light themes (`T`), raw-source toggle (`r`), text-stats popup (`s`), help overlay (`?`), live reload on external edits, scrollbar, reading-width cap.

### Quality

- 272 unit/integration tests; fixture Obsidian vault; pyte-based TUI verification harness (`developer_examples/`).
- Logs to stderr (stdout reserved for JSON-RPC).
