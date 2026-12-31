//! Desktop Entry `Exec=` parsing: tokenizing and field-code expansion, shared by every launcher.
//!
//! The `Super+R` launcher in `trellis-shell` and session autostart in `trellis-comp --session`
//! both start programs named by `.desktop` files, so both must turn an `Exec=` value into an
//! argv vector the same way. This module is that one implementation (it used to live in
//! `trellis-shell`'s launcher). It follows the [Desktop Entry Specification, "The Exec key"]:
//! quoting with `"`/`'`, backslash escapes, and the `%f %F %u %U %i %c %k %%` field codes, for
//! a launch **without** files or URLs, or with one document ([`expand_exec_for_file`]). The
//! result is only ever passed straight to `exec`; no shell is involved, so shell metacharacters are plain text.
//!
//! [Desktop Entry Specification, "The Exec key"]: https://specifications.freedesktop.org/desktop-entry-spec/latest/exec-variables.html

use std::path::Path;

/// Values substituted for the `%c`, `%i`, and `%k` field codes.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ExecContext {
    /// `Name=` of the entry (`%c`).
    pub name: Option<String>,
    /// `Icon=` of the entry (`%i` expands to `--icon <Icon>` when set).
    pub icon: Option<String>,
    /// Location of the `.desktop` file (`%k`).
    pub desktop_file: Option<String>,
}

/// Splits a freedesktop `Exec=` line into argv tokens with field codes expanded using an
/// empty [`ExecContext`]. Also used for ad-hoc commands typed into the launcher.
#[must_use]
pub fn sanitize_exec_tokens(exec: &str) -> Vec<String> {
    expand_exec(exec, &ExecContext::default())
}

/// Splits an `Exec=` value into argv tokens and expands field codes per the freedesktop
/// Desktop Entry Specification, for a launch **without** files or URLs.
///
/// - `%f %F %u %U` (and deprecated `%d %D %n %N`): no files are passed, so any argument
///   containing one is dropped entirely (`--file=%f` disappears instead of passing a
///   literal `%f` or a dangling `--file=`).
/// - `%i`: as a standalone argument, becomes `--icon <Icon>` if `Icon=` is set, otherwise
///   nothing; embedded in a larger argument it is removed.
/// - `%c`: replaced by the entry `Name=`; `%k`: replaced by the `.desktop` file path.
/// - `%v %m` (deprecated) and unknown codes are removed.
/// - `%%` becomes a literal `%`.
///
/// Arguments that become empty solely through field-code removal are dropped; explicitly
/// quoted empty arguments (`""`) are preserved. The result is only ever passed directly to
/// `exec`, never to a shell, so no shell metacharacters are interpreted.
#[must_use]
pub fn expand_exec(exec: &str, ctx: &ExecContext) -> Vec<String> {
    let mut out = Vec::new();
    for (token, quoted) in split_exec_tokens(exec) {
        expand_token(&token, quoted, ctx, None, &mut out);
    }
    out
}

/// [`expand_exec`] for a launch with one file, named by its absolute path. `%f %F` become the
/// path and `%u %U` its `file:` URL, as an argument of its own or as the value of an option
/// (`--open=%f`).
///
/// `None` unless the file ends up in the command line exactly once, or if it is not an absolute
/// path in UTF-8. Also `None` if the code is inside other text, as in `sh -c "view %f"`: there
/// a shell would read the file's name as part of its script.
#[must_use]
pub fn expand_exec_for_file(exec: &str, ctx: &ExecContext, file: &Path) -> Option<Vec<String>> {
    let path = file.to_str().filter(|_| file.is_absolute())?;
    let names = FileNames {
        path: Some(path),
        url: &file_url(path),
    };
    expand_exec_with(exec, ctx, names)
}

/// [`expand_exec_for_file`] with the address of a web page, which only `%u` and `%U` can stand
/// for: `None` for an application that takes files alone.
#[must_use]
pub fn expand_exec_for_page(exec: &str, ctx: &ExecContext, page: &str) -> Option<Vec<String>> {
    let web = page.starts_with("https://") || page.starts_with("http://");
    let names = FileNames {
        path: None,
        url: page,
    };
    web.then(|| expand_exec_with(exec, ctx, names)).flatten()
}

