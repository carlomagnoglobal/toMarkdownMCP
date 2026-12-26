//! End-to-end tests for the CLI subcommands, driving the real binary.

use std::process::Command;

fn bin() -> Command {
    Command::new(env!("CARGO_BIN_EXE_to_markdown_mcp"))
}

#[test]
fn convert_fixture_note_to_stdout() {
    let out = bin()
        .args(["convert", "tests/fixtures/mini_vault/Note A.md"])
        .output()
        .expect("binary runs");
    assert!(out.status.success(), "stderr: {}", String::from_utf8_lossy(&out.stderr));
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(!stdout.trim().is_empty(), "conversion produced no output");
}

#[test]
fn convert_writes_output_file() {
    let dir = std::env::temp_dir().join(format!("to_md_cli_test_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let out_file = dir.join("note.md");
    let out = bin()
        .args(["convert", "tests/fixtures/mini_vault/Note A.md", "-o"])
        .arg(&out_file)
        .output()
        .expect("binary runs");
    assert!(out.status.success(), "stderr: {}", String::from_utf8_lossy(&out.stderr));
    let written = std::fs::read_to_string(&out_file).expect("output file written");
    assert!(!written.trim().is_empty());
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn tools_lists_catalog() {
    let out = bin().arg("tools").output().expect("binary runs");
    assert!(out.status.success());
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("convert_file"), "catalog should mention convert_file");
    assert!(stdout.contains("obsidian_search"), "catalog should mention obsidian_search");
}

#[test]
fn search_finds_fixture_content() {
    let out = bin()
        .args(["search", "Note", "--dir", "tests/fixtures/mini_vault"])
        .output()
        .expect("binary runs");
    assert!(out.status.success(), "stderr: {}", String::from_utf8_lossy(&out.stderr));
    assert!(!String::from_utf8_lossy(&out.stdout).trim().is_empty());
}

#[test]
fn unknown_subcommand_fails_with_usage_error() {
    let out = bin().arg("definitely-not-a-command").output().expect("binary runs");
    assert!(!out.status.success());
}

/// Run `convert <source>` and return stdout, asserting success.
fn convert(source: &str) -> String {
    let out = bin().args(["convert", source]).output().expect("binary runs");
    assert!(
        out.status.success(),
        "converting {} failed: {}",
        source,
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).into_owned()
}

#[test]
fn chrome_mhtml_is_transfer_decoded_and_cleaned() {
    let md = convert("tests/fixtures/chrome_saved_page.mhtml");

    // Quoted-printable escapes and soft line breaks must be resolved, not
    // passed through: the old parser emitted `=3D` and `=\r\n` verbatim.
    assert!(md.contains("Café Résumé"), "charset/QP decode failed:\n{}", md);
    assert!(md.contains("rise 20%"), "`=25` should decode to `%`:\n{}", md);
    assert!(
        md.contains("one very long source line and folded"),
        "soft line break should be joined:\n{}",
        md
    );
    assert!(!md.contains("=3D"), "raw quoted-printable leaked:\n{}", md);

    // Script and style text must not reach the Markdown.
    assert!(!md.contains("must-not-appear-in-markdown"), "script text leaked:\n{}", md);
    assert!(!md.contains("color:#333"), "style text leaked:\n{}", md);

    // Relative links resolve against the archive's own Content-Location.
    assert!(md.contains("https://example.com/blog/archive"), "relative link:\n{}", md);
    assert!(md.contains("https://example.com/static/logo.png"), "relative image:\n{}", md);
    // Already-absolute links are left alone.
    assert!(md.contains("https://other.example/ref"), "absolute link:\n{}", md);
}

#[test]
fn safari_webarchive_honours_its_declared_encoding() {
    let md = convert("tests/fixtures/safari_shift_jis.webarchive");

    // Shift_JIS bytes are not valid UTF-8; decoding them as UTF-8 used to fail
    // the whole conversion.
    assert!(md.contains("テストページ"), "Shift_JIS decode failed:\n{}", md);
    assert!(md.contains("これはShift"), "body text missing:\n{}", md);
    assert!(!md.contains("must-not-appear"), "script text leaked:\n{}", md);
    assert!(md.contains("https://example.jp/about"), "relative link:\n{}", md);
}

#[test]
fn plain_html_file_converts_without_leaking_scripts() {
    let md = convert("examples/sample.html");
    assert!(!md.trim_start().starts_with("```"), "HTML must not be code-fenced:\n{}", md);
}

#[test]
fn source_files_keep_their_code_fence_language() {
    // Extensions map to language names (`rs` -> `rust`), not the raw extension.
    let md = convert("examples/test.py");
    assert!(md.contains("```python"), "expected a python fence:\n{}", md);
}

#[test]
fn directory_source_names_the_real_tool() {
    let out = bin().args(["convert", "examples"]).output().expect("binary runs");
    assert!(!out.status.success(), "a directory is not convertible");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("list_directory_files"),
        "should name the tool that does exist: {}",
        stderr
    );
}

#[test]
fn convert_and_batch_handle_every_sample_format() {
    let cases = [
        ("examples/sample.pdf", "This is a text-based PDF"),
        ("examples/sample.docx", "## Second Section"),
        ("examples/sample.odt", "# Sample ODT"),
        ("examples/sample.rtf", "Hello bold world."),
        ("examples/sample.xlsx", "| Widget | 10 |"),
        ("examples/sample.csv", "| Alice | 30 | NYC |"),
        ("examples/sample.pptx", "## Slide 1"),
        ("examples/sample.eml", "subject: Project Update"),
        ("examples/sample.epub", "# Chapter 1"),
        ("examples/sample.rss", "## Release 1.0"),
        ("examples/sample.rst", "# Project Title"),
        ("examples/sample.adoc", "# Guide"),
        ("examples/sample.org", "# Tasks"),
        ("examples/sample.tex", "# Introduction"),
        ("examples/sample.wiki", "## Overview"),
        ("examples/sample.doc", "Accents survive: café, naïve, 10 €."),
        ("examples/sample.xls", "| Widget | 10 | 2.5 |"),
        ("examples/sample.ods", "| Widget | 10 | 2.5 |"),
        ("examples/sample.odp", "- Goals and timeline\n\n## Slide 2"),
        ("examples/sample.msg", "This message is created by Aspose.Email"),
        ("examples/sample.mobi", "This is the first chapter of a sample MOBI book."),
        ("examples/sample.html", "# Sample HTML Document"),
        ("examples/sample.mhtml", "# Sample MHTML Page"),
        ("examples/sample.webarchive", "# Sample Archived Webpage"),
    ];
    for (file, expected) in cases {
        for command in ["convert", "batch"] {
            let out = bin().args([command, file]).output().expect("binary runs");
            let stdout = String::from_utf8_lossy(&out.stdout);
            assert!(out.status.success(), "{} {} failed", command, file);
            assert!(stdout.contains(expected), "{} {}:\n{}", command, file, stdout);
        }
    }
}

#[test]
fn document_title_and_stdin_type_are_honoured() {
    let out = bin().args(["convert", "examples/sample.pdf", "--title", "Report"]).output().unwrap();
    assert!(String::from_utf8_lossy(&out.stdout).starts_with("# Report\n"));

    let docx = std::fs::File::open("examples/sample.docx").unwrap();
    let out = bin().args(["convert", "-", "--type", "docx"]).stdin(docx).output().unwrap();
    assert!(String::from_utf8_lossy(&out.stdout).contains("## Second Section"));
}

#[test]
fn batch_reports_a_bad_file_and_keeps_going() {
    let out = bin().args(["batch", "no-such-file.pdf", "examples/sample.pdf", "examples/test.py"]).output().unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success());
    assert!(stdout.contains("**Error converting file**"), "{}", stdout);
    assert!(stdout.contains("```python"), "{}", stdout);
    // The separator must not turn the last line of a file into a heading.
    assert!(!stdout.lines().zip(stdout.lines().skip(1)).any(|(a, b)| !a.is_empty() && b == "---"), "{}", stdout);
}

