//! Issue #1283: contract documentation generation (first slice).
//!
//! Describes contract functions as plain data and renders Markdown into any
//! `core::fmt::Write` sink (a fixed buffer via [`BufWriter`], or a `String`
//! in tests):
//!
//! - **Doc generation / API documentation**: [`write_function_doc`] renders one
//!   [`FunctionDoc`] (summary, parameters, return value, errors) and
//!   [`write_api_doc`] renders a whole list under a heading.
//! - **Examples generation**: when a [`FunctionDoc`] has an `example`, it is
//!   rendered as a fenced code block.
//! - **Markdown support**: [`write_escaped`] escapes Markdown-significant
//!   characters in free text.
//!
//! It is a standalone helper and is not yet wired into any contract entry
//! point; the documentation data is supplied by the caller.
#![allow(dead_code)]

use core::fmt::{self, Write};

/// One documented parameter.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ParamDoc {
    /// Parameter name.
    pub name: &'static str,
    /// Type as written in the signature.
    pub ty: &'static str,
    /// What the parameter means.
    pub description: &'static str,
}

/// One documented contract function.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FunctionDoc {
    /// Function name.
    pub name: &'static str,
    /// One-line summary.
    pub summary: &'static str,
    /// Parameters in call order.
    pub params: &'static [ParamDoc],
    /// Return type and meaning, if the function returns anything.
    pub returns: Option<&'static str>,
    /// Error names the function can raise.
    pub errors: &'static [&'static str],
    /// Example invocation, rendered in a code block.
    pub example: Option<&'static str>,
}

/// Writes `text` with Markdown-significant characters backslash-escaped.
pub fn write_escaped<W: Write>(out: &mut W, text: &str) -> fmt::Result {
    for ch in text.chars() {
        if matches!(ch, '\\' | '`' | '*' | '_' | '[' | ']' | '<' | '>' | '|') {
            out.write_char('\\')?;
        }
        out.write_char(ch)?;
    }
    Ok(())
}

/// Renders `doc` as a level-3 Markdown section.
pub fn write_function_doc<W: Write>(out: &mut W, doc: &FunctionDoc) -> fmt::Result {
    write!(out, "### `{}`\n\n", doc.name)?;
    write_escaped(out, doc.summary)?;
    out.write_str("\n\n")?;
    if !doc.params.is_empty() {
        out.write_str("| Parameter | Type | Description |\n|---|---|---|\n")?;
        for p in doc.params {
            write!(out, "| `{}` | `{}` | ", p.name, p.ty)?;
            write_escaped(out, p.description)?;
            out.write_str(" |\n")?;
        }
        out.write_char('\n')?;
    }
    if let Some(returns) = doc.returns {
        out.write_str("**Returns:** ")?;
        write_escaped(out, returns)?;
        out.write_str("\n\n")?;
    }
    if !doc.errors.is_empty() {
        out.write_str("**Errors:** ")?;
        for (i, e) in doc.errors.iter().enumerate() {
            if i > 0 {
                out.write_str(", ")?;
            }
            write!(out, "`{e}`")?;
        }
        out.write_str("\n\n")?;
    }
    if let Some(example) = doc.example {
        write!(out, "```rust\n{example}\n```\n\n")?;
    }
    Ok(())
}

/// Renders a titled API reference for `docs`.
pub fn write_api_doc<W: Write>(out: &mut W, title: &str, docs: &[FunctionDoc]) -> fmt::Result {
    out.write_str("# ")?;
    write_escaped(out, title)?;
    out.write_str("\n\n")?;
    for doc in docs {
        write_function_doc(out, doc)?;
    }
    Ok(())
}

/// A `core::fmt::Write` sink over a fixed byte buffer. Writes past the end
/// fail with `fmt::Error` and leave the already written prefix intact.
pub struct BufWriter<'a> {
    buf: &'a mut [u8],
    len: usize,
}

impl<'a> BufWriter<'a> {
    /// Wraps `buf`.
    pub fn new(buf: &'a mut [u8]) -> Self {
        Self { buf, len: 0 }
    }

    /// Bytes written so far.
    pub fn as_bytes(&self) -> &[u8] {
        &self.buf[..self.len]
    }

    /// Bytes written so far as text. Always valid UTF-8, since only `&str` is written.
    pub fn as_str(&self) -> &str {
        core::str::from_utf8(self.as_bytes()).unwrap_or("")
    }
}

impl Write for BufWriter<'_> {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        let bytes = s.as_bytes();
        if bytes.len() > self.buf.len() - self.len {
            return Err(fmt::Error);
        }
        self.buf[self.len..self.len + bytes.len()].copy_from_slice(bytes);
        self.len += bytes.len();
        Ok(())
    }
}