fn expand_exec_with(exec: &str, ctx: &ExecContext, names: FileNames<'_>) -> Option<Vec<String>> {
    let mut out = Vec::new();
    let mut times = 0_usize;
    for (token, quoted) in split_exec_tokens(exec) {
        if has_file_code(&token) && !is_file_argument(&token) {
            return None;
        }
        times = times.saturating_add(expand_token(&token, quoted, ctx, Some(names), &mut out));
    }
    (times == 1).then_some(out)
}

/// Whether `token` contains `%f`, `%F`, `%u` or `%U`.
fn has_file_code(token: &str) -> bool {
    let mut chars = token.chars();
    while let Some(c) = chars.next() {
        if c == '%' && matches!(chars.next(), Some('f' | 'F' | 'u' | 'U')) {
            return true;
        }
    }
    false
}

/// Whether `token` is one file code, alone or after `-option=`.
fn is_file_argument(token: &str) -> bool {
    let (option, code) = token.rsplit_once('=').unwrap_or(("-", token));
    matches!(code, "%f" | "%F" | "%u" | "%U")
        && option.starts_with('-')
        && option
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
}

/// The two ways to name a file. A web page has no path.
#[derive(Clone, Copy)]
struct FileNames<'a> {
    path: Option<&'a str>,
    url: &'a str,
}

/// The `file:` URL of an absolute path. Everything but unreserved characters and `/` is encoded.
fn file_url(path: &str) -> String {
    use std::fmt::Write as _;
    let mut url = String::from("file://");
    for byte in path.bytes() {
        if byte.is_ascii_alphanumeric() || b"-._~/".contains(&byte) {
            url.push(char::from(byte));
        } else {
            let _ = write!(url, "%{byte:02X}");
        }
    }
    url
}

/// The path in a `file:` URL of this computer, as programs are given it.
#[must_use]
pub fn path_of_file_url(url: &str) -> Option<std::path::PathBuf> {
    use std::os::unix::ffi::OsStringExt as _;
    let rest = url.strip_prefix("file://")?;
    let text = rest.strip_prefix("localhost").unwrap_or(rest);
    if !text.starts_with('/') {
        return None;
    }
    let mut path = Vec::with_capacity(text.len());
    let mut bytes = text.bytes();
    while let Some(byte) = bytes.next() {
        if byte == b'%' {
            let mut digit = || char::from(bytes.next()?).to_digit(16);
            let (high, low) = (digit()?, digit()?);
            path.push(u8::try_from(high * 16 + low).ok()?);
        } else {
            path.push(byte);
        }
    }
    (!path.contains(&0)).then(|| std::ffi::OsString::from_vec(path).into())
}

/// Tokenizes with double/single quotes and backslash escapes; returns `(token, was_quoted)`.
fn split_exec_tokens(exec: &str) -> Vec<(String, bool)> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut in_token = false;
    let mut quoted = false;
    let mut quote: Option<char> = None;
    let mut escaped = false;

    for ch in exec.chars() {
        if escaped {
            cur.push(ch);
            escaped = false;
            continue;
        }
        if ch == '\\' && quote != Some('\'') {
            escaped = true;
            in_token = true;
            continue;
        }
        if let Some(q) = quote {
            if ch == q {
                quote = None;
            } else {
                cur.push(ch);
            }
            continue;
        }
        match ch {
            '"' | '\'' => {
                quote = Some(ch);
                in_token = true;
                quoted = true;
            }
            c if c.is_whitespace() => {
                if in_token {
                    out.push((std::mem::take(&mut cur), quoted));
                }
                in_token = false;
                quoted = false;
            }
            _ => {
                cur.push(ch);
                in_token = true;
            }
        }
    }
    if in_token {
        out.push((cur, quoted));
    }
    out
}

