use super::*;
use std::collections::HashSet;
use std::io::{Read, Write};

pub(super) fn name(value: &str) -> Result<()> {
    if value.is_empty() || value.len() > 512 || value.split('/').count() > 16 {
        return Err(INVALID.into());
    }
    for part in value.split('/') {
        let stem = part
            .split('.')
            .next()
            .unwrap_or_default()
            .trim_end_matches(' ')
            .to_ascii_uppercase();
        if part.is_empty()
            || part == "."
            || part == ".."
            || part.ends_with([' ', '.'])
            || part
                .chars()
                .any(|c| c.is_control() || "\\:*?\"<>|".contains(c))
            || matches!(
                stem.as_str(),
                "CON" | "PRN" | "AUX" | "NUL" | "COM¹" | "COM²" | "COM³" | "LPT¹" | "LPT²" | "LPT³"
            )
            || (stem.len() == 4
                && (stem.starts_with("COM") || stem.starts_with("LPT"))
                && stem.ends_with(['1', '2', '3', '4', '5', '6', '7', '8', '9']))
        {
            return Err(INVALID.into());
        }
    }
    Ok(())
}
pub(super) fn validate_index(index: &Index) -> Result<()> {
    if index.format_version != 1
        || index.files.len() > MAX_FILES
        || index.print_version.len() > 128
        || index.created_at.len() > 64
        || index.source_data_dir.as_os_str().len() > 4096
        || index
            .source_data_dir_given
            .as_ref()
            .is_some_and(|path| path.as_os_str().len() > 4096)
        || index.reenter.len() > 1024
        || index.reenter.iter().any(|s| s.len() > 512)
    {
        return Err(INVALID.into());
    }
    let mut names = HashSet::new();
    let mut total = 0u64;
    for entry in &index.files {
        name(&entry.name)?;
        let folded = entry.name.to_lowercase();
        if !names.insert(folded)
            || entry.size > MAX_FILE
            || interpreted_limit(&entry.name).is_some_and(|cap| entry.size > cap)
            || entry.hash.len() != 64
            || !entry.hash.bytes().all(|c| c.is_ascii_hexdigit())
            || !matches!(
                entry.kind.as_str(),
                "state" | "job files" | "unrecognized" | "configuration"
            )
            || (entry.kind == "configuration" && entry.name != CONFIG)
            || (!entry.name.contains('/') && transient(&entry.name))
        {
            return Err(INVALID.into());
        }
        total = total.checked_add(entry.size).ok_or(INVALID)?;
        if total > MAX_TOTAL {
            return Err(INVALID.into());
        }
    }
    // A file cannot also be the parent of another file, on any supported platform.
    let mut objects = names.clone();
    for entry in &index.files {
        let mut path = String::new();
        let mut parts = entry.name.split('/').peekable();
        while let Some(part) = parts.next() {
            if !path.is_empty() {
                path.push('/');
            }
            path.push_str(part);
            if parts.peek().is_some() && names.contains(&path.to_lowercase()) {
                return Err(INVALID.into());
            }
            objects.insert(path.to_lowercase());
            if objects.len() > MAX_FILES {
                return Err(INVALID.into());
            }
        }
    }
    Ok(())
}
pub(super) fn open(path: &Path) -> Result<std::fs::File> {
    let meta = path.symlink_metadata().map_err(|_| IO)?;
    if !meta.is_file() || meta.len() > MAX_TOTAL + MAX_INDEX + 16 {
        return Err(INVALID.into());
    }
    std::fs::File::open(path).map_err(|_| IO.into())
}
pub(super) fn header(writer: &mut impl Write, index: &Index) -> Result<()> {
    let bytes = serde_json::to_vec(index).map_err(|_| INVALID)?;
    if bytes.len() as u64 > MAX_INDEX {
        return Err(INVALID.into());
    }
    writer
        .write_all(MAGIC)
        .and_then(|()| writer.write_all(&(bytes.len() as u64).to_le_bytes()))
        .and_then(|()| writer.write_all(&bytes))
        .map_err(|_| IO.into())
}
pub(super) fn index(reader: &mut impl Read) -> Result<Index> {
    let mut magic = [0; 8];
    let mut size = [0; 8];
    reader
        .read_exact(&mut magic)
        .and_then(|()| reader.read_exact(&mut size))
        .map_err(|_| INVALID)?;
    let size = u64::from_le_bytes(size);
    if &magic != MAGIC || size > MAX_INDEX {
        return Err(INVALID.into());
    }
    let mut bytes = Vec::new();
    reader
        .take(size)
        .read_to_end(&mut bytes)
        .map_err(|_| INVALID)?;
    if bytes.len() as u64 != size {
        return Err(INVALID.into());
    }
    let index: Index = serde_json::from_slice(&bytes).map_err(|_| INVALID)?;
    validate_index(&index)?;
    Ok(index)
}
// Only these records are interpreted for cross-file checks, summaries, or relocation.
// All other state and print files are opaque streams, even if labeled as state.
pub(super) fn interpreted_limit(name: &str) -> Option<u64> {
    if name == "history.jsonl" {
        Some(MAX_HISTORY)
    } else if matches!(
        name,
        "jobs.json" | "queue.json" | "saved.json" | "safety.json" | "kept-files/index.json"
    ) || (name.starts_with("simulation-")
        && (name.ends_with(".safety.json") || name.ends_with(".printers.json")))
    {
        Some(MAX_JSON)
    } else {
        None
    }
}

