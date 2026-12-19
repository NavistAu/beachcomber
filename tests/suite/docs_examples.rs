//! Docs and integration examples stay valid as the codebase evolves.
//!
//! - Every TOML snippet under `website/docs/concepts/` and
//!   `website/docs/reference/` (outside `_generated/`) parses as TOML, and
//!   complete config snippets (`[daemon...]`, `[client...]`, `[providers...]`)
//!   carry table values under those top-level sections.
//! - Every Jinja snippet under `website/docs/` compiles against the
//!   `libbeachcomber` MiniJinja environment.
//! - Every file under `examples/integrations/` is valid UTF-8 and non-empty,
//!   with `.toml` parsed as TOML and `.json`/`.jsonc` parsed as JSON.

use std::path::{Path, PathBuf};

struct CodeBlock {
    start_line: usize,
    info: String,
    lang: String,
    body: String,
}

/// Extract CommonMark fenced code blocks (backtick or tilde fences of length >= 3).
fn extract_fenced_blocks(src: &str) -> Vec<CodeBlock> {
    let mut blocks = Vec::new();
    let mut in_fence: Option<(char, usize, usize, String, Vec<&str>)> = None;

    for (idx, line) in src.lines().enumerate() {
        let line_no = idx + 1;
        let trimmed = line.trim_start();

        if let Some((fence_char, fence_len, start_line, info, mut body)) = in_fence.take() {
            let closing_len = trimmed
                .chars()
                .take_while(|&c| c == fence_char)
                .count();
            if closing_len >= fence_len && trimmed[closing_len..].trim().is_empty() {
                let lang = info.split_whitespace().next().unwrap_or("").to_string();
                blocks.push(CodeBlock {
                    start_line,
                    info,
                    lang,
                    body: body.join("\n"),
                });
            } else {
                body.push(line);
                in_fence = Some((fence_char, fence_len, start_line, info, body));
            }
        } else if let Some(first) = trimmed.chars().next()
            && (first == '`' || first == '~')
        {
            let fence_len = trimmed.chars().take_while(|&c| c == first).count();
            if fence_len >= 3 {
                let info = trimmed[fence_len..].trim().to_string();
                // Backtick info strings cannot contain backticks (CommonMark §4.5).
                if first == '~' || !info.contains('`') {
                    in_fence = Some((first, fence_len, line_no, info, Vec::new()));
                }
            }
        }
    }

    blocks
}

fn info_has_skip_flag(info: &str) -> bool {
    info.split_whitespace()
        .skip(1)
        .any(|tok| matches!(tok, "ignore" | "no-check"))
}

fn has_placeholder_line(body: &str) -> bool {
    body.lines()
        .any(|line| matches!(line.trim(), "..." | "…"))
}

fn walk_markdown_files(root: &Path, skip_generated: bool) -> Vec<PathBuf> {
    let mut paths: Vec<PathBuf> = walkdir::WalkDir::new(root)
        .into_iter()
        .filter_entry(|entry| {
            !skip_generated
                || entry.file_name().to_str() != Some("_generated")
        })
        .filter_map(Result::ok)
        .filter(|entry| entry.file_type().is_file())
        .map(|entry| entry.into_path())
        .filter(|path| {
            path.extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| matches!(e, "md" | "mdx"))
        })
        .collect();
    paths.sort();
    paths
}

