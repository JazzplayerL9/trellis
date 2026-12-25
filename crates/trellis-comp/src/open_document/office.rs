//! What an office file contains, as far as its list of parts tells.
//!
//! The current formats (OOXML and ODF) are ZIP archives. Applications find the parts through the
//! *central directory* at the end, so that is what is read here, strictly: it must end right
//! before the end record and be complete. A file that lists macros is refused, whatever its name
//! says. This is no proof that others have none: a part may have any name. So the user is asked
//! about every office file and warned.
//!
//! The old binary formats (`.doc`, `.xls`, `.ppt`) are small file systems. An entry with a name
//! under which macros are kept is found ([`old_has_macros`]), but `PowerPoint` packs them into its
//! one stream and Excel 4 macros are ordinary sheets. So their card says that they cannot be
//! ruled out.
//!
//! # Research
//! - **ECMA-376 Part 2** (Open Packaging Conventions), **OASIS ODF 1.3 Part 2** (`mimetype` as
//!   the first, uncompressed entry), **APPNOTE.TXT** (ZIP): the layout read here.
//! - **\[MS-CFB\]** 2.6 (directory entries: 128 bytes, aligned, the name first) and
//!   **\[MS-OVBA\]** 2.2 (`Macros` in Word, `_VBA_PROJECT_CUR` in Excel).
//! - **oletools / `olevba`** (BSD, behaviour only): `vbaProject.bin`, Excel 4 macro sheets and
//!   `ActiveX` parts as signs of active content.

use std::io;
use std::os::unix::fs::FileExt as _;

use super::place::Found;

/// The end record without its comment.
const END_BYTES: usize = 22;

/// The largest list of parts read.
const MAX_DIRECTORY: usize = 1024 * 1024;

/// What the parts of a file say about it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Parts {
    /// It is not the kind of file it should be, or cannot be read.
    Unclear,
    /// It has macros or other active parts.
    Macros,
    /// Neither.
    Fine,
}

/// Looks at the parts of `found`, whose main ones are in the folder `main` (OOXML: `word/`), or
/// which is ODF if that is empty.
pub fn parts(found: &Found, main: &str) -> Parts {
    let Some(names) = names(found) else {
        return Parts::Unclear;
    };
    let has = |test: &dyn Fn(&str) -> bool| names.iter().any(|name| test(name));
    let right = if main.is_empty() {
        has(&|name| name == "content.xml")
    } else {
        has(&|name| name == "[content_types].xml") && has(&|name| name.starts_with(main))
    };
    if !right {
        return Parts::Unclear;
    }
    let active = |name: &str| {
        name.contains("vbaproject")
            || name.contains("vbadata")
            || name.contains("macrosheets/")
            || name.contains("activex/")
            || name.starts_with("basic/")
            || name.starts_with("scripts/")
    };
    if has(&active) {
        Parts::Macros
    } else {
        Parts::Fine
    }
}

/// A directory entry of the old formats: its name takes the first 64 bytes.
const ENTRY_BYTES: usize = 128;

/// Whether a file in one of the old formats has a directory entry named as macros are. Looks at
/// every place where an entry can be instead of following the chain of sectors, which a damaged
/// file may hide from us and not from an office program.
pub fn old_has_macros(found: &Found) -> io::Result<bool> {
    let mut piece = vec![0_u8; 8192 * ENTRY_BYTES];
    let mut at = 0_u64;
    loop {
        let mut filled = 0;
        while let Some(rest) = piece.get_mut(filled..).filter(|rest| !rest.is_empty()) {
            let from = at.saturating_add(u64::try_from(filled).unwrap_or(u64::MAX));
            match found.file().read_at(rest, from) {
                Ok(0) => break,
                Ok(read) => filled += read,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => return Err(e),
            }
        }
        let read = piece.get(..filled).unwrap_or_default();
        if read.chunks(ENTRY_BYTES).any(is_macro_entry) {
            return Ok(true);
        }
        if filled < piece.len() {
            return Ok(false);
        }
        at = at.saturating_add(u64::try_from(filled).unwrap_or(u64::MAX));
    }
}

/// Names are UTF-16 and compared without case. `Macros` must be the whole name.
fn is_macro_entry(entry: &[u8]) -> bool {
    let starts = |name: &str| {
        let mut units = entry.as_chunks::<2>().0.iter();
        name.bytes().all(|want| {
            units
                .next()
                .is_some_and(|unit| matches!(unit, [low, 0] if low.eq_ignore_ascii_case(&want)))
        })
    };
    starts("_VBA_PROJECT") || starts("Macros\0")
}

fn number(bytes: &[u8], at: usize, size: usize) -> Option<usize> {
    let bytes = bytes.get(at..at.checked_add(size)?)?;
    bytes.iter().rev().try_fold(0_usize, |value, byte| {
        value.checked_mul(256)?.checked_add(usize::from(*byte))
    })
}

/// The names of all parts, in lower case and with `/`. `None` unless the archive is exactly as it
/// should be.
fn names(found: &Found) -> Option<Vec<String>> {
    let len = usize::try_from(found.file().metadata().ok()?.len()).ok()?;
    let read = |at: usize, size: usize| {
        let mut bytes = vec![0_u8; size];
        let at = u64::try_from(at).ok()?;
        found.file().read_exact_at(&mut bytes, at).ok()?;
        Some(bytes)
    };
    // The end record may be followed by a comment, whose length it says.
    let tail_at = len.saturating_sub(END_BYTES + usize::from(u16::MAX));
    let tail = read(tail_at, len.checked_sub(tail_at)?)?;
    let end = (0..=tail.len().checked_sub(END_BYTES)?).rev().find(|at| {
        tail.get(*at..)
            .is_some_and(|t| t.starts_with(b"PK\x05\x06"))
            && number(&tail, at + 20, 2) == tail.len().checked_sub(at + END_BYTES)
    })?;
    let (count, size, start) = (
        number(&tail, end + 10, 2)?,
        number(&tail, end + 12, 4)?,
        number(&tail, end + 16, 4)?,
    );
    let (directory_end, end_at) = (start.checked_add(size)?, tail_at.checked_add(end)?);
    if size > MAX_DIRECTORY || directory_end != end_at {
        return None;
    }
    let directory = read(start, size)?;
    let mut names = Vec::new();
    let mut at = 0;
    while at < size {
        if !directory.get(at..)?.starts_with(b"PK\x01\x02") {
            return None;
        }
        let name_at = at + 46;
        let name_end = name_at + number(&directory, at + 28, 2)?;
        let name = String::from_utf8_lossy(directory.get(name_at..name_end)?);
        let name = name.replace('\\', "/").to_lowercase();
        names.push(name.trim_start_matches('/').to_owned());
        at = name_end + number(&directory, at + 30, 2)? + number(&directory, at + 32, 2)?;
    }
    (at == size && names.len() == count).then_some(names)
}
