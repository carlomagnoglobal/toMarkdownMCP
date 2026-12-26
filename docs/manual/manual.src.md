## NAME

to_markdown_mcp - convert documents, web pages and code to Markdown; MCP server and vault viewer

## SYNOPSIS

```synopsis
to_markdown_mcp [--base-dir DIR]...
to_markdown_mcp convert [-o FILE] [--type LANG] [--line-numbers] [--title TITLE] SOURCE
to_markdown_mcp batch [-o FILE] FILE...
to_markdown_mcp search [--dir DIR] [--max-results N] QUERY
to_markdown_mcp tools [TOOL_NAME]
to_markdown_mcp tui [PATH]
to_markdown_mcp help [COMMAND]
```

## DESCRIPTION

`to_markdown_mcp` turns files, URLs and standard input into Markdown. It runs in one of three ways:

- **MCP server** — With no subcommand, it speaks the Model Context Protocol (JSON-RPC 2.0, one message per line) on standard input and output, exposing {{TOOL_COUNT}} tools to an MCP client such as Claude Desktop or Claude Code.
- **Command line** — `convert`, `batch`, `search` and `tools` do one job and exit. No MCP client is needed.
- **Terminal viewer** — `tui` opens an interactive Markdown viewer over a directory or file.

Started by hand with no subcommand, the program appears to hang: it is waiting for JSON-RPC messages. Press Ctrl+D to end it.

## OPTIONS

- `--base-dir DIR` — Set a default directory for input files. Repeat the option, or separate directories with commas, to give several; the first is the primary one. A leading `~/` is expanded. A directory that does not exist produces a warning and is kept. See *Base directories* below.
- `-h`, `--help` — Print help. After a subcommand, print help for that subcommand.
- `-V`, `--version` — Print the version.

## COMMANDS

### convert

Convert one source to Markdown. `SOURCE` is a file path, an `http://` or `https://` URL, or `-` for standard input.

- `-o FILE`, `--output FILE` — Write to `FILE` instead of standard output. An existing file is overwritten.
- `--type LANG` — Override detection. Give an extension listed in FORMATS, such as `docx`, to convert from that format, or a language name such as `python` to get a code block. Use `--type text` to see the source of a markup file.
- `--line-numbers` — Number the lines of code blocks.
- `--title TITLE` — Put `TITLE` at the top as a heading.

See FORMATS for what can be converted. In web pages, scripts and styles are removed, and relative links are made absolute when the page address is known.

Sources over 10 MB are refused, except local files of plain text or code, and a URL fetch times out after 30 seconds. Pages that need JavaScript or a login require the MCP tool `browser_open_url`.

### batch

Convert up to 10 local files into one combined document, with a heading for each file. The formats are the same as for `convert`, but URLs and standard input are not accepted.

- `-o FILE`, `--output FILE` — Write to `FILE` instead of standard output. An existing file is overwritten.

A file that cannot be converted is reported inside the output, and the exit status is still 0. More than 10 files is an error.

### search

Search the text of supported files under a directory, best matches first. Files are converted before searching, so web pages match on their visible text. Case is ignored, and a file matches if it contains any of the words in `QUERY`, even inside longer words. Each result shows the path, a score and a snippet.

- `--dir DIR` — Directory to search, including subdirectories. Default: the first `--base-dir`, or the current directory.
- `--max-results N` — Maximum number of results. Default: 10.

Finding nothing is not an error; the exit status is 0.

### tools

List the MCP tools, or print the description and parameters of `TOOL_NAME`. An unknown name prints a message and exits with status 0.

### tui

Open the viewer on `PATH`, which may be a directory or a file. The default is the first `--base-dir`, or the current directory. The directory must contain at least one Markdown file. See VIEWER KEYS.

## FORMATS

`convert`, `batch` and the MCP conversion tools all support these formats:

| Kind | File extensions |
|---|---|
| Web pages | html, htm, xhtml |
| Saved web pages | mhtml, mht, webarchive |
| Feeds | rss, atom, feed |
| Documents | pdf, docx, doc, odt, rtf |
| Spreadsheets | xlsx, xlsm, xls, ods, csv |
| Presentations | pptx, odp |
| Email | eml, msg |
| Ebooks | epub, mobi, azw, azw3 |
| Markup | wiki, mediawiki, rst, adoc, asciidoc, org, tex, latex, textile |

Any other text, including source code and Markdown itself, is placed unchanged in a code block, labelled with its language when that is recognised. Scanned PDFs without a text layer, password-protected or pre-1997 `doc` files, and `ppt` files cannot be converted; each produces a note saying so. From `doc` files, text and tables are kept but headings and other styling are not.

The format is taken from the file extension. For a URL, the type declared by the server is also used. Standard input has neither: HTML, saved web pages, feeds and PDF are recognised from their content, and any other format must be named with `--type`.

## VIEWER KEYS

### Moving

- `j`, `k`, `Down`, `Up` — Move by one line or file.
- `Space`, `Ctrl+f`, `PageDown` — Page down.
- `Ctrl+b`, `PageUp` — Page up.
- `Ctrl+d`, `Ctrl+u` — Half a page down or up, in the note.
- `g`, `G`, `Home`, `End` — Go to the top or bottom.
- `Tab` — Switch between the file tree and the note.

