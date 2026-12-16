//! Splitting the launch arguments, as the user typed them, into an argument vector
//! (desktop.md § Launcher, [ADR 0018]).
//!
//! Nothing runs through a shell: the vector goes to the program as it is. Both rule sets are pure
//! functions compiled on every platform, so the tests of the Windows rules run on Linux too.
//! [`split_native`] picks the one of the platform the app runs on.
//!
//! - **Windows** ([`split_windows`]): the rules of the Microsoft C runtime (Visual C++ 2008 and
//!   later), with which most Windows programs read their command line, and which
//!   `CommandLineToArgvW` shares except for one case (below):
//!   - spaces and tabs separate arguments, except inside double quotes;
//!   - a `"` starts or ends a quoted part, and a quoted part can sit in the middle of an argument
//!     (`a"b c"d` is `ab cd`); `""` makes an empty argument;
//!   - inside a quoted part, `""` is one literal `"` and the quoted part goes on (this is where
//!     `CommandLineToArgvW` differs: it ends the quoted part);
//!   - `2n` backslashes before a `"` are `n` backslashes, and the `"` quotes; `2n + 1` backslashes
//!     before a `"` are `n` backslashes and a literal `"`; backslashes anywhere else are literal,
//!     so `C:\Games\` stays as it is;
//!   - a quote that is never closed ends at the end of the text, as Windows does.
//!
//!   The standard library quotes each argument again when it builds the command line, so the
//!   program gets the same vector.
//! - **Linux** ([`split_posix`]): the word rules of a POSIX shell, without any expansion:
//!   - spaces, tabs and newlines separate words;
//!   - `'…'` keeps everything literal; an unclosed `'` is an error;
//!   - `"…"` keeps everything literal except a backslash before `$`, `` ` ``, `"`, `\` or a
//!     newline; an unclosed `"` is an error;
//!   - outside quotes, a backslash makes the next character literal; a backslash at the end is an
//!     error; a backslash before a newline joins the lines;
//!   - `$VAR`, `~`, `*`, `;`, `|`, `&`, `<`, `>`, `(`, `)`, `#` and backticks are ordinary
//!     characters: no variable, glob, comment, redirection or command runs, because no shell
//!     runs.
//!
//! [ADR 0018]: ../../../../docs/decisions/0018-launch-confirmations.md

use std::fmt;

/// Why a text cannot be split with the POSIX rules. The Windows rules accept every text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SplitError {
    /// A `'` is never closed.
    UnclosedSingleQuote,
    /// A `"` is never closed.
    UnclosedDoubleQuote,
    /// The text ends with a backslash that escapes nothing.
    TrailingBackslash,
}

impl fmt::Display for SplitError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::UnclosedSingleQuote => "The arguments have a ' that is never closed",
            Self::UnclosedDoubleQuote => "The arguments have a \" that is never closed",
            Self::TrailingBackslash => "The arguments end with a \\ that escapes nothing",
        })
    }
}

impl std::error::Error for SplitError {}

/// The arguments with the rules of the platform the app runs on.
///
/// # Errors
///
/// On Linux, a [`SplitError`] for an unclosed quote or a trailing backslash.
pub fn split_native(text: &str) -> Result<Vec<String>, SplitError> {
    if cfg!(windows) {
        Ok(split_windows(text))
    } else {
        split_posix(text)
    }
}

const fn is_windows_blank(c: char) -> bool {
    matches!(c, ' ' | '\t')
}

/// The arguments with the Windows C runtime rules: see the module documentation.
#[must_use]
pub fn split_windows(text: &str) -> Vec<String> {
    let chars: Vec<char> = text.chars().collect();
    let mut args = Vec::new();
    let mut i = 0;
    loop {
        while chars.get(i).copied().is_some_and(is_windows_blank) {
            i += 1;
        }
        if i >= chars.len() {
            return args;
        }
        let mut arg = String::new();
        let mut quoted = false;
        while let Some(&c) = chars.get(i) {
            match c {
                '\\' => {
                    let start = i;
                    while chars.get(i) == Some(&'\\') {
                        i += 1;
                    }
                    let count = i - start;
                    if chars.get(i) == Some(&'"') {
                        arg.extend(std::iter::repeat_n('\\', count / 2));
                        if count % 2 == 1 {
                            arg.push('"');
                            i += 1;
                        }
                        // With an even count the `"` is read next, as a quote.
                    } else {
                        arg.extend(std::iter::repeat_n('\\', count));
                    }
                }
                '"' if quoted && chars.get(i + 1) == Some(&'"') => {
                    arg.push('"');
                    i += 2;
                }
                '"' => {
                    quoted = !quoted;
                    i += 1;
                }
                c if is_windows_blank(c) && !quoted => break,
                c => {
                    arg.push(c);
                    i += 1;
                }
            }
        }
        args.push(arg);
    }
}

