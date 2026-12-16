//! Offline link checks for the repository's reader and contributor documentation.
#![allow(clippy::indexing_slicing)]

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

// Remove fenced examples and inline code before looking for Markdown links.
// Preserve inline code contents for heading slugs, where GitHub renders the text.
fn prose(markdown: &str) -> Vec<(usize, String)> {
    let mut fence = None;
    let mut result = Vec::new();
    for (number, line) in markdown.lines().enumerate() {
        let trimmed = line.trim_start();
        let marker = trimmed.chars().next().unwrap_or(' ');
        let count = trimmed.chars().take_while(|c| *c == marker).count();
        if matches!(marker, '`' | '~') && count >= 3 {
            match fence {
                None => fence = Some((marker, count)),
                Some((open, length)) if marker == open && count >= length => fence = None,
                _ => {}
            }
            continue;
        }
        if fence.is_none() && !line.starts_with("    ") && !line.starts_with('\t') {
            result.push((number + 1, line.to_owned()));
        }
    }
    result
}

fn slug(heading: &str) -> String {
    heading
        .to_lowercase()
        .chars()
        .filter_map(|c| {
            if c == ' ' {
                Some('-')
            } else if c.is_alphanumeric() || c == '-' || c == '_' {
                Some(c)
            } else {
                None
            }
        })
        .collect()
}

fn headings(markdown: &str) -> HashSet<String> {
    let lines = prose(markdown);
    let mut used = HashSet::new();
    for (index, (_, line)) in lines.iter().enumerate() {
        let line = line.trim();
        let hashes = line.chars().take_while(|c| *c == '#').count();
        let heading = if (1..=6).contains(&hashes)
            && line.get(hashes..).is_some_and(|s| s.starts_with(' '))
        {
            Some(line[hashes..].trim().trim_end_matches('#').trim())
        } else if lines.get(index + 1).is_some_and(|(_, next)| {
            let next = next.trim();
            !next.is_empty() && (next.chars().all(|c| c == '=') || next.chars().all(|c| c == '-'))
        }) {
            Some(line)
        } else {
            None
        };
        if let Some(heading) = heading {
            let base = slug(heading);
            let mut candidate = base.clone();
            let mut suffix = 0;
            while used.contains(&candidate) {
                suffix += 1;
                candidate = format!("{base}-{suffix}");
            }
            used.insert(candidate);
        }
    }
    used
}

fn destination(text: &str) -> &str {
    let text = text.trim();
    if let Some(text) = text.strip_prefix('<') {
        text.split('>').next().unwrap_or(text)
    } else {
        text.split_whitespace().next().unwrap_or("")
    }
}

fn label(text: &str) -> String {
    text.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

fn links(markdown: &str) -> Vec<(usize, String)> {
    let lines = prose(markdown);
    let mut definitions = HashMap::new();
    for (_, line) in &lines {
        if let Some(rest) = line.trim().strip_prefix('[') {
            if let Some((name, value)) = rest.split_once("]:") {
                definitions.insert(label(name), destination(value).to_owned());
            }
        }
    }
    let mut result = Vec::new();
    for (number, line) in &lines {
        if line.trim_start().starts_with('[') && line.contains("]:") {
            continue;
        }
        let mut chars = line.char_indices().peekable();
        while let Some((start, c)) = chars.next() {
            if c == '\\' {
                chars.next();
                continue;
            }
            if c == '`' {
                let mut ticks = 1;
                while chars.peek().is_some_and(|(_, c)| *c == '`') {
                    chars.next();
                    ticks += 1;
                }
                let mut closing = 0;
                for (_, c) in chars.by_ref() {
                    closing = if c == '`' { closing + 1 } else { 0 };
                    if closing == ticks {
                        break;
                    }
                }
                continue;
            }
            if c != '[' {
                continue;
            }
            let mut depth = 1;
            let mut end = None;
            for (offset, c) in chars.by_ref() {
                match c {
                    '[' => depth += 1,
                    ']' => depth -= 1,
                    _ => {}
                }
                if depth == 0 {
                    end = Some(offset);
                    break;
                }
            }
            let Some(end) = end else { continue };
            let name = &line[start + 1..end];
            let target = match chars.peek().copied() {
                Some((open, '(')) => {
                    chars.next();
                    let mut depth = 1;
                    let mut close = None;
                    for (offset, c) in chars.by_ref() {
                        match c {
                            '(' => depth += 1,
                            ')' => depth -= 1,
                            _ => {}
                        }
                        if depth == 0 {
                            close = Some(offset);
                            break;
                        }
                    }
                    close.map(|close| destination(&line[open + 1..close]).to_owned())
                }
                Some((open, '[')) => {
                    chars.next();
                    let close = chars.by_ref().find(|(_, c)| *c == ']');
                    close.and_then(|(close, _)| {
                        let reference = &line[open + 1..close];
                        definitions
                            .get(&label(if reference.is_empty() {
                                name
                            } else {
                                reference
                            }))
                            .cloned()
                    })
                }
                _ => definitions.get(&label(name)).cloned(),
            };
            if let Some(target) = target {
                result.push((*number, target));
            }
        }
    }
    result
}

fn decode(text: &str) -> Result<String, Box<dyn std::error::Error>> {
    let mut bytes = Vec::new();
    let mut chars = text.bytes();
    while let Some(c) = chars.next() {
        if c == b'%' {
            let hex = [
                chars.next().ok_or("Incomplete URL escape")?,
                chars.next().ok_or("Incomplete URL escape")?,
            ];
            bytes.push(u8::from_str_radix(std::str::from_utf8(&hex)?, 16)?);
        } else {
            bytes.push(c);
        }
    }
    Ok(String::from_utf8(bytes)?)
}

fn check_link(source: &Path, target: &str) -> Result<(), Box<dyn std::error::Error>> {
    // URI schemes and protocol-relative URLs are external; never contact them.
    if target.starts_with("//")
        || target
            .split(['/', '#', '?'])
            .next()
            .is_some_and(|s| s.contains(':'))
    {
        return Ok(());
    }
    let (file, anchor) = target
        .split_once('#')
        .map_or((target, None), |(f, a)| (f, Some(a)));
    let file = decode(file.split('?').next().unwrap_or(file))?;
    let path = if file.is_empty() {
        source.to_owned()
    } else {
        source
            .parent()
            .ok_or("Missing source directory")?
            .join(file)
    };
    if !path.is_file() {
        return Err(format!("Missing file: {}", path.display()).into());
    }
    if let Some(anchor) = anchor.filter(|a| !a.is_empty()) {
        if !headings(&fs::read_to_string(&path)?).contains(&decode(anchor)?) {
            return Err(format!("Missing heading #{anchor} in {}", path.display()).into());
        }
    }
    Ok(())
}

#[test]
fn documentation_links_resolve() -> Result<(), Box<dyn std::error::Error>> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut sources: Vec<PathBuf> = ["README.md", "AGENTS.md", "fuzz/README.md"]
        .iter()
        .map(|p| root.join(p))
        .collect();
    for entry in fs::read_dir(root.join("docs"))? {
        let path = entry?.path();
        if path.extension().is_some_and(|ext| ext == "md") {
            sources.push(path);
        }
    }
    sources.sort();
    let mut broken = Vec::new();
    for source in sources {
        for (line, target) in links(&fs::read_to_string(&source)?) {
            if let Err(error) = check_link(&source, &target) {
                broken.push(format!(
                    "{}:{line}: {target}: {error}",
                    source.strip_prefix(&root)?.display()
                ));
            }
        }
    }
    assert!(
        broken.is_empty(),
        "Broken documentation links:\n{}",
        broken.join("\n")
    );
    Ok(())
}

