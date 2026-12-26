#!/usr/bin/env python3
"""Build the manual in three formats from manual.src.md.

    python3 docs/manual/build.py           # write the files
    python3 docs/manual/build.py --check   # fail if they are out of date

Writes to_markdown_mcp.1, MANUAL.md and manual.html next to this script. The
tool reference comes from docs/mcp_functions/MCP_TOOL_SCHEMA.json, the version
from Cargo.toml and the date from CHANGELOG.md. Requires markdown-it-py.
"""
import html
import json
import re
import sys
from pathlib import Path

from markdown_it import MarkdownIt

HERE = Path(__file__).resolve().parent
ROOT = HERE.parent.parent
MD = MarkdownIt("commonmark").enable("table")

# Every tool must appear exactly once; the build fails otherwise.
GROUPS = {
    "Conversion": "convert_file convert_text convert_from_source batch_convert_files",
    "Web capture": "browser_open_url browser_capture_markdown browser_close",
    "Reading and finding files": "read_file get_file_summary list_directory_files search_files "
        "search_content get_recently_modified_files find_note_by_alias_or_title "
        "get_vault_statistics extract_active_todos resolve_and_validate_links "
        "get_graph_relationships",
    "Editing files": "create_or_append_file batch_create_notes safe_append_or_replace_section "
        "upsert_markdown_table update_note_properties move_or_rename_file delete_file",
    "Obsidian vaults": "obsidian_vault_index obsidian_get_note obsidian_search "
        "obsidian_resolve_link obsidian_get_backlinks obsidian_list_tasks "
        "obsidian_get_vault_config obsidian_create_note_from_template obsidian_rename_note "
        "obsidian_convert_canvas obsidian_extract_dataview_fields",
    "Retrieval and knowledge": "chunk_markdown extract_chunks_for_rag retrieve_context "
        "build_knowledge_index get_document_outline summarize_document extract_tags "
        "extract_keywords extract_entities extract_qa_pairs find_related_notes "
        "find_duplicates cluster_documents",
    "Text analysis": "analyze_text count_tokens get_text_statistics get_corpus_statistics "
        "analyze_readability detect_natural_language classify_document",
    "Claude-backed": "ai_summarize ai_ask ai_tag ai_translate ai_classify",
    "Help": "get_tool_help",
}


def md_text(s):
    """Escape schema prose for Markdown, leaving existing code spans alone."""
    parts = re.split(r"(`[^`]*`)", " ".join(s.split()))
    return "".join(p if p.startswith("`") else re.sub(r"([\\*_\[\]<>|#])", r"\\\1", p) for p in parts)


def tools_markdown(tools, full):
    names = [n for g in GROUPS.values() for n in g.split()]
    if sorted(names) != sorted(tools):
        sys.exit(f"GROUPS does not match the schema: {sorted(set(names) ^ set(tools))}")
    out = []
    if full:
        out.append("Parameters marked *required* must be given. With `--base-dir`, `vault_path` "
                   "and `directory` are always optional.")
    else:
        out.append("Run `to_markdown_mcp tools TOOL_NAME` for the parameters of a tool.")
    for group, members in GROUPS.items():
        out.append(f"### {group}")
        if not full:
            out.append("\n".join(f"- `{n}` — {md_text(tools[n]['description'])}" for n in members.split()))
            continue
        for n in members.split():
            schema = tools[n]["inputSchema"]
            required = schema.get("required") or []
            out += [f"#### {n}", md_text(tools[n]["description"])]
            props = schema.get("properties", {})
            if not props:
                out.append("No parameters.")
                continue
            rows = ["| Parameter | Type | Default | Description |", "|---|---|---|---|"]
            for p in sorted(props, key=lambda p: (p not in required, p)):
                v = props[p]
                default = "*required*" if p in required else (
                    f"`{json.dumps(v['default'])}`" if "default" in v else "")
                desc = md_text(v.get("description", ""))
                if "enum" in v:
                    desc = (desc + " One of: " if desc else "One of: ") + ", ".join(f"`{e}`" for e in v["enum"])
                rows.append(f"| `{p}` | {v.get('type', 'any')} | {default} | {desc} |")
            out.append("\n".join(rows))
    return "\n\n".join(out)


# --- man page -------------------------------------------------------------

def esc(s, code=False):
    s = s.replace("\\", "\\e")
    if code:
        s = s.replace("-", "\\-").replace("'", "\\(aq").replace("`", "\\(ga").replace("^", "\\(ha").replace("~", "\\(ti")
    for a, b in (("—", "\\(em"), ("–", "\\(en"), ("→", "\\(->"), ("…", "...")):
        s = s.replace(a, b)
    return "".join(c if ord(c) < 128 else f"\\[u{ord(c):04X}]" for c in s)