### Opening and searching

- `Enter`, `l` — Open the selected file, or follow the `[[wikilink]]` on the current line.
- `h`, `Backspace`, `Esc` — Go back.
- `/` — Filter files in the tree, or find text in the note. `Enter` confirms and `Esc` cancels.
- `n`, `N` — Next or previous match.

### Display

- `r` — Switch between raw source and formatted view.
- `z` — Hide or show the file tree.
- `T` — Change the theme.
- `s` — Show text statistics for the note.
- `?` — Show help.
- `q`, `Ctrl+c` — Quit.

The mouse wheel scrolls. A click selects or opens; a second click on the same line follows its wikilink.

## MCP SERVER

### Client setup

For Claude Desktop, add this to the configuration file, using the absolute path of the program:

```json
{
  "mcpServers": {
    "toMarkdown": {
      "command": "/path/to/to_markdown_mcp",
      "args": ["--base-dir", "/path/to/your/vault"]
    }
  }
}
```

For Claude Code:

```sh
claude mcp add toMarkdown -- /path/to/to_markdown_mcp --base-dir /path/to/your/vault
```

### Base directories

With `--base-dir` set, input paths on the command line and in tool calls behave as follows:

- A relative path resolves to the first base directory in which it exists, or to the primary one if it exists in none.
- In tool calls, `vault_path` and `directory` may be omitted and default to the primary base directory.
- The output file given with `-o` is not affected; it is relative to the current directory.
- Absolute paths are used as given. A base directory is a default, **not a sandbox**: tools can still read, change and delete files elsewhere.

### Resources and prompts

With `--base-dir` set, the files in those directories are also available as MCP resources, converted to Markdown when read. Three prompts are provided:

- `summarize_note` — Read and summarise a note or document. Argument: `path`.
- `ingest_url` — Capture a web page and optionally save it. Arguments: `url`, and optionally `save_path`.
- `vault_health` — Report broken links, orphan notes and near-duplicates. Optional argument: `vault_path`.

### Methods

The server answers `initialize`, `ping`, `tools/list`, `tools/call`, `resources/list`, `resources/read`, `prompts/list` and `prompts/get`. Failed tool calls return a JSON-RPC error with code -32603. Logs go to standard error.

## TOOLS

{{TOOLS}}

## ENVIRONMENT

- `ANTHROPIC_API_KEY` — Enables the `ai_*` tools, which send document text to the Anthropic API. Without it they return a setup note. Every other tool works without it.
- `ANTHROPIC_MODEL` — Model for the `ai_*` tools when a call does not name one. Default: `{{DEFAULT_MODEL}}`.
- `ANTHROPIC_BASE_URL` — API address. Default: `https://api.anthropic.com`.
- `CHROME` — Path of the Chrome, Chromium or Edge program used by the `browser_*` tools. By default the usual locations are searched.
- `CHROME_NO_SANDBOX` — Set to any value except `0` to run the browser without its sandbox. This is automatic when running as root on Linux.

## FILES

- `.tomarkdown/embeddings_index.json` — Vector index written inside a searched directory when a tool is called with `embeddings: true`. It is safe to delete and will be rebuilt.
- `to_markdown_mcp-browser-*` — Temporary browser profiles in the system temporary directory. They are removed when the browser closes; leftovers over an hour old are removed at the next launch.

## EXIT STATUS

- `0` — Success. This includes a search with no matches and a batch containing files that could not be converted.
- `1` — The operation failed, for example because the source could not be read.
- `2` — The command line was invalid.

## EXAMPLES

Convert a web page and save it:

```sh
to_markdown_mcp convert https://example.com -o example.md
```

Convert a PDF:

```sh
to_markdown_mcp convert report.pdf -o report.md
```

Combine several documents:

```sh
to_markdown_mcp batch notes.docx budget.xlsx slides.pptx -o combined.md
```

Convert from a pipe, naming the format where needed:

```sh
curl -s https://example.com | to_markdown_mcp convert -
to_markdown_mcp convert - --type docx < report.docx
git show HEAD:src/main.rs | to_markdown_mcp convert - --type rust --line-numbers
```

Search a folder of documents:

```sh
to_markdown_mcp search "quarterly revenue" --dir ~/Documents --max-results 5
```

See the parameters of one tool, or browse a vault:

```sh
to_markdown_mcp tools obsidian_rename_note
to_markdown_mcp tui ~/vault
```

Call a tool without an MCP client:

```sh
echo '{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"convert_file","arguments":{"file_path":"notes.rst"}}}' | to_markdown_mcp
```

## CAVEATS

`delete_file` is permanent, and `move_or_rename_file`, `create_or_append_file` and the other editing tools act at once. Only `obsidian_rename_note` previews its changes by default. Review tool calls in your MCP client before approving them.

## SEE ALSO

Project page and further guides: <https://github.com/carlomagnoglobal/toMarkdownMCP>

Desktop viewer: <https://github.com/carlomagnoglobal/toMarkdown-viewer>

Report problems at <https://github.com/carlomagnoglobal/toMarkdownMCP/issues>.

## LICENSE

MIT. Copyright Carlo Magno Global.
