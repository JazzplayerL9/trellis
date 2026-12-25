//! What a new version of a file changes, for the user's card.
//!
//! A plain longest-common-subsequence comparison of lines, after what both have at the start
//! and the end is set aside. Its table grows with the product of what is left, so that is
//! limited; beyond it the card says that the files are too large to compare.

use trellis_proto::file_change::{
    ChangedLine, FileChange, LineChange, MAX_CHANGED_LINES, Unseen, is_showable,
};

use crate::names::holds_private_key;

/// Largest version compared, in bytes.
const MAX_COMPARED: usize = 1024 * 1024;

/// Most cells of the table.
const MAX_CELLS: usize = 4_000_000;

/// What replacing `old` with `new` changes. A new file has an empty `old`.
#[must_use]
pub fn between(old: &[u8], new: &[u8]) -> FileChange {
    if holds_private_key(old) || holds_private_key(new) {
        return FileChange::Unseen(Unseen::Secret);
    }
    if old.len().max(new.len()) > MAX_COMPARED {
        return FileChange::Unseen(Unseen::TooLarge);
    }
    let text = |bytes| {
        std::str::from_utf8(bytes)
            .ok()
            .filter(|text| !text.contains('\0'))
    };
    let (Some(old), Some(new)) = (text(old), text(new)) else {
        return FileChange::Unseen(Unseen::NotText);
    };
    let old: Vec<&str> = old.split_inclusive('\n').collect();
    let new: Vec<&str> = new.split_inclusive('\n').collect();
    changed(&old, &new).map_or(FileChange::Unseen(Unseen::TooLarge), |lines| {
        FileChange::Lines(summary(&lines, &old, &new))
    })
}

/// The lines only one side has, in order, removed ones first where both changed. `true` is new.
fn changed<'a>(old: &[&'a str], new: &[&'a str]) -> Option<Vec<(bool, &'a str)>> {
    let alike = |(a, b): &(&&str, &&str)| a == b;
    let start = old.iter().zip(new).take_while(alike).count();
    let (old, new) = (old.get(start..)?, new.get(start..)?);
    let end = old
        .iter()
        .rev()
        .zip(new.iter().rev())
        .take_while(alike)
        .count();
    let old = old.get(..old.len().saturating_sub(end))?;
    let new = new.get(..new.len().saturating_sub(end))?;
    let width = new.len().saturating_add(1);
    let cells = old.len().saturating_add(1).checked_mul(width)?;
    if cells > MAX_CELLS {
        return None;
    }
    // common[i * width + j]: how many lines old[i..] and new[j..] have in common.
    let mut common = vec![0_u32; cells];
    let at = |i: usize, j: usize| i.saturating_mul(width).saturating_add(j);
    let read = |table: &[u32], cell: usize| table.get(cell).copied().unwrap_or(0);
    for (i, a) in old.iter().enumerate().rev() {
        for (j, b) in new.iter().enumerate().rev() {
            let (below, right) = (i.saturating_add(1), j.saturating_add(1));
            let best = if a == b {
                read(&common, at(below, right)).saturating_add(1)
            } else {
                read(&common, at(below, j)).max(read(&common, at(i, right)))
            };
            if let Some(cell) = common.get_mut(at(i, j)) {
                *cell = best;
            }
        }
    }
    let (mut i, mut j) = (0_usize, 0_usize);
    let mut lines = Vec::new();
    loop {
        let (below, right) = (i.saturating_add(1), j.saturating_add(1));
        match (old.get(i), new.get(j)) {
            (Some(a), Some(b)) if a == b => (i, j) = (below, right),
            (Some(a), other)
                if other.is_none()
                    || read(&common, at(below, j)) >= read(&common, at(i, right)) =>
            {
                lines.push((false, *a));
                i = below;
            }
            (_, Some(b)) => {
                lines.push((true, *b));
                j = right;
            }
            _ => return Some(lines),
        }
    }
}