def guard(s):
    """Keep text lines from being read as roff requests."""
    return "\n".join("\\&" + l if l[:1] in (".", "'") else l for l in s.split("\n"))


def roff_inline(tok):
    out = []
    for t in tok.children:
        if t.type == "text":
            out.append(esc(t.content))
        elif t.type == "code_inline":
            out.append("\\fB" + esc(t.content, True) + "\\fP")
        elif t.type in ("strong_open", "em_open"):
            out.append("\\fB" if t.type == "strong_open" else "\\fI")
        elif t.type in ("strong_close", "em_close"):
            out.append("\\fP")
        elif t.type == "softbreak":
            out.append(" ")
        elif t.type not in ("link_open", "link_close"):
            sys.exit(f"man: unsupported inline {t.type}")
    return "".join(out)


def to_man(md, version, date):
    out = ['\'\\" t', '.\\" Generated by docs/manual/build.py from manual.src.md. Do not edit.',
           f'.TH TO_MARKDOWN_MCP 1 "{date}" "to_markdown_mcp {version}" "User Commands"', ".nh", ".ds AD l", ".ad l"]
    toks, i, in_item = MD.parse(md), 0, False
    while i < len(toks):
        t = toks[i]
        if t.type == "heading_open":
            out.append((".SH " if t.tag == "h2" else ".SS ") + '"' + roff_inline(toks[i + 1]) + '"')
            i += 2
        elif t.type == "list_item_open":
            in_item = True
        elif t.type == "list_item_close":
            in_item = False
        elif t.type == "inline":
            text = roff_inline(t)
            if in_item and " \\(em " in text:
                tag, body = text.split(" \\(em ", 1)
                out += [".TP", guard(tag), guard(body)]
            elif in_item:
                out += [".IP \\(bu 2", guard(text)]
            else:
                out += [".PP", guard(text)]
        elif t.type == "fence" and t.info == "synopsis":
            for line in t.content.splitlines():
                cmd, rest = line.split(" ", 1)
                rest = re.sub(r"\b[A-Z][A-Z_]*\b", lambda m: f"\\fI{m[0]}\\fP", esc(rest, True))
                out += [".HP", f"\\fB{cmd}\\fP {rest}"]
        elif t.type == "fence":
            out += [".PP", ".RS 4", ".nf", guard(esc(t.content.rstrip("\n"), True)), ".fi", ".RE"]
        elif t.type == "table_open":
            rows, row = [], None
            while toks[i].type != "table_close":
                if toks[i].type == "tr_open":
                    row = []
                    rows.append(row)
                elif toks[i].type == "inline":
                    row.append("T{\n" + guard(roff_inline(toks[i])) + "\nT}")
                i += 1
            out += [".PP", ".TS", "tab(|);", "lb lb", "l lw(45)."]
            out += ["|".join(r) for r in rows] + [".TE"]
        i += 1
    return "\n".join(out) + "\n"


# --- Markdown and HTML ----------------------------------------------------

def title_case(md):
    """Man pages shout their section names; the other formats need not."""
    def name(m):
        # "Tools" alone would clash with the anchor of the `tools` command.
        return "MCP tool reference" if m[1] == "TOOLS" else m[1].capitalize().replace("Mcp", "MCP")
    # Prose mentions of a section ("See FORMATS") become links to it.
    md = re.sub(r"(?:(?<=[Ss]ee )|(?<=listed in ))([A-Z]{3,}(?: [A-Z]{3,})*)(?=[ .,])", lambda m: f"[{name(m)}](#{slug(name(m))})", md)
    return re.sub(r"^## (.+)$", lambda m: "## " + name(m), md, flags=re.M)


def slug(s):
    return re.sub(r"[^\w\- ]", "", s.lower()).replace(" ", "-")


def contents(md):
    out = []
    for level, name in re.findall(r"^(#{2,3}) (.+)$", re.sub(r"```.*?```", "", md, flags=re.S), re.M):
        out.append(f"{'  ' * (len(level) - 2)}- [{name}](#{slug(name)})")
    return "\n".join(out)


