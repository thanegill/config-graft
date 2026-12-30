//! The key paths `--merge-key` and `--keep` take, read a key at a time.
//!
//! A key that starts with `"` is a JSON string and names exactly what it holds, so it
//! can be empty or hold what would otherwise end a key; any other key is taken as
//! written. `render` shows a path the same way, so one a warning or `--diff` prints
//! reads back as itself; change the two together.
//!
//! An error here completes a sentence that starts with the argument.

use super::ManagedPath;
use crate::render::escape_debug;
use json_syntax::Parse;

/// The path at the start of `text`, its keys joined by `sep`, and what follows it:
/// nothing, or one of `ends` and the rest. The path is `None` when one of its keys is
/// empty and not quoted. `trim` drops the spaces around each key.
pub(super) fn split_path<'a>(
    text: &'a str,
    sep: &str,
    ends: &[&str],
    trim: bool,
) -> Result<(Option<ManagedPath>, &'a str), String> {
    let stops = [&[sep], ends].concat();
    let mut keys = Vec::new();
    let mut rest = text;
    loop {
        let (key, after) = split_key(rest, &stops, trim)?;
        keys.push(key);
        let Some(next) = after.strip_prefix(sep) else {
            return Ok((keys.into_iter().collect(), after));
        };
        rest = next;
    }
}

/// The key at the start of `text`, or `None` for an empty one that is not quoted, and
/// what follows it: nothing, or one of `stops` and the rest.
pub(super) fn split_key<'a>(
    text: &'a str,
    stops: &[&str],
    trim: bool,
) -> Result<(Option<String>, &'a str), String> {
    let trimmed = |text: &'a str| if trim { text.trim() } else { text };
    let to_stop = |text: &'a str| {
        let stop = text
            .char_indices()
            .map(|(at, _)| at)
            .find(|&at| stops.iter().any(|stop| text[at..].starts_with(stop)));
        text.split_at(stop.unwrap_or(text.len()))
    };
    let start = if trim { text.trim_start() } else { text };
    if !start.starts_with('"') {
        let (key, after) = to_stop(text);
        let key = trimmed(key);
        return Ok(((!key.is_empty()).then(|| key.to_string()), after));
    }
    let refused = |problem: &str| {
        format!(
            "has a key that starts with a double quote {problem}; a key in double quotes \
             is a JSON string, so one that itself starts with a quote is written \
             `\"\\\"a\"`"
        )
    };
    let Some(length) = quoted_length(start) else {
        return Err(refused("and is never closed"));
    };
    let (quoted, after) = start.split_at(length);
    let key = match json_syntax::String::parse_str(quoted) {
        Ok((key, _)) => key.to_string(),
        Err(error) => {
            let error = escape_debug(&error.to_string());
            return Err(refused(&format!("and is not valid JSON ({error})")));
        }
    };
    let (stray, after) = to_stop(after);
    if !trimmed(stray).is_empty() {
        return Err(refused("and goes on after the closing one"));
    }
    Ok((Some(key), after))
}

/// The length of the JSON string `text` starts with, its quotes included, or `None`
/// when it is never closed.
fn quoted_length(text: &str) -> Option<usize> {
    let mut escaped = false;
    text.char_indices().skip(1).find_map(|(at, c)| {
        let closes = c == '"' && !escaped;
        escaped = c == '\\' && !escaped;
        closes.then_some(at + 1)
    })
}

/// Where the `PATH` of a `--merge-key` spec ends: at its first `=` outside a quoted
/// key. `None` when it has none, so the spec is fields alone. Until that `=` is found
/// the spec may be fields, so a quote after a `,` opens a key here, as it does in
/// FIELD, though not in a `PATH`: a `PATH` key holding `,"` has to be quoted.
pub(super) fn scope_end(spec: &str, sep: &str) -> Result<Option<usize>, String> {
    let mut rest = spec;
    loop {
        let (_, after) = split_path(rest, sep, &["=", ","], true)?;
        if after.starts_with('=') {
            return Ok(Some(spec.len() - after.len()));
        }
        let Some(next) = after.strip_prefix(',') else {
            return Ok(None);
        };
        rest = next;
    }
}

/// How to write a key that cannot be written as it is.
pub(super) fn quoting_hint(sep: &str) -> String {
    format!(
        "a key that is empty or holds `{sep}` is written in double quotes (`\"\"`, `\"a{sep}b\"`)"
    )
}