/// Counts `lines` and takes the first ones, up to one that cannot be shown as it is.
fn summary(lines: &[(bool, &str)], old: &[&str], new: &[&str]) -> LineChange {
    let count = |wanted: bool| {
        let lines = lines.iter().filter(|(added, _)| *added == wanted);
        u64::try_from(lines.count()).unwrap_or(u64::MAX)
    };
    let shown = |(added, line): &(bool, &str)| {
        let text = line.strip_suffix('\n').unwrap_or(line);
        // Two lines that differ only in the line break would look the same.
        let other = if *added { old } else { new };
        let twin = |o: &&str| *o != *line && o.strip_suffix('\n').unwrap_or(o) == text;
        (is_showable(text) && !other.iter().any(twin)).then(|| ChangedLine {
            added: *added,
            text: text.to_owned(),
        })
    };
    LineChange {
        added: count(true),
        removed: count(false),
        first: lines
            .iter()
            .map_while(shown)
            .take(MAX_CHANGED_LINES)
            .collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Added, removed, and the lines shown with their marks.
    fn seen(old: &str, new: &str) -> Option<(u64, u64, Vec<String>)> {
        match between(old.as_bytes(), new.as_bytes()) {
            FileChange::Lines(lines) => {
                assert!(lines.is_valid());
                let first = lines.first.iter();
                let marked =
                    first.map(|l| format!("{}{}", if l.added { "+" } else { "-" }, l.text));
                Some((lines.added, lines.removed, marked.collect()))
            }
            FileChange::Unseen(_) => None,
        }
    }

    fn lines(added: u64, removed: u64, first: &[&str]) -> (u64, u64, Vec<String>) {
        let first = first.iter().map(|&line| line.to_owned()).collect();
        (added, removed, first)
    }

    #[test]
    fn changed_lines_are_counted_and_the_first_shown_in_order() {
        assert_eq!(
            seen("a\nb\nc\n", "a\nx\nc\n"),
            Some(lines(1, 1, &["-b", "+x"]))
        );
        assert_eq!(seen("a\nb\n", "a\nb\n"), Some(lines(0, 0, &[])));
        assert_eq!(seen("", "a\n\nb"), Some(lines(3, 0, &["+a", "+", "+b"])));
        assert_eq!(seen("a\nb\n", ""), Some(lines(0, 2, &["-a", "-b"])));
        assert_eq!(
            seen("a\nb\nc\nd\ne\n", "b\nx\nd\ne\nf\n"),
            Some(lines(2, 2, &["-a", "-c", "+x", "+f"]))
        );
        assert_eq!(
            seen("", "1\n2\n3\n4\n5\n6\n"),
            Some(lines(6, 0, &["+1", "+2", "+3", "+4"]))
        );
    }

    #[test]
    fn a_line_that_would_look_different_ends_the_list() {
        assert_eq!(seen("", "a\n\tb\nc\n"), Some(lines(3, 0, &["+a"])));
        assert_eq!(seen("a\n", "a\r\n"), Some(lines(1, 1, &["-a"])));
        assert_eq!(
            seen("a", "a\n"),
            Some(lines(1, 1, &[])),
            "only the line break"
        );
        assert_eq!(seen("", "a\u{202e}b\nc\n"), Some(lines(2, 0, &[])));
    }

    #[test]
    fn what_cannot_be_compared_is_said() {
        let why = |old: &[u8], new: &[u8]| match between(old, new) {
            FileChange::Unseen(why) => Some(why),
            FileChange::Lines(_) => None,
        };
        assert_eq!(why(b"a", b"\xff"), Some(Unseen::NotText));
        assert_eq!(why(b"a\0", b"a"), Some(Unseen::NotText));
        let key = b"-----BEGIN PRIVATE KEY-----\n";
        assert_eq!(why(key, b"a"), Some(Unseen::Secret));
        assert_eq!(why(b"a", key), Some(Unseen::Secret));
        let large = vec![b'a'; MAX_COMPARED + 1];
        assert_eq!(why(&large, b"a"), Some(Unseen::TooLarge));
        let many = |c: &str| format!("{c}\n").repeat(3_000);
        let (a, b) = (many("a"), many("b"));
        assert_eq!(why(a.as_bytes(), b.as_bytes()), Some(Unseen::TooLarge));
    }
}