CSS = """
:root{color-scheme:light dark;--bg:#fff;--fg:#1f2328;--dim:#59636e;--line:#d8dee4;--soft:#f5f7f9;--accent:#0b62c4}
@media(prefers-color-scheme:dark){:root{--bg:#0f1419;--fg:#dde3ea;--dim:#96a1ad;--line:#2b333c;--soft:#182028;--accent:#71b0ff}}
*{box-sizing:border-box}html{scroll-padding-top:1rem}
body{margin:0;background:var(--bg);color:var(--fg);font:16px/1.6 system-ui,sans-serif;display:grid;grid-template-columns:17rem minmax(0,1fr)}
nav{position:sticky;top:0;height:100vh;overflow-y:auto;padding:1.5rem 1rem;border-right:1px solid var(--line);background:var(--soft);font-size:.875rem}
nav ul{list-style:none;margin:0;padding:0}nav ul ul{padding-left:.9rem}nav a{display:block;padding:.15rem 0;color:var(--fg);text-decoration:none}
nav ul ul a{color:var(--dim)}nav a:hover{color:var(--accent)}
main{max-width:56rem;padding:2rem 2.5rem 5rem}a{color:var(--accent)}
h1{margin:0;font:600 1.9rem/1.2 ui-monospace,monospace;overflow-wrap:anywhere}.meta{margin:.4rem 0 0;color:var(--dim)}
h2{margin:3rem 0 1rem;padding-bottom:.3rem;border-bottom:1px solid var(--line);font-size:1.45rem}
h3{margin:2rem 0 .6rem;font-size:1.15rem}h4{margin:2rem 0 .4rem;font:600 1rem ui-monospace,monospace;overflow-wrap:anywhere}
code{font:.875em ui-monospace,monospace;background:var(--soft);padding:.1em .3em;border-radius:3px;overflow-wrap:anywhere}
pre{background:var(--soft);border:1px solid var(--line);border-radius:6px;padding:.9rem 1rem;overflow-x:auto}pre code{background:none;padding:0;overflow-wrap:normal}
main li{margin:.35rem 0}.table{overflow-x:auto;margin:.8rem 0}table{border-collapse:collapse;width:100%;font-size:.9rem}
th,td{padding:.4rem .7rem;border-bottom:1px solid var(--line);text-align:left;vertical-align:top}th{color:var(--dim);font-weight:600}
td code{overflow-wrap:normal}
@media(max-width:800px){body{display:block}nav{position:static;height:auto;max-height:40vh;border-right:0;border-bottom:1px solid var(--line)}main{padding:1.5rem 1rem 4rem}}
@media print{nav{display:none}body{display:block}main{max-width:none;padding:0}}
"""


def to_html(md, version, date):
    toks = MD.parse(md)
    for i, t in enumerate(toks):
        if t.type == "heading_open":
            t.attrSet("id", slug(toks[i + 1].content))
    body = MD.renderer.render(toks, MD.options, {})
    body = body.replace("<table>", '<div class="table"><table>').replace("</table>", "</table></div>")
    return (f'<!DOCTYPE html>\n<html lang="en">\n<head>\n<meta charset="utf-8">\n'
            f'<meta name="viewport" content="width=device-width, initial-scale=1">\n'
            f"<title>to_markdown_mcp {html.escape(version)} manual</title>\n<style>{CSS}</style>\n</head>\n<body>\n"
            f'<nav aria-label="Contents">\n{MD.render(contents(md))}</nav>\n<main>\n<h1>to_markdown_mcp</h1>\n'
            f'<p class="meta">Manual for version {html.escape(version)}, {date}</p>\n{body}</main>\n</body>\n</html>\n')


def main():
    version = re.search(r'^version = "(.+?)"', (ROOT / "Cargo.toml").read_text(), re.M)[1]
    released = re.search(rf"^## v{re.escape(version)} — (\S+)", (ROOT / "CHANGELOG.md").read_text("utf-8"), re.M)
    if not released:
        sys.exit(f"CHANGELOG.md has no dated entry for v{version}")
    date = released[1]
    model = re.search(r'DEFAULT_MODEL: &str = "(.+?)"', (ROOT / "src/llm.rs").read_text("utf-8"))[1]
    schema = json.loads((ROOT / "docs/mcp_functions/MCP_TOOL_SCHEMA.json").read_text("utf-8"))
    tools = {t["name"]: t for t in schema["tools"]}
    src = (HERE / "manual.src.md").read_text("utf-8")
    src = src.replace("{{TOOL_COUNT}}", str(len(tools))).replace("{{DEFAULT_MODEL}}", model)

    full = title_case(src.replace("{{TOOLS}}", tools_markdown(tools, True)))
    header = ("<!-- Generated by docs/manual/build.py from manual.src.md. Do not edit. -->\n\n"
              f"# to_markdown_mcp manual\n\nVersion {version}, {date}\n\n")
    outputs = {
        "to_markdown_mcp.1": to_man(src.replace("{{TOOLS}}", tools_markdown(tools, False)), version, date),
        "MANUAL.md": header + "**Contents**\n\n" + contents(full) + "\n\n" + full.replace("```synopsis", "```text"),
        "manual.html": to_html(full, version, date),
    }
    stale = []
    for name, text in outputs.items():
        path = HERE / name
        if "--check" in sys.argv[1:]:
            if not path.exists() or path.read_text("utf-8") != text:
                stale.append(name)
        else:
            path.write_text(text, "utf-8")
            print(f"wrote {path.relative_to(ROOT)}")
    if stale:
        sys.exit("out of date, run docs/manual/build.py: " + ", ".join(stale))


if __name__ == "__main__":
    main()
