use std::{
    io::{self, Write},
    path::Path,
    process::{Command, Stdio},
};

use std::os::unix::ffi::OsStrExt;

pub(super) fn include_candidate(
    original: &[u8],
    output: &Path,
    normalized_output: &Path,
) -> io::Result<Option<Vec<u8>>> {
    let path = output.as_os_str().as_bytes();
    let normalized_path = normalized_output.as_os_str().as_bytes();
    if has_direct_dofile(original, path, normalized_path)? {
        return Ok(None);
    }

    let mut result = Vec::with_capacity(original.len() + normalized_path.len() + 12);
    result.extend_from_slice(original);
    if !result.is_empty() && !result.ends_with(b"\n") {
        result.push(b'\n');
    }
    result.extend_from_slice(b"dofile(\"");
    for &byte in normalized_path {
        match byte {
            b'"' => result.extend_from_slice(b"\\\""),
            b'\\' => result.extend_from_slice(b"\\\\"),
            0x20..=0x7e => result.push(byte),
            _ => {
                result.push(b'\\');
                result.extend_from_slice(format!("{byte:03}").as_bytes());
            }
        }
    }
    result.extend_from_slice(b"\")\n");
    Ok(Some(result))
}

pub(super) fn check_lua(contents: &[u8]) -> io::Result<()> {
    let text = text_source(contents)?;
    let mut child = Command::new("luac")
        .args(["-p", "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|error| {
            if error.kind() == io::ErrorKind::NotFound {
                io::Error::new(error.kind(), "luac is needed to validate Lua syntax")
            } else {
                error
            }
        })?;

    let Some(mut stdin) = child.stdin.take() else {
        let _ = child.wait();
        return Err(io::Error::other("failed to open luac stdin"));
    };
    let write_result = stdin.write_all(text);
    drop(stdin);
    let output = child.wait_with_output()?;
    if !output.status.success() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "luac syntax check failed; inspect the Lua source and retry",
        ));
    }
    write_result?;
    Ok(())
}

fn text_source(contents: &[u8]) -> io::Result<&[u8]> {
    let mut text = contents.strip_prefix(b"\xef\xbb\xbf").unwrap_or(contents);
    if text.starts_with(b"#!") {
        let end = text
            .iter()
            .position(|byte| *byte == b'\n' || *byte == b'\r')
            .unwrap_or(text.len());
        text = text[end..]
            .strip_prefix(b"\r\n")
            .or_else(|| text[end..].strip_prefix(b"\n"))
            .or_else(|| text[end..].strip_prefix(b"\r"))
            .unwrap_or(&text[end..]);
    }
    if text.starts_with(b"\x1bLua") {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "binary Lua chunks are not supported; provide text Lua source",
        ));
    }
    Ok(text)
}

