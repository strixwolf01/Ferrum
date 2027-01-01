// SPDX-License-Identifier: GPL-2.0-or-later

//! Bounded, deterministic Ferrum Native Shell command-line parser (`WP-15`, `D-03`, `D-04`).
//!
//! Grammar: `command [argument ...]`
//! Bounds: max 256-byte line, max 16 arguments, max 64 bytes per command/argument.
//! No expansion, variables, globbing, pipes, redirection, scripting, or aliases.

pub const MAX_LINE_BYTES: usize = 256;
pub const MAX_ARGS: usize = 16;
pub const MAX_ARG_BYTES: usize = 64;
pub const MAX_OUTPUT_BYTES: usize = 4096;

/// Explicit deterministic parse error classes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ParseError {
    LineTooLong,
    InvalidUtf8,
    ControlCharacter,
    UnterminatedQuote,
    InvalidEscape,
    MalformedTokenBoundary,
    TooManyArguments,
    ArgumentTooLong,
    UnsupportedSyntax,
}

impl ParseError {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::LineTooLong => "LINE_TOO_LONG",
            Self::InvalidUtf8 => "INVALID_UTF8",
            Self::ControlCharacter => "CONTROL_CHAR",
            Self::UnterminatedQuote => "UNTERMINATED_QUOTE",
            Self::InvalidEscape => "INVALID_ESCAPE",
            Self::MalformedTokenBoundary => "MALFORMED_TOKEN_BOUNDARY",
            Self::TooManyArguments => "TOO_MANY_ARGS",
            Self::ArgumentTooLong => "ARG_TOO_LONG",
            Self::UnsupportedSyntax => "UNSUPPORTED_SYNTAX",
        }
    }
}

/// Fixed-storage parsed command (`command` + up to 16 arguments, no heap allocation).
#[derive(Clone, Copy)]
pub struct ParsedCommand {
    cmd: [u8; MAX_ARG_BYTES],
    cmd_len: u8,
    args: [[u8; MAX_ARG_BYTES]; MAX_ARGS],
    arg_lens: [u8; MAX_ARGS],
    arg_count: u8,
}

impl ParsedCommand {
    pub const fn empty() -> Self {
        Self {
            cmd: [0u8; MAX_ARG_BYTES],
            cmd_len: 0,
            args: [[0u8; MAX_ARG_BYTES]; MAX_ARGS],
            arg_lens: [0u8; MAX_ARGS],
            arg_count: 0,
        }
    }

    pub fn command_bytes(&self) -> &[u8] {
        &self.cmd[..self.cmd_len as usize]
    }

    pub fn command_str(&self) -> &str {
        core::str::from_utf8(self.command_bytes()).unwrap_or("")
    }

    pub const fn arg_count(&self) -> usize {
        self.arg_count as usize
    }

    pub fn arg_bytes(&self, idx: usize) -> Option<&[u8]> {
        if idx < self.arg_count as usize {
            Some(&self.args[idx][..self.arg_lens[idx] as usize])
        } else {
            None
        }
    }

    pub fn arg_str(&self, idx: usize) -> Option<&str> {
        let bytes = self.arg_bytes(idx)?;
        core::str::from_utf8(bytes).ok()
    }
}

const fn is_ws(b: u8) -> bool {
    b == b' ' || b == b'\t'
}

const fn is_forbidden_operator(b: u8) -> bool {
    matches!(b, b'|' | b'>' | b'<' | b';' | b'&' | b'$' | b'`' | b'*')
}

fn push_byte(dst: &mut [u8; MAX_ARG_BYTES], len: &mut usize, b: u8) -> Result<(), ParseError> {
    if *len >= MAX_ARG_BYTES {
        return Err(ParseError::ArgumentTooLong);
    }
    dst[*len] = b;
    *len += 1;
    Ok(())
}

/// Parses one raw UTF-8 line (without trailing `\r`/`\n`) into `out`, returning
/// `Ok(true)` if a command was parsed or `Ok(false)` for an empty/whitespace line.
pub fn parse_command_line_into(line: &[u8], out: &mut ParsedCommand) -> Result<bool, ParseError> {
    if line.len() > MAX_LINE_BYTES {
        return Err(ParseError::LineTooLong);
    }
    if core::str::from_utf8(line).is_err() {
        return Err(ParseError::InvalidUtf8);
    }
    for &b in line {
        if (b < 0x20 && b != b'\t') || b == 0x7F {
            return Err(ParseError::ControlCharacter);
        }
    }

    *out = ParsedCommand::empty();
    let mut i = 0usize;
    let mut token_index = 0usize; // 0 = command name, 1..=MAX_ARGS = arguments

    while i < line.len() {
        while i < line.len() && is_ws(line[i]) {
            i += 1;
        }
        if i >= line.len() {
            break;
        }

        if token_index > MAX_ARGS {
            return Err(ParseError::TooManyArguments);
        }

        let (dst, len_slot) = if token_index == 0 {
            (&mut out.cmd, &mut out.cmd_len)
        } else {
            let a_idx = token_index - 1;
            (&mut out.args[a_idx], &mut out.arg_lens[a_idx])
        };
        let mut tlen = 0usize;

        match line[i] {
            b'"' => {
                i += 1;
                let mut closed = false;
                while i < line.len() {
                    let b = line[i];
                    if b == b'"' {
                        i += 1;
                        closed = true;
                        break;
                    } else if b == b'\\' {
                        i += 1;
                        if i >= line.len() {
                            return Err(ParseError::UnterminatedQuote);
                        }
                        let esc = line[i];
                        if esc == b'"' || esc == b'\\' {
                            push_byte(dst, &mut tlen, esc)?;
                            i += 1;
                        } else {
                            return Err(ParseError::InvalidEscape);
                        }
                    } else {
                        push_byte(dst, &mut tlen, b)?;
                        i += 1;
                    }
                }
                if !closed {
                    return Err(ParseError::UnterminatedQuote);
                }
                if i < line.len() && !is_ws(line[i]) {
                    return Err(ParseError::MalformedTokenBoundary);
                }
            }
            b'\'' => {
                i += 1;
                let mut closed = false;
                while i < line.len() {
                    let b = line[i];
                    if b == b'\'' {
                        i += 1;
                        closed = true;
                        break;
                    }
                    push_byte(dst, &mut tlen, b)?;
                    i += 1;
                }
                if !closed {
                    return Err(ParseError::UnterminatedQuote);
                }
                if i < line.len() && !is_ws(line[i]) {
                    return Err(ParseError::MalformedTokenBoundary);
                }
            }
            _ => {
                while i < line.len() && !is_ws(line[i]) {
                    let b = line[i];
                    if b == b'"' || b == b'\'' {
                        return Err(ParseError::MalformedTokenBoundary);
                    }
                    if is_forbidden_operator(b) {
                        return Err(ParseError::UnsupportedSyntax);
                    }
                    push_byte(dst, &mut tlen, b)?;
                    i += 1;
                }
            }
        }

        if token_index == 0 && tlen == 0 {
            return Err(ParseError::MalformedTokenBoundary);
        }
        *len_slot = tlen as u8;
        token_index += 1;
    }

    if token_index == 0 {
        Ok(false)
    } else {
        out.arg_count = (token_index - 1) as u8;
        Ok(true)
    }
}

/// Convenience wrapper returning `Ok(None)` on empty/whitespace lines.
pub fn parse_command_line(line: &[u8]) -> Result<Option<ParsedCommand>, ParseError> {
    let mut out = ParsedCommand::empty();
    if parse_command_line_into(line, &mut out)? {
        Ok(Some(out))
    } else {
        Ok(None)
    }
}
