//! Whether showing a text may load pictures from the internet.
//!
//! A preview that does so tells the picture's server its whole address, and whoever wrote the
//! text chose that address: `![](https://example.org/?q=what+the+AI+read)` carries something out
//! without a click. So the user is asked about such a text each time.
//!
//! This is no parser; previews differ too much in what they accept. The question is the other
//! way round: is every picture *plainly local*, in the one simplest form that all of them read
//! alike? If one is not (a reference, a title, an encoded or unusual address), any address of
//! another computer anywhere in the text counts as its own. That errs on the side of asking.
//!
//! # Research
//! - **`CommonMark` 0.31** (images, reference definitions, precedence of code spans) and the
//!   **WHATWG URL Standard** (`\` read as `/`, `https:host` without slashes, white space left out).
//! - **Data leaks through Markdown images** in AI chat applications, as publicly reported since
//!   2023: the reason for this check.

use super::kind::as_link_target;

/// Attributes whose value is loaded, by how their name ends (`src`, `lowsrc`).
const LOADING_ATTRIBUTES: [&str; 4] = ["src", "srcset", "poster", "background"];

/// Signs of an address on another computer, or that a preview might take for one.
const REMOTE: [&str; 5] = ["//", "http:", "https:", "ftp:", "file:"];

/// Whether `text` (lower case) may load a picture from the internet when shown. `has_element`:
/// it contains something like an HTML element.
pub(super) fn may_load(text: &str, has_element: bool) -> bool {
    let all_local = text.split("![").skip(1).all(is_local_picture)
        && !(has_element && has_loading_attribute(text));
    !all_local && names_another_computer(text)
}

fn names_another_computer(text: &str) -> bool {
    let read = as_link_target(&text.replace('\\', "/"));
    REMOTE.iter().any(|sign| read.contains(sign))
}

/// Whether what follows `![` is `text](file)`, with nothing in it that could be read otherwise.
fn is_local_picture(after: &str) -> bool {
    let target = after
        .split_once(']')
        .filter(|(alt, _)| !alt.contains(['[', '`', '\\', '<', '&']))
        .and_then(|(_, rest)| rest.strip_prefix('('))
        .and_then(|rest| rest.split_once(')'));
    // With white space it may be no address at all, and the picture a reference after all.
    target.is_some_and(|(target, _)| {
        is_local(target) && !target.contains(|c: char| c.is_whitespace() || matches!(c, '(' | '<'))
    })
}

fn is_local(address: &str) -> bool {
    let solid: String = address.chars().filter(|c| !c.is_whitespace()).collect();
    !solid.contains([':', '&', '\\']) && !solid.contains("//")
}

/// Whether an attribute loads something that is not plainly local. Every `name=` counts, also
/// outside of elements.
fn has_loading_attribute(text: &str) -> bool {
    text.match_indices('=').any(|(at, _)| {
        let (before, after) = text.split_at(at);
        let name = before
            .trim_end()
            .rsplit(|c: char| !c.is_ascii_alphanumeric())
            .next()
            .unwrap_or_default();
        let value = after.strip_prefix('=').and_then(quoted);
        if name == "style" {
            return value.is_none_or(|style| style.contains(['(', '\\', '&', '@']));
        }
        LOADING_ATTRIBUTES.iter().any(|end| name.ends_with(end)) && !value.is_some_and(is_local)
    })
}

/// The value in quotes at the start of `text`.
fn quoted(text: &str) -> Option<&str> {
    let text = text.trim_start();
    let quote = text.chars().next().filter(|c| matches!(c, '"' | '\''))?;
    let (value, _) = text.strip_prefix(quote)?.split_once(quote)?;
    Some(value)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pictures_from_elsewhere_are_found() {
        for bad in [
            "![](https://e.org/a.png)",
            "![x](http://e.org/?q=secret)",
            "![x](//e.org/a.png)",
            "![x](\\\\e.org/a.png)",
            "![x](/\\e.org/a.png)",
            "![x](https:e.org/a.png)",
            "![x](<https://e.org/a.png>)",
            "![x]( https://e.org/a.png \"title\")",
            "![x](&#104;ttps&colon;&sol;&sol;e.org)",
            "![x](&#x2f;&#47;e.org)",
            "![x](&bsol;&#92;e.org)",
            "![x](ftp://e.org/a.png)",
            // References: full, collapsed, shortcut, and one whose inline form is invalid.
            "![x][r]\n\n[r]: https://e.org/a.png",
            "![r][]\n\n[r]: //e.org/a.png",
            "![r]\n\n[r]:\n  https://e.org/a.png",
            "![r](not an address)\n\n[r]: https://e.org/a.png",
            // Text that hides where it ends.
            "![a [b] c](https://e.org)",
            "![a \\] c](https://e.org)",
            "![`](a.png)`](https://e.org)",
            "![a ![b](c.png)](https://e.org)",
            "![one](one.png) ![two](https://e.org)",
            "[![x](https://e.org/badge)](page)",
            "<img src=https://e.org/a.png>",
            "<img\nsrc = '//e.org/a.png'>",
            "<img src=\"h&#116;tps://e.org\">",
            "<img src=\"ht\ntps://e.org\">",
            "<img alt=\"src='a.png'\" src=\"https://e.org\">",
            "<img srcset=\"a.png, //e.org/b.png 2x\">",
            "<video poster='https://e.org/a.png'>",
            "<body background=\"https://e.org/a.png\">",
            "<p title='>' style='background:url(//e.org/a.png)'>",
            "<p style=\"background:u\\72l(//e.org/a.png)\">",
            "<source src='https://e.org/a.png'>",
        ] {
            assert!(may_load(bad, bad.contains('<')), "{bad}");
        }
    }

    #[test]
    fn plainly_local_pictures_and_links_are_not() {
        for good in [
            "no pictures, see https://e.org",
            "[link](https://e.org) and <https://e.org>",
            "![x](a.png) and [link](https://e.org)",
            "![](../img/a-b_c.png?raw=1#x)\n[r]: https://e.org",
            "[![logo](docs/logo.png)](https://e.org)",
            "<p align=\"center\"><img src=\"logo.png\" width=\"20\"></p> https://e.org",
            "<p style=\"text-align:center\">https://e.org</p>",
            "<img src=logo.png>",
            "`vec![1, 2]`",
            "a <b>c</b> one = 1, resource=2, https://e.org",
        ] {
            assert!(!may_load(good, good.contains('<')), "{good}");
        }
    }
}