/// Adds what `token` stands for to `out`. Returns how often `file` is in it.
fn expand_token(
    token: &str,
    quoted: bool,
    ctx: &ExecContext,
    file: Option<FileNames<'_>>,
    out: &mut Vec<String>,
) -> usize {
    if token == "%i" {
        if let Some(icon) = &ctx.icon {
            out.push("--icon".to_owned());
            out.push(icon.clone());
        }
        return 0;
    }
    let mut times = 0_usize;
    let mut result = String::with_capacity(token.len());
    let mut had_code = false;
    let mut chars = token.chars();
    while let Some(ch) = chars.next() {
        if ch != '%' {
            result.push(ch);
            continue;
        }
        match chars.next() {
            // `%%` unescapes to `%`; a trailing lone `%` is kept literally.
            Some('%') | None => result.push('%'),
            Some(code @ ('f' | 'F' | 'u' | 'U')) if file.is_some() => {
                let is_path = matches!(code, 'f' | 'F');
                let name = file.and_then(|f| if is_path { f.path } else { Some(f.url) });
                let Some(name) = name else {
                    return 0;
                };
                result.push_str(name);
                times = times.saturating_add(1);
            }
            // File/URL codes without a file: the whole argument is meaningless.
            Some('f' | 'F' | 'u' | 'U' | 'd' | 'D' | 'n' | 'N') => return 0,
            Some('c') => {
                had_code = true;
                result.push_str(ctx.name.as_deref().unwrap_or_default());
            }
            Some('k') => {
                had_code = true;
                result.push_str(ctx.desktop_file.as_deref().unwrap_or_default());
            }
            // %i embedded in a larger argument, deprecated %v/%m, and unknown codes.
            Some(_) => had_code = true,
        }
    }
    if result.is_empty() && (had_code || !quoted) {
        return 0;
    }
    out.push(result);
    times
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_url_leads_back_to_its_path() {
        for path in ["/a/base plate.3mf", "/a/100%/\u{fc}b.md", "/"] {
            let back = path_of_file_url(&file_url(path));
            assert_eq!(back.as_deref(), Some(std::path::Path::new(path)));
        }
        for url in [
            "file://other/a",
            "https://a/b",
            "file:///a%2",
            "file:///a%zz",
            "file:///%00",
        ] {
            assert_eq!(path_of_file_url(url), None, "{url}");
        }
    }

    #[test]
    fn a_page_goes_where_an_address_can_go() {
        let with = |exec: &str, page| expand_exec_for_page(exec, &ExecContext::default(), page);
        let page = "https://example.org/a?b=%20c";
        let expected = Some(vec!["web".to_owned(), page.to_owned()]);
        assert_eq!(with("web %U", page), expected);
        assert_eq!(with("web %u", page), expected);
        for exec in ["web %f", "web %F", "web", "sh -c \"web %u\""] {
            assert_eq!(with(exec, page), None, "{exec}");
        }
        assert_eq!(with("web %U", "file:///etc/passwd"), None);
        assert_eq!(with("web %U", "--version"), None);
    }

    #[test]
    fn a_file_is_one_argument_exactly_once() {
        let file = Path::new("/a b/%f;$x.txt");
        let with = |exec: &str| expand_exec_for_file(exec, &ExecContext::default(), file);
        let argv = |args: &[&str]| Some(args.iter().map(ToString::to_string).collect::<Vec<_>>());
        assert_eq!(with("v %f"), argv(&["v", "/a b/%f;$x.txt"]));
        assert_eq!(
            with("v --at=%F -n"),
            argv(&["v", "--at=/a b/%f;$x.txt", "-n"])
        );
        assert_eq!(with("v %u"), argv(&["v", "file:///a%20b/%25f%3B%24x.txt"]));
        assert_eq!(with("v"), None);
        assert_eq!(with("v %f %u"), None);
        assert_eq!(with("v %d"), None);
        assert_eq!(with("v \"%f\""), argv(&["v", "/a b/%f;$x.txt"]));
        // Text that another program would read as a script or an address.
        for exec in [
            "sh -c \"v %f\"",
            "sh -c v\\ %f",
            "sh -c 'x=%f'",
            "env F=%f v",
            "v dvd://%f",
        ] {
            assert_eq!(with(exec), None, "{exec}");
        }
        let relative = expand_exec_for_file("v %f", &ExecContext::default(), Path::new("-x"));
        assert_eq!(relative, None);
    }

    #[test]
    fn autostart_exec_lines_split_into_argv_without_a_shell() {
        assert_eq!(
            sanitize_exec_tokens("insync start --no-daemon"),
            ["insync", "start", "--no-daemon"]
        );
        assert_eq!(
            sanitize_exec_tokens("/usr/lib/DiscoverNotifier --check-delay 20 %U"),
            ["/usr/lib/DiscoverNotifier", "--check-delay", "20"]
        );
        assert_eq!(
            sanitize_exec_tokens(r#""/opt/My App/run" 'a b' c\ d"#),
            ["/opt/My App/run", "a b", "c d"]
        );
        assert_eq!(sanitize_exec_tokens("   "), Vec::<String>::new());
    }
}