fn has_direct_dofile(source: &[u8], path: &[u8], normalized_path: &[u8]) -> io::Result<bool> {
    let tokens = tokens(text_source(source)?);
    let mut depth = 0usize;
    let mut delimiters = 0usize;
    let mut found = false;
    // This only scopes common Lua blocks; check_lua is the syntax authority, not this scanner.
    for (index, token) in tokens.iter().enumerate() {
        match &token.kind {
            Kind::Identifier(b"function" | b"if" | b"do" | b"repeat") => depth += 1,
            Kind::Identifier(b"end" | b"until") => depth = depth.saturating_sub(1),
            Kind::Punctuation(b'(' | b'[' | b'{') => delimiters += 1,
            Kind::Punctuation(b')' | b']' | b'}') => delimiters = delimiters.saturating_sub(1),
            _ => {}
        }
        if token.kind != Kind::Identifier(b"dofile")
            || index
                .checked_sub(1)
                .and_then(|previous| tokens.get(previous))
                .is_some_and(|previous| matches!(&previous.kind, Kind::Punctuation(b'.' | b':')))
            || !matches!(
                tokens.get(index + 1).map(|token| &token.kind),
                Some(Kind::Punctuation(b'('))
            )
            || !matches!(
                tokens.get(index + 2).map(|token| &token.kind),
                Some(Kind::String(Some(value))) if value == path || value == normalized_path
            )
            || !matches!(
                tokens.get(index + 3).map(|token| &token.kind),
                Some(Kind::Punctuation(b')'))
            )
        {
            continue;
        }

        let standalone = token.statement_start
            && tokens
                .get(index + 4)
                .is_none_or(|next| next.statement_start || next.kind == Kind::Punctuation(b';'));
        if depth != 0 || delimiters != 0 || !standalone {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "matching dofile call is ambiguous; register the output manually at top level",
            ));
        }
        found = true;
    }
    Ok(found)
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Kind {
    Identifier(&'static [u8]),
    Other,
    Punctuation(u8),
    String(Option<Vec<u8>>),
}

struct Token {
    kind: Kind,
    statement_start: bool,
}

fn tokens(source: &[u8]) -> Vec<Token> {
    let mut output = Vec::new();
    let mut index = 0;
    let mut line_start = true;
    while index < source.len() {
        let byte = source[index];
        if byte.is_ascii_whitespace() {
            line_start |= byte == b'\n' || byte == b'\r';
            index += 1;
            continue;
        }
        if source[index..].starts_with(b"--") {
            let comment_start = index;
            index += 2;
            if source.get(index) == Some(&b'[')
                && let Some((equals, end)) = long_bracket_open(source, index)
            {
                let had_line_start = line_start;
                index = skip_long(source, end, equals);
                let contained_newline = source[comment_start..index]
                    .iter()
                    .any(|byte| matches!(byte, b'\n' | b'\r'));
                line_start = had_line_start || contained_newline;
                continue;
            }
            while index < source.len() && !matches!(source[index], b'\n' | b'\r') {
                index += 1;
            }
            continue;
        }

        let start = index;
        let kind = if byte == b'\'' || byte == b'"' {
            let (decoded, end) = short_string(source, index);
            index = end;
            Kind::String(decoded)
        } else if byte == b'[' {
            if let Some((equals, end)) = long_bracket_open(source, index) {
                let had_line_start = line_start;
                let close = skip_long(source, end, equals);
                let contained_newline = source[index..close]
                    .iter()
                    .any(|byte| matches!(byte, b'\n' | b'\r'));
                index = close;
                output.push(Token {
                    kind: Kind::Other,
                    statement_start: had_line_start || contained_newline,
                });
                line_start = false;
                continue;
            }
            index += 1;
            Kind::Punctuation(b'[')
        } else if byte.is_ascii_alphabetic() || byte == b'_' {
            index += 1;
            while source
                .get(index)
                .is_some_and(|value| value.is_ascii_alphanumeric() || *value == b'_')
            {
                index += 1;
            }
            Kind::Identifier(match &source[start..index] {
                b"dofile" => b"dofile",
                b"function" => b"function",
                b"if" => b"if",
                b"do" => b"do",
                b"repeat" => b"repeat",
                b"end" => b"end",
                b"until" => b"until",
                b"while" => b"while",
                b"and" => b"and",
                b"or" => b"or",
                b"not" => b"not",
                b"in" => b"in",
                b"return" => b"return",
                _ => b"",
            })
        } else {
            index += 1;
            match byte {
                b'(' | b')' | b']' | b'{' | b'}' | b';' | b'.' | b':' | b'=' | b',' | b'+'
                | b'-' | b'*' | b'/' | b'^' | b'%' | b'<' | b'>' | b'~' | b'&' | b'|' | b'#' => {
                    Kind::Punctuation(byte)
                }
                _ => Kind::Other,
            }
        };
        output.push(Token {
            kind,
            statement_start: output.last().is_some_and(|previous: &Token| {
                previous.kind == Kind::Punctuation(b';')
                    || (line_start
                        && !matches!(
                            previous.kind,
                            Kind::Identifier(
                                b"and" | b"or" | b"not" | b"in" | b"return" | b"while" | b"until"
                            ) | Kind::Punctuation(
                                b'.' | b':'
                                    | b'='
                                    | b'('
                                    | b','
                                    | b'+'
                                    | b'-'
                                    | b'*'
                                    | b'/'
                                    | b'^'
                                    | b'%'
                                    | b'<'
                                    | b'>'
                                    | b'~'
                                    | b'&'
                                    | b'|'
                                    | b'#'
                            )
                        ))
            }) || (line_start && output.is_empty()),
        });
        line_start = false;
    }
    output
}

fn short_string(source: &[u8], start: usize) -> (Option<Vec<u8>>, usize) {
    let quote = source[start];
    let mut value = Vec::new();
    let mut index = start + 1;
    while index < source.len() {
        match source[index] {
            byte if byte == quote => return (Some(value), index + 1),
            b'\n' | b'\r' => return (None, index + 1),
            b'\\' => {
                index += 1;
                let Some(&escaped) = source.get(index) else {
                    return (None, index);
                };
                match escaped {
                    b'a' => value.push(7),
                    b'b' => value.push(8),
                    b'f' => value.push(12),
                    b'n' => value.push(b'\n'),
                    b'r' => value.push(b'\r'),
                    b't' => value.push(b'\t'),
                    b'v' => value.push(11),
                    b'\\' | b'"' | b'\'' => value.push(escaped),
                    b'x' => {
                        let digits = source.get(index + 1..index + 3);
                        if let Some(digits) =
                            digits.filter(|digits| digits.iter().all(u8::is_ascii_hexdigit))
                        {
                            value.push((hex_digit(digits[0]) << 4) | hex_digit(digits[1]));
                            index += 3;
                            continue;
                        }
                        return (None, skip_escaped_string(source, index + 1, quote));
                    }
                    b'u' => {
                        return (None, skip_escaped_string(source, index + 1, quote));
                    }
                    b'z' => {
                        index += 1;
                        while source.get(index).is_some_and(u8::is_ascii_whitespace) {
                            index += 1;
                        }
                        continue;
                    }
                    b'0'..=b'9' => {
                        let mut number = 0u16;
                        for _ in 0..3 {
                            if let Some(digit @ b'0'..=b'9') = source.get(index) {
                                number = number * 10 + u16::from(*digit - b'0');
                                index += 1;
                            } else {
                                break;
                            }
                        }
                        if number > 255 {
                            return (None, index);
                        }
                        value.push(number as u8);
                        continue;
                    }
                    b'\n' => value.push(b'\n'),
                    b'\r' => {
                        value.push(b'\n');
                        if source.get(index + 1) == Some(&b'\n') {
                            index += 1;
                        }
                    }
                    _ => {
                        return (None, skip_escaped_string(source, index + 1, quote));
                    }
                }
                index += 1;
            }
            byte => {
                value.push(byte);
                index += 1;
            }
        }
    }
    (None, index)
}

fn skip_escaped_string(source: &[u8], mut index: usize, quote: u8) -> usize {
    while index < source.len() {
        match source[index] {
            byte if byte == quote => return index + 1,
            b'\\' if index + 1 < source.len() => index += 2,
            _ => index += 1,
        }
    }
    source.len()
}

fn hex_digit(byte: u8) -> u8 {
    match byte {
        b'0'..=b'9' => byte - b'0',
        b'a'..=b'f' => byte - b'a' + 10,
        b'A'..=b'F' => byte - b'A' + 10,
        _ => 0,
    }
}

fn long_bracket_open(source: &[u8], start: usize) -> Option<(usize, usize)> {
    let mut index = start + 1;
    while source.get(index) == Some(&b'=') {
        index += 1;
    }
    (source.get(index) == Some(&b'[')).then_some((index - start - 1, index + 1))
}

fn skip_long(source: &[u8], mut index: usize, equals: usize) -> usize {
    while index < source.len() {
        if source[index] == b']'
            && source
                .get(index + 1..index + 1 + equals)
                .is_some_and(|bytes| bytes.iter().all(|byte| *byte == b'='))
            && source.get(index + 1 + equals) == Some(&b']')
        {
            return index + equals + 2;
        }
        index += 1;
    }
    source.len()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::ffi::OsStringExt;
    use std::path::PathBuf;

    #[test]
    fn renders_and_matches_quoted_and_non_utf8_paths() {
        let path = PathBuf::from(std::ffi::OsString::from_vec(b"/tmp/a'\"\\\xff".to_vec()));
        let candidate = include_candidate(b"return 1\n", &path, &path)
            .unwrap()
            .unwrap();
        assert!(candidate.ends_with(b"dofile(\"/tmp/a'\\\"\\\\\\255\")\n"));
        assert!(
            include_candidate(&candidate, &path, &path)
                .unwrap()
                .is_none()
        );
        assert!(
            include_candidate(b"dofile('/tmp/a'..'')\n", &path, &path)
                .unwrap()
                .is_some()
        );
        assert!(
            include_candidate(b"dofile('/tmp/a\\'\"\\\\\\255')\n", &path, &path)
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn ignores_comments_strings_methods_and_extra_arguments() {
        let path = Path::new("/tmp/config.lua");
        for source in [
            b"-- dofile('/tmp/config.lua')\n".as_slice(),
            b"local x = \"dofile('/tmp/config.lua')\"\n",
            b"object:dofile('/tmp/config.lua')\n",
            b"dofile('/tmp/config.lua', true)\n",
            b"--[[ dofile('/tmp/config.lua') ]]",
            b"local x = [=[dofile('/tmp/config.lua')]=]",
            b"local x = [[\n dofile('/tmp/config.lua')\n]]\n",
            b"local x = \"dofile(\\x27/tmp/config.lua\\x27)\"\n",
            b"local x = \"dofile(\\z \n /tmp/config.lua)\"\n",
            b"object.\ndofile('/tmp/config.lua')\n",
        ] {
            if luac_available() {
                check_lua(source).unwrap();
            }
            assert!(include_candidate(source, path, path).unwrap().is_some());
        }
    }

    #[test]
    fn recognizes_simple_single_and_double_quoted_lines() {
        let path = Path::new("/tmp/config.lua");
        assert!(
            include_candidate(b"  dofile('/tmp/config.lua')\r\n", path, path)
                .unwrap()
                .is_none()
        );
        assert!(
            include_candidate(b"\tdofile(\"/tmp/config.lua\")\n", path, path)
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn matches_both_output_spellings_and_renders_normalized_path() {
        let alias = Path::new("/tmp/output-link.lua");
        let normalized = Path::new("/real/output.lua");
        let source = b"dofile('/tmp/output-link.lua')\ndofile('/real/output.lua')\n";
        assert!(
            include_candidate(source, alias, normalized)
                .unwrap()
                .is_none()
        );
        let candidate = include_candidate(b"", alias, normalized).unwrap().unwrap();
        assert!(candidate.ends_with(b"dofile(\"/real/output.lua\")\n"));
    }

    #[test]
    fn rejects_ambiguous_or_nested_matching_calls() {
        let path = Path::new("/tmp/config.lua");
        for source in [
            b"local unused = false and\ndofile('/tmp/config.lua')\n".as_slice(),
            b"local unused = false and {\n dofile('/tmp/config.lua')\n}\n",
            b"local unused = false and (\n false or\n dofile('/tmp/config.lua')\n)\n",
            b"while\n dofile('/tmp/config.lua')\n do break end\n",
            b"repeat until\n dofile('/tmp/config.lua')\n",
            b"local x =\ndofile('/tmp/config.lua')\n",
            b"local value = dofile('/tmp/config.lua')\n",
            b"function configure()\n dofile('/tmp/config.lua')\nend\n",
            b"if ready then dofile('/tmp/config.lua') end\n",
            b"repeat dofile('/tmp/config.lua') until done\n",
        ] {
            if luac_available() {
                check_lua(source).unwrap();
            }
            let error = include_candidate(source, path, path).unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
            assert!(error.to_string().contains("register the output manually"));
        }
    }

    #[test]
    fn handles_text_headers_and_rejects_binary_chunks() {
        let path = Path::new("/tmp/config.lua");
        for source in [
            b"\xef\xbb\xbf dofile('/tmp/config.lua')\n".as_slice(),
            b"#!/usr/bin/lua\ndofile('/tmp/config.lua')\n",
            b"\xef\xbb\xbf#!/usr/bin/lua\ndofile('/tmp/config.lua')\n",
        ] {
            assert!(include_candidate(source, path, path).unwrap().is_none());
            if luac_available() {
                check_lua(source).unwrap();
            }
        }
        for chunk in [
            b"\x1bLua".to_vec(),
            b"\xef\xbb\xbf\x1bLua".to_vec(),
            b"#!/usr/bin/lua\n\x1bLua".to_vec(),
            b"\xef\xbb\xbf#!/usr/bin/lua\n\x1bLua".to_vec(),
        ] {
            assert_eq!(
                check_lua(&chunk).unwrap_err().kind(),
                io::ErrorKind::InvalidInput
            );
        }
    }

    #[test]
    fn large_invalid_source_returns_generic_diagnostic() {
        if !luac_available() {
            return;
        }
        let mut source = b"-- ".to_vec();
        source.extend(std::iter::repeat_n(b'x', 1024 * 1024));
        source.extend_from_slice(b"\nlocal value = ) -- private marker\n");
        let error = check_lua(&source).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert!(!error.to_string().contains("private marker"));
    }

    #[test]
    fn candidate_is_valid_when_luac_is_available() {
        if !luac_available() {
            return;
        }
        let candidate =
            include_candidate(b"local value = 1", Path::new("/tmp/x"), Path::new("/tmp/x"))
                .unwrap();
        assert!(check_lua(candidate.as_deref().unwrap()).is_ok());
    }

    fn luac_available() -> bool {
        Command::new("luac").arg("-v").output().is_ok()
    }
}
