// SPDX-FileCopyrightText: MailCraft contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
//! Explorer's copied files: CF_HDROP and DROPFILES, read from the public Windows Shell spec.
//! No file is opened here. Only an explicit Paste in a composer reads the paths; the existing
//! compose.attach route checks and reads each regular file, with the usual attachment limits.

const CF_HDROP: u32 = 15;
const MAX_BYTES: usize = 1 << 20;
const MAX_PATH_UNITS: usize = 32_768;
const MAX_PATHS: usize = 4096;
const INVALID: &str = "the clipboard file list is invalid or too large";

pub(crate) fn offered() -> bool {
    clipboard_win::is_format_avail(CF_HDROP)
}

pub(crate) fn read() -> Result<Vec<String>, String> {
    let _clipboard = clipboard_win::Clipboard::new_attempts(3).map_err(|e| e.to_string())?;
    if !offered() {
        return Ok(Vec::new());
    }
    let size = clipboard_win::raw::size(CF_HDROP).map(|n| n.get()).filter(|n| *n <= MAX_BYTES).ok_or(INVALID)?;
    let mut bytes = vec![0; size];
    let copied = clipboard_win::raw::get(CF_HDROP, &mut bytes).map_err(|e| e.to_string())?;
    bytes.truncate(copied);
    decode(&bytes).map_err(str::to_string)
}

/// DROPFILES has a 20-byte header, a byte offset to the names, and a flag for UTF-16 names.
/// Explorer uses UTF-16. Reject legacy ANSI rather than guess the system's code page and read
/// a different file. Each path and the list have a NUL terminator; allocation and loops are capped.
fn decode(bytes: &[u8]) -> Result<Vec<String>, &'static str> {
    let dword = |at: usize| bytes.get(at..at.saturating_add(4)).and_then(|b| <[u8; 4]>::try_from(b).ok()).map(u32::from_le_bytes).ok_or(INVALID);
    if bytes.len() < 20 || bytes.len() > MAX_BYTES || dword(16)? == 0 {
        return Err(INVALID);
    }
    let offset = usize::try_from(dword(0)?).map_err(|_| INVALID)?;
    if offset < 20 || offset % 2 != 0 {
        return Err(INVALID);
    }
    let data = bytes.get(offset..).ok_or(INVALID)?;
    let mut paths = Vec::new();
    let mut units = Vec::new();
    for pair in data.as_chunks::<2>().0 {
        let unit = u16::from_le_bytes(*pair);
        if unit == 0 {
            if units.is_empty() {
                return Ok(paths);
            }
            let path = String::from_utf16(&units).map_err(|_| INVALID)?;
            if !file_path(&path) || paths.len() >= MAX_PATHS {
                return Err(INVALID);
            }
            paths.push(path);
            units.clear();
        } else {
            if units.len() >= MAX_PATH_UNITS {
                return Err(INVALID);
            }
            units.push(unit);
        }
    }
    Err(INVALID)
}

/// Shell files, never a device, named pipe, drive-relative name or alternate data stream.
fn file_path(path: &str) -> bool {
    use std::path::{Component, Path, Prefix};
    let path = Path::new(path);
    if !path.is_absolute() {
        return false;
    }
    let mut parts = path.components();
    if !matches!(parts.next(), Some(Component::Prefix(p)) if matches!(p.kind(), Prefix::Disk(_) | Prefix::UNC(_, _) | Prefix::VerbatimDisk(_) | Prefix::VerbatimUNC(_, _)))
    {
        return false;
    }
    parts.all(|part| match part {
        Component::RootDir => true,
        Component::Normal(name) => {
            let Some(name) = name.to_str() else { return false };
            let stem = name.split('.').next().unwrap_or_default().trim_end().to_ascii_uppercase();
            !name.contains(':')
                && !matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$")
                && !matches!(
                    stem.strip_prefix("COM").or_else(|| stem.strip_prefix("LPT")),
                    Some("1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³")
                )
        }
        _ => false,
    })
}

#[cfg(test)]
#[path = "clipboard_files_tests.rs"]
mod tests;
