//! The reports of all programs as text for a terminal.

use std::collections::BTreeMap;
use std::fmt::Write as _;

use crate::record::Report;

/// The pieces in `reports` at `now` (seconds since 1970).
///
/// The programs come by name, and in each the piece first that took the most time. `only_late` leaves out what was never late, and `runs`
/// tells whether a process is still there.
#[must_use]
pub fn table(
    reports: &BTreeMap<String, Report>,
    now: u64,
    only_late: bool,
    runs: &dyn Fn(u32) -> bool,
) -> String {
    let mut text = String::new();
    for (program, report) in reports {
        let mut pieces: Vec<_> = report
            .pieces
            .iter()
            .filter(|(_, piece)| !only_late || piece.late > 0)
            .collect();
        if pieces.is_empty() {
            continue;
        }
        pieces.sort_by_key(|(_, piece)| std::cmp::Reverse(piece.total_us));
        let state = if runs(report.pid) {
            format!("counting for {}", ago(now.saturating_sub(report.since)))
        } else {
            "ENDED, last numbers".to_owned()
        };
        if !text.is_empty() {
            text.push('\n');
        }
        let _ = writeln!(text, "{} ({state})", plain(program));
        let _ = writeln!(
            text,
            "  {:<44} {:>9} {:>10} {:>10} {:>8} {:>6}",
            "piece", "runs", "average", "longest", "limit", "late"
        );
        for (name, piece) in pieces {
            let _ = write!(
                text,
                "  {:<44} {:>9} {:>10} {:>10} {:>8} {:>6}",
                plain(name),
                piece.runs,
                millis(piece.average_us()),
                millis(piece.worst_us),
                millis(piece.limit_us),
                piece.late
            );
            if let Some(at) = piece.late_at {
                let _ = write!(text, "  last {} ago", ago(now.saturating_sub(at)));
            }
            text.push('\n');
        }
    }
    if text.is_empty() {
        let nothing = if only_late {
            "Nothing was late.\n"
        } else {
            "Nothing was measured yet.\n"
        };
        text.push_str(nothing);
    }
    text
}

/// Names can come from anybody: nothing in them may steer the terminal.
fn plain(name: &str) -> String {
    name.chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect()
}

fn millis(us: u64) -> String {
    format!("{}.{:02} ms", us / 1000, us % 1000 / 10)
}

fn ago(secs: u64) -> String {
    match secs {
        0..120 => format!("{secs} s"),
        120..7200 => format!("{} min", secs / 60),
        _ => format!("{} h", secs / 3600),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::record::Piece;

    fn reports() -> BTreeMap<String, Report> {
        let piece = |runs, late, total_us| Piece {
            runs,
            late,
            total_us,
            limit_us: 5000,
            worst_us: 12_345,
            late_at: (late > 0).then_some(900),
        };
        let pieces = [
            ("small".to_owned(), piece(10, 0, 1000)),
            ("big\u{1b}[2J".to_owned(), piece(4, 2, 50_000)),
        ];
        let report = Report {
            pid: 7,
            since: 400,
            written: 990,
            pieces: pieces.into(),
        };
        BTreeMap::from([("bar".to_owned(), report)])
    }

    #[test]
    fn the_biggest_piece_comes_first_and_says_when_it_was_late() {
        let text = table(&reports(), 1000, false, &|_| true);
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.first(), Some(&"bar (counting for 10 min)"));
        let big = lines.get(2).copied().unwrap_or_default();
        assert!(
            big.contains("12.50 ms") && big.contains("12.34 ms"),
            "{big}"
        );
        assert!(big.ends_with("2  last 100 s ago"), "{big}");
        assert!(lines.get(3).is_some_and(|l| l.contains("small")));
        assert!(!text.contains('\u{1b}'), "a name cannot steer the terminal");
    }

    #[test]
    fn only_the_late_ones_or_a_word_that_there_are_none() {
        let mut all = reports();
        assert!(!table(&all, 1000, true, &|_| true).contains("small"));
        assert!(table(&all, 1000, true, &|_| false).contains("ENDED"));
        for report in all.values_mut() {
            report.pieces.retain(|_, piece| piece.late == 0);
        }
        assert_eq!(table(&all, 1000, true, &|_| true), "Nothing was late.\n");
    }
}
