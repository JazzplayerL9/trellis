//! Desktop Entry `Exec=` parsing: tokenizing and field-code expansion, shared by every launcher.
//!
//! The `Super+R` launcher in `trellis-shell` and session autostart in `trellis-comp --session`
//! both start programs named by `.desktop` files, so both must turn an `Exec=` value into an
//! argv vector the same way. This module is that one implementation (it used to live in
//! `trellis-shell`'s launcher). It follows the [Desktop Entry Specification, "The Exec key"]:
//! quoting with `"`/`'`, backslash escapes, and the `%f %F %u %U %i %c %k %%` field codes, for
//! a launch **without** files or URLs. The result is only ever passed straight to `exec`;
//! no shell is involved, so shell metacharacters are plain text.
//!
//! [Desktop Entry Specification, "The Exec key"]: https://specifications.freedesktop.org/desktop-entry-spec/latest/exec-variables.html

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
        expand_token(&token, quoted, ctx, &mut out);
    }
    out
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

fn expand_token(token: &str, quoted: bool, ctx: &ExecContext, out: &mut Vec<String>) {
    if token == "%i" {
        if let Some(icon) = &ctx.icon {
            out.push("--icon".to_owned());
            out.push(icon.clone());
        }
        return;
    }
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
            // File/URL codes: we never pass files, so the whole argument is meaningless.
            Some('f' | 'F' | 'u' | 'U' | 'd' | 'D' | 'n' | 'N') => return,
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
        return;
    }
    out.push(result);
}

#[cfg(test)]
mod tests {
    use super::*;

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