#[test]
fn docs_toml_blocks_parse() {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let roots = [
        manifest_dir.join("website/docs/concepts"),
        manifest_dir.join("website/docs/reference"),
    ];

    let mut checked = 0usize;
    let mut failures = Vec::new();

    for root in &roots {
        assert!(root.is_dir(), "expected docs directory {}", root.display());
        for path in walk_markdown_files(root, true) {
            let rel = path.strip_prefix(manifest_dir).unwrap().display();
            let src = std::fs::read_to_string(&path)
                .unwrap_or_else(|e| panic!("failed to read {rel}: {e}"));

            for block in extract_fenced_blocks(&src) {
                if block.lang != "toml"
                    || info_has_skip_flag(&block.info)
                    || has_placeholder_line(&block.body)
                {
                    continue;
                }
                checked += 1;
                match toml::from_str::<toml::Table>(&block.body) {
                    Ok(table) => {
                        for section in ["daemon", "client", "providers"] {
                            if let Some(val) = table.get(section)
                                && !val.is_table()
                            {
                                failures.push(format!(
                                    "{rel}:{}: top-level `{section}` is not a TOML table",
                                    block.start_line
                                ));
                            }
                        }
                    }
                    Err(e) => {
                        failures.push(format!("{rel}:{}: {e}", block.start_line));
                    }
                }
            }
        }
    }

    assert!(checked > 0, "expected at least one TOML block in docs");
    assert!(
        failures.is_empty(),
        "{} TOML doc block(s) failed to parse (checked {checked}):\n  {}",
        failures.len(),
        failures.join("\n  ")
    );
}

#[test]
fn docs_jinja_blocks_compile() {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let docs_root = manifest_dir.join("website/docs");
    assert!(
        docs_root.is_dir(),
        "expected docs directory {}",
        docs_root.display()
    );

    let mut env = libbeachcomber::engine::engine_env();
    let mut checked = 0usize;
    let mut failures = Vec::new();

    for path in walk_markdown_files(&docs_root, false) {
        let rel = path.strip_prefix(manifest_dir).unwrap().display();
        let src = std::fs::read_to_string(&path)
            .unwrap_or_else(|e| panic!("failed to read {rel}: {e}"));

        for block in extract_fenced_blocks(&src) {
            if block.lang != "jinja" || info_has_skip_flag(&block.info) {
                continue;
            }
            checked += 1;
            let name = format!("{rel}:{}", block.start_line);
            if let Err(e) = env.add_template_owned(name.clone(), block.body) {
                failures.push(format!("{name}: {e}"));
            }
        }
    }

    assert!(checked > 0, "expected at least one Jinja block in docs");
    assert!(
        failures.is_empty(),
        "{} Jinja doc block(s) failed to compile (checked {checked}):\n  {}",
        failures.len(),
        failures.join("\n  ")
    );
}

#[test]
fn integration_example_files_are_valid() {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let root = manifest_dir.join("examples/integrations");
    assert!(
        root.is_dir(),
        "expected integrations directory {}",
        root.display()
    );

    let mut files: Vec<PathBuf> = walkdir::WalkDir::new(&root)
        .into_iter()
        .filter_map(Result::ok)
        .filter(|entry| entry.file_type().is_file())
        .map(|entry| entry.into_path())
        .collect();
    files.sort();

    let mut checked = 0usize;
    let mut failures = Vec::new();

    for path in files {
        let rel = path.strip_prefix(manifest_dir).unwrap().display();
        checked += 1;

        let content = match std::fs::read_to_string(&path) {
            Ok(s) => s,
            Err(e) => {
                failures.push(format!("{rel}: not valid UTF-8 ({e})"));
                continue;
            }
        };

        if content.trim().is_empty() {
            failures.push(format!("{rel}: file is empty"));
            continue;
        }

        match path.extension().and_then(|e| e.to_str()) {
            Some("toml") => {
                if let Err(e) = toml::from_str::<toml::Table>(&content) {
                    failures.push(format!("{rel}: invalid TOML ({e})"));
                }
            }
            Some("json" | "jsonc") => {
                if let Err(e) = serde_json::from_str::<serde_json::Value>(&content) {
                    failures.push(format!("{rel}: invalid JSON ({e})"));
                }
            }
            Some("sh" | "zsh" | "zsh-theme" | "lua" | "conf" | "ini" | "css") | None => {
                // Non-empty valid UTF-8 already checked above.
            }
            Some(other) => {
                failures.push(format!(
                    "{rel}: unexpected extension `.{other}` (add validation rule in docs_examples.rs)"
                ));
            }
        }
    }

    assert!(checked > 0, "expected at least one integration example file");
    assert!(
        failures.is_empty(),
        "{} integration example file(s) failed validation (checked {checked}):\n  {}",
        failures.len(),
        failures.join("\n  ")
    );
}