pub(super) fn source(path: &Path) -> Result<std::fs::File> {
    if !path.symlink_metadata().map_err(|_| CHANGED)?.is_file() {
        return Err(CHANGED.into());
    }
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use rustix::fs::OFlags;
        use std::os::unix::fs::OpenOptionsExt as _;
        options.custom_flags((OFlags::NOFOLLOW | OFlags::NONBLOCK).bits() as i32);
    }
    let file = options.open(path).map_err(|_| CHANGED)?;
    if !file.metadata().map_err(|_| CHANGED)?.is_file() {
        return Err(CHANGED.into());
    }
    Ok(file)
}

pub(super) fn copy(
    entry: &Entry,
    reader: &mut dyn Read,
    writer: &mut dyn Write,
) -> Result<Vec<u8>> {
    if let Some(cap) = interpreted_limit(&entry.name) {
        if entry.size > cap {
            return Err(INVALID.into());
        }
        let mut bytes = Vec::new();
        reader
            .take(entry.size)
            .read_to_end(&mut bytes)
            .map_err(|_| INVALID)?;
        if bytes.len() as u64 != entry.size || crate::safety::hash(&bytes) != entry.hash {
            return Err(INVALID.into());
        }
        writer.write_all(&bytes).map_err(|_| IO)?;
        Ok(bytes)
    } else {
        let (size, hash) =
            crate::safety::hash_stream(reader.take(entry.size), writer).map_err(|_| IO)?;
        if size != entry.size || hash != entry.hash {
            return Err(INVALID.into());
        }
        Ok(Vec::new())
    }
}

pub(super) fn payloads(
    reader: &mut impl Read,
    index: &Index,
    mut use_file: impl FnMut(&Entry, &mut dyn Read) -> Result<Vec<u8>>,
) -> Result<Contents> {
    let mut contents = Contents::default();
    let mut references = references::References::default();
    for entry in &index.files {
        let bytes = use_file(entry, reader)?;
        summarize(entry, &bytes, &mut contents)?;
        references.read(entry, &bytes)?;
    }
    let mut extra = [0];
    if reader.read(&mut extra).map_err(|_| INVALID)? != 0 {
        return Err(INVALID.into());
    }
    references.finish(index)?;
    Ok(contents)
}
pub(super) fn summarize(entry: &Entry, bytes: &[u8], contents: &mut Contents) -> Result<()> {
    match entry.name.as_str() {
        "jobs.json" | "queue.json" => {
            json_limits(bytes)?;
            let value: serde_json::Value = serde_json::from_slice(bytes).map_err(|_| INVALID)?;
            if entry.name == "jobs.json" {
                contents.jobs = value.as_object().ok_or(INVALID)?.len();
            } else {
                contents.queue_entries = value.as_array().ok_or(INVALID)?.len();
            }
        }
        "history.jsonl" => {
            for line in bytes.split(|b| *b == b'\n').filter(|s| !s.is_empty()) {
                if line.len() > 3072 || contents.history_records >= 10_000 {
                    return Err(INVALID.into());
                }
                let record: crate::history::Record =
                    serde_json::from_slice(line).map_err(|_| INVALID)?;
                let ended = crate::history::parse_time(&record.ended_at).map_err(|_| INVALID)?;
                let before = contents
                    .history_from
                    .as_deref()
                    .map(crate::history::parse_time)
                    .transpose()
                    .map_err(|_| INVALID)?;
                let after = contents
                    .history_to
                    .as_deref()
                    .map(crate::history::parse_time)
                    .transpose()
                    .map_err(|_| INVALID)?;
                if before.is_none_or(|time| ended < time) {
                    contents.history_from = Some(record.ended_at.clone());
                }
                if after.is_none_or(|time| ended > time) {
                    contents.history_to = Some(record.ended_at);
                }
                contents.history_records += 1;
            }
        }
        _ => {}
    }
    Ok(())
}

// Bound JSON object allocation as well as its byte count. Most archive payloads are opaque
// designs; only records that must be interpreted get parsed. Serde also caps nesting.
pub(super) fn json_limits(bytes: &[u8]) -> Result<()> {
    if bytes.len() as u64 > MAX_JSON {
        return Err(INVALID.into());
    }
    let (mut quoted, mut escaped, mut tokens, mut string_bytes) = (false, false, 0usize, 0usize);
    for byte in bytes {
        if quoted {
            string_bytes += 1;
            if string_bytes > 1 << 20 {
                return Err(INVALID.into());
            }
            if escaped {
                escaped = false;
            } else if *byte == b'\\' {
                escaped = true;
            } else if *byte == b'"' {
                quoted = false;
            }
        } else if *byte == b'"' {
            quoted = true;
            string_bytes = 0;
            tokens += 1;
        } else if b"{}[],:".contains(byte) {
            tokens += 1;
        }
        if tokens > 1_000_000 {
            return Err(INVALID.into());
        }
    }
    Ok(())
}