const fn is_posix_blank(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\n')
}

/// The arguments with the POSIX shell word rules, without expansion: see the module
/// documentation.
///
/// # Errors
///
/// A [`SplitError`] for an unclosed quote or a trailing backslash.
pub fn split_posix(text: &str) -> Result<Vec<String>, SplitError> {
    let mut args = Vec::new();
    let mut chars = text.chars().peekable();
    let mut word = String::new();
    // A word exists once anything other than a line continuation was read: `''` is an empty
    // argument, while `\` + newline alone is nothing.
    let mut in_word = false;
    while let Some(c) = chars.next() {
        match c {
            c if is_posix_blank(c) => {
                if in_word {
                    args.push(std::mem::take(&mut word));
                    in_word = false;
                }
            }
            '\\' => match chars.next() {
                None => return Err(SplitError::TrailingBackslash),
                Some('\n') => {}
                Some(next) => {
                    word.push(next);
                    in_word = true;
                }
            },
            '\'' => {
                in_word = true;
                loop {
                    match chars.next() {
                        None => return Err(SplitError::UnclosedSingleQuote),
                        Some('\'') => break,
                        Some(c) => word.push(c),
                    }
                }
            }
            '"' => {
                in_word = true;
                loop {
                    match chars.next() {
                        None => return Err(SplitError::UnclosedDoubleQuote),
                        Some('"') => break,
                        Some('\\') => match chars.peek() {
                            Some('\n') => {
                                chars.next();
                            }
                            Some(&next @ ('$' | '`' | '"' | '\\')) => {
                                word.push(next);
                                chars.next();
                            }
                            // Any other character (or the end, which the next turn reports)
                            // keeps the backslash.
                            _ => word.push('\\'),
                        },
                        Some(c) => word.push(c),
                    }
                }
            }
            c => {
                word.push(c);
                in_word = true;
            }
        }
    }
    if in_word {
        args.push(word);
    }
    Ok(args)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(args: &[&str]) -> Vec<String> {
        args.iter().map(|&a| a.to_owned()).collect()
    }

    #[test]
    fn windows_rules() {
        let cases: &[(&str, &[&str])] = &[
            ("", &[]),
            ("   \t ", &[]),
            ("a", &["a"]),
            ("  a   b\tc  ", &["a", "b", "c"]),
            (r#""a b" c"#, &["a b", "c"]),
            (r#"a"b c"d"#, &["ab cd"]),
            (r#""""#, &[""]),
            (r#"a "" b"#, &["a", "", "b"]),
            // Inside quotes, `""` is a literal quote and the quoted part goes on.
            (r#""a""b c""#, &[r#"a"b c"#]),
            (r#""""""#, &[r#"""#]),
            // Backslashes before a quote.
            (r#"\"a\""#, &[r#""a""#]),
            (r#"\\"a b""#, &[r"\a b"]),
            (r#"\\\"a"#, &[r#"\"a"#]),
            (r#"\\\\"a b""#, &[r"\\a b"]),
            (r#""C:\Games\""#, &[r#"C:\Games""#]),
            (r#""C:\Games\\""#, &[r"C:\Games\"]),
            // Backslashes anywhere else are literal.
            (r"C:\Games\x.exe", &[r"C:\Games\x.exe"]),
            (r"a\\b", &[r"a\\b"]),
            (r"trailing\", &[r"trailing\"]),
            // An unclosed quote ends at the end.
            (r#""a b"#, &["a b"]),
            (r#"a "b  "#, &["a", "b  "]),
            // Shell characters are literal.
            (
                "a;b|c&d $HOME %PATH% `x` > y",
                &["a;b|c&d", "$HOME", "%PATH%", "`x`", ">", "y"],
            ),
            // Only space and tab separate.
            ("a\u{a0}b", &["a\u{a0}b"]),
            (
                "-window \"My Game\" --res=1920x1080",
                &["-window", "My Game", "--res=1920x1080"],
            ),
        ];
        for (text, expected) in cases {
            assert_eq!(split_windows(text), v(expected), "{text:?}");
        }
    }

    #[test]
    fn posix_rules() {
        let cases: &[(&str, &[&str])] = &[
            ("", &[]),
            (" \t\n ", &[]),
            ("a", &["a"]),
            ("  a   b\tc\nd  ", &["a", "b", "c", "d"]),
            ("'a b' c", &["a b", "c"]),
            ("\"a b\" c", &["a b", "c"]),
            ("a'b c'd", &["ab cd"]),
            ("''", &[""]),
            ("a '' b \"\"", &["a", "", "b", ""]),
            // Single quotes keep everything.
            (r"'a\b \' ", &[r"a\b \"]),
            ("'$HOME \"x\"'", &["$HOME \"x\""]),
            // Double quotes: a backslash escapes only $ ` " \ and newline.
            (r#""a\"b""#, &[r#"a"b"#]),
            (r#""a\\b""#, &[r"a\b"]),
            (r#""a\$b""#, &["a$b"]),
            (r#""a\nb""#, &[r"a\nb"]),
            (r#""a\'b""#, &[r"a\'b"]),
            ("\"a\\\nb\"", &["ab"]),
            // Outside quotes, a backslash escapes any character.
            (r"a\ b", &["a b"]),
            (r"a\\b", &[r"a\b"]),
            (r"\'a\'", &["'a'"]),
            ("a\\\nb", &["ab"]),
            ("a \\\n b", &["a", "b"]),
            // No expansion, no operators, no comments.
            (
                "$HOME ~ *.exe ; rm -rf / | x && y > z # c",
                &[
                    "$HOME", "~", "*.exe", ";", "rm", "-rf", "/", "|", "x", "&&", "y", ">", "z",
                    "#", "c",
                ],
            ),
            ("$(touch x) `touch y`", &["$(touch", "x)", "`touch", "y`"]),
            ("--name=\"My Game\" -w", &["--name=My Game", "-w"]),
            ("é ü 日本", &["é", "ü", "日本"]),
        ];
        for (text, expected) in cases {
            assert_eq!(split_posix(text), Ok(v(expected)), "{text:?}");
        }
    }

    #[test]
    fn posix_refuses_unclosed_quotes_and_a_trailing_backslash() {
        let cases = [
            ("'a", SplitError::UnclosedSingleQuote),
            ("a 'b c", SplitError::UnclosedSingleQuote),
            ("\"a", SplitError::UnclosedDoubleQuote),
            ("\"a\\\"", SplitError::UnclosedDoubleQuote),
            ("\"a\\", SplitError::UnclosedDoubleQuote),
            ("'", SplitError::UnclosedSingleQuote),
            ("\"", SplitError::UnclosedDoubleQuote),
            ("a\\", SplitError::TrailingBackslash),
            ("\\", SplitError::TrailingBackslash),
        ];
        for (text, error) in cases {
            assert_eq!(split_posix(text), Err(error), "{text:?}");
        }
    }

    #[test]
    fn hostile_and_large_input_does_not_panic() {
        let long = "\"".repeat(10_000) + &"\\".repeat(10_000) + &" a".repeat(10_000);
        let _ = split_windows(&long);
        let _ = split_posix(&long);
        assert_eq!(split_windows(&"a ".repeat(5000)).len(), 5000);
        assert_eq!(split_posix(&"a ".repeat(5000)).map(|a| a.len()), Ok(5000));
        // NUL and control characters are refused before splitting (the config checks); here they
        // are kept as they are, never interpreted.
        assert_eq!(split_posix("a\u{0}b"), Ok(v(&["a\u{0}b"])));
        assert_eq!(split_windows("a\u{0}b"), v(&["a\u{0}b"]));
        // The Windows rules accept any text.
        for text in [r#"\""#, r#"\\""#, r#"""""#, r#"" "\ "#, r"\\\\"] {
            let _ = split_windows(text);
        }
    }

    #[test]
    fn native_uses_the_platform_rules() {
        let text = r"a\ b";
        if cfg!(windows) {
            assert_eq!(split_native(text), Ok(v(&[r"a\", "b"])));
        } else {
            assert_eq!(split_native(text), Ok(v(&["a b"])));
        }
    }
}