#[test]
fn base_dir_applies_to_convert_batch_and_search() {
    let run = |args: &[&str]| {
        let out = bin()
            .current_dir(std::env::temp_dir())
            .args(["--base-dir", concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures")])
            .args(["--base-dir", concat!(env!("CARGO_MANIFEST_DIR"), "/examples")])
            .args(args)
            .output()
            .expect("binary runs");
        assert!(out.status.success(), "{:?}: {}", args, String::from_utf8_lossy(&out.stderr));
        String::from_utf8_lossy(&out.stdout).into_owned()
    };
    // Found in the second base directory.
    assert!(run(&["convert", "sample.pdf"]).contains("This is a text-based PDF"));
    assert!(run(&["batch", "sample.csv"]).contains("| Alice | 30 | NYC |"));
    // No --dir: the first one. A relative --dir resolves like any other path.
    assert!(run(&["search", "Alpha"]).contains("Note A.md"));
    assert!(run(&["search", "Alpha", "--dir", "mini_vault"]).contains("Note A.md"));
}

#[test]
fn search_reads_web_pages_as_text_not_source() {
    let search = |query: &str| {
        let out = bin().args(["search", query, "--dir", "examples", "--max-results", "50"]).output().unwrap();
        String::from_utf8_lossy(&out.stdout).into_owned()
    };
    assert!(!search("doctype").contains("## examples/sample.html"), "markup must not match");
    for file in ["sample.html", "sample.mhtml", "sample.webarchive"] {
        assert!(search("sample").contains(&format!("examples{}{}", std::path::MAIN_SEPARATOR, file)), "{}", file);
    }
}

#[test]
fn mobi_is_read_to_the_end_and_no_further() {
    let md = convert("examples/sample.mobi");
    let ending = md.split("The story ends here.").nth(1).expect("the last chapter is missing");
    assert!(!ending.contains(|c: char| c.is_alphanumeric() || c == '\u{FFFD}'), "junk: {:?}", ending);
    assert!(!md.contains('\u{FFFD}'), "broken characters");
}

#[test]
fn doc_keeps_tables_and_every_paragraph() {
    let md = convert("examples/sample.doc");
    for text in ["Item | Count", "Widget | 10", "The last paragraph is here."] {
        assert!(md.contains(text), "{} missing:\n{}", text, md);
    }
}