#[test]
fn print_guide_anchors_resolve() -> Result<(), Box<dyn std::error::Error>> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs");
    let guides = ["print.md", "print-api.md", "farm.md"];
    let documents = guides
        .iter()
        .map(|name| Ok((*name, fs::read_to_string(root.join(name))?)))
        .collect::<Result<HashMap<_, _>, std::io::Error>>()?;
    let anchors: HashMap<_, _> = documents
        .iter()
        .map(|(name, text)| (*name, headings(text)))
        .collect();
    let mut broken = Vec::new();
    for name in guides {
        for (line, target) in links(&documents[name]) {
            let Some((file, anchor)) = target.split_once('#') else {
                continue;
            };
            let file = decode(file)?;
            let destination = if file.is_empty() {
                name
            } else {
                file.strip_prefix("./").unwrap_or(&file)
            };
            let Some(headings) = anchors.get(destination) else {
                // Other guides and external URLs are covered by the broader check.
                continue;
            };
            if !headings.contains(&decode(anchor)?) {
                broken.push(format!(
                    "docs/{name}:{line}: {target}: missing heading in docs/{destination}"
                ));
            }
        }
    }
    assert!(
        broken.is_empty(),
        "Broken print guide anchors:\n{}",
        broken.join("\n")
    );
    Ok(())
}

#[test]
fn markdown_examples() {
    let text = "# Hello, `Print`!\n# Hello, Print!\nTitle\n=====\n```md\n# Fake\n[ignored](missing)\n```\n[inline](file.md#title) [ref][guide] [guide][] [guide]\n[guide]: <other.md#hello-print>\n`[ignored](missing)`\n";
    assert_eq!(
        headings(text),
        HashSet::from(["hello-print".into(), "hello-print-1".into(), "title".into()])
    );
    assert_eq!(
        links(text)
            .into_iter()
            .map(|(_, link)| link)
            .collect::<Vec<_>>(),
        vec![
            "file.md#title",
            "other.md#hello-print",
            "other.md#hello-print",
            "other.md#hello-print"
        ]
    );
}

#[test]
fn missing_targets_and_encoded_fragments() -> Result<(), Box<dyn std::error::Error>> {
    // Keep test scratch files in the lane when one is available, otherwise use
    // the platform's temporary directory (including on CI).
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let lane = root.join(".lane/tmp");
    let temp = if lane.is_dir() {
        tempfile::tempdir_in(lane)?
    } else {
        tempfile::tempdir()?
    };
    let source = temp.path().join("source.md");
    fs::write(&source, "# Source\n")?;
    fs::write(
        temp.path().join("target file.md"),
        "# Café & Print\n# Repeat\n# Repeat\n",
    )?;
    assert!(check_link(&source, "target%20file.md#caf%C3%A9--print").is_ok());
    assert!(check_link(&source, "target%20file.md#repeat-1").is_ok());
    assert!(check_link(&source, "#source").is_ok());
    assert!(check_link(&source, "missing.md").is_err());
    assert!(check_link(&source, "target%20file.md#missing").is_err());
    assert!(check_link(&source, "#missing").is_err());
    assert!(check_link(&source, "https://example.invalid/missing#missing").is_ok());
    Ok(())
}
