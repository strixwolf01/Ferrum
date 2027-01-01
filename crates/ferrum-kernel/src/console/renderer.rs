// SPDX-License-Identifier: GPL-2.0-or-later

//! Bounded GOP monospace text renderer (`WP-15`, `D-15`, `FNC-V-01`, `FNC-V-04`, `FNC-V-07`).
//!
//! No Unicode shaping, no ANSI escape parsing, no font loading, no heap allocation,
//! and strictly forbidden in Hard IRQ, NMI, or Fatal contexts.

use crate::sync;

use super::ConsoleError;
use super::font::{GLYPH_HEIGHT, GLYPH_WIDTH, glyph_for_char};

/// Hard bounded cell grid (160x64 = 10,240 cells; 20 KiB in static `.bss`).
pub const MAX_TERM_COLS: usize = 160;
pub const MAX_TERM_ROWS: usize = 64;

/// Tab stop width in character cells.
pub const TAB_WIDTH: usize = 4;

/// Validated RGB pixel layout for 16, 24, or 32 bpp linear framebuffers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PixelFormat {
    pub bpp: u16,
    pub bytes_per_pixel: u8,
    pub red_mask_size: u8,
    pub red_mask_shift: u8,
    pub green_mask_size: u8,
    pub green_mask_shift: u8,
    pub blue_mask_size: u8,
    pub blue_mask_shift: u8,
}

impl PixelFormat {
    pub const fn empty() -> Self {
        Self {
            bpp: 32,
            bytes_per_pixel: 4,
            red_mask_size: 8,
            red_mask_shift: 16,
            green_mask_size: 8,
            green_mask_shift: 8,
            blue_mask_size: 8,
            blue_mask_shift: 0,
        }
    }
}

/// Encodes an 8-bit-per-channel RGB color into the target framebuffer pixel format.
pub fn encode_rgb_pixel(fmt: PixelFormat, r: u8, g: u8, b: u8) -> u32 {
    fn scale_channel(val: u8, mask_size: u8, shift: u8) -> u32 {
        if mask_size == 0 || shift >= 32 {
            return 0;
        }
        let max_val = if mask_size >= 32 {
            u32::MAX
        } else {
            (1u32 << mask_size) - 1
        };
        let scaled = ((val as u32) * max_val + 127) / 255;
        scaled << shift
    }
    scale_channel(r, fmt.red_mask_size, fmt.red_mask_shift)
        | scale_channel(g, fmt.green_mask_size, fmt.green_mask_shift)
        | scale_channel(b, fmt.blue_mask_size, fmt.blue_mask_shift)
}

/// Bounded diagnostic text color palette (`D-15`).
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextColor {
    Default = 0,
    Info = 1,
    Warn = 2,
    Error = 3,
    Accent = 4,
    Dim = 5,
}

impl TextColor {
    pub const fn from_u8(v: u8) -> Self {
        match v {
            1 => Self::Info,
            2 => Self::Warn,
            3 => Self::Error,
            4 => Self::Accent,
            5 => Self::Dim,
            _ => Self::Default,
        }
    }

    pub const fn rgb(self) -> (u8, u8, u8) {
        match self {
            Self::Default => (0xE5, 0xE7, 0xEB),
            Self::Info => (0x7D, 0xD3, 0xFC),
            Self::Warn => (0xFD, 0xE0, 0x47),
            Self::Error => (0xF8, 0x71, 0x71),
            Self::Accent => (0x6E, 0xE7, 0xB7),
            Self::Dim => (0x94, 0xA3, 0xB8),
        }
    }

    pub const fn bg_rgb() -> (u8, u8, u8) {
        (0x0B, 0x11, 0x1A)
    }

    pub const fn cursor_rgb() -> (u8, u8, u8) {
        (0xE5, 0xE7, 0xEB)
    }
}

/// Abstract pixel-byte sink enabling host testing and safe volatile MMIO rendering.
pub trait FramebufferSurface {
    fn total_bytes(&self) -> usize;
    fn is_accessible(&self) -> bool;
    fn write_pixel_bytes(
        &mut self,
        byte_offset: usize,
        pixel: u32,
        bpp_bytes: u8,
    ) -> Result<(), ConsoleError>;

    /// Writes `count` consecutive pixels starting at `byte_offset`.
    fn fill_span(
        &mut self,
        byte_offset: usize,
        count: usize,
        pixel: u32,
        bpp_bytes: u8,
    ) -> Result<(), ConsoleError> {
        let stride = bpp_bytes as usize;
        for i in 0..count {
            let off = i
                .checked_mul(stride)
                .and_then(|d| byte_offset.checked_add(d))
                .ok_or(ConsoleError::ArithmeticOverflow)?;
            self.write_pixel_bytes(off, pixel, bpp_bytes)?;
        }
        Ok(())
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct TermCell {
    ch: u8,
    color: u8,
}

impl TermCell {
    const BLANK: Self = Self {
        ch: b' ',
        color: TextColor::Default as u8,
    };

    const fn from_char(ch: char, color: TextColor) -> Self {
        let code = ch as u32;
        let stored = if code >= 0x20 && code <= 0x7E {
            code as u8
        } else {
            0x7F // Marker for replacement glyph
        };
        Self {
            ch: stored,
            color: color as u8,
        }
    }

    const fn as_char(self) -> char {
        if self.ch >= 0x20 && self.ch <= 0x7E {
            self.ch as char
        } else {
            '\u{FFFD}'
        }
    }
}

/// Geometry and cell-grid text renderer for a validated linear framebuffer.
pub struct GopTextRenderer {
    configured: bool,
    width: usize,
    height: usize,
    pitch: usize,
    fmt: PixelFormat,
    cols: usize,
    rows: usize,
    cursor_col: usize,
    cursor_row: usize,
    cursor_drawn: bool,
    drawn_cursor_col: usize,
    drawn_cursor_row: usize,
    cells: [TermCell; MAX_TERM_COLS * MAX_TERM_ROWS],
}

impl GopTextRenderer {
    /// Creates an unconfigured renderer suitable for static `.bss` storage.
    pub const fn new() -> Self {
        Self {
            configured: false,
            width: 0,
            height: 0,
            pitch: 0,
            fmt: PixelFormat::empty(),
            cols: 0,
            rows: 0,
            cursor_col: 0,
            cursor_row: 0,
            cursor_drawn: false,
            drawn_cursor_col: 0,
            drawn_cursor_row: 0,
            cells: [TermCell::BLANK; MAX_TERM_COLS * MAX_TERM_ROWS],
        }
    }

    /// Configures renderer geometry from validated framebuffer parameters.
    pub fn configure(
        &mut self,
        width: usize,
        height: usize,
        pitch: usize,
        fmt: PixelFormat,
    ) -> Result<(), ConsoleError> {
        let cols = (width / GLYPH_WIDTH).min(MAX_TERM_COLS);
        let rows = (height / GLYPH_HEIGHT).min(MAX_TERM_ROWS);
        if cols == 0 || rows == 0 || fmt.bytes_per_pixel < 2 || fmt.bytes_per_pixel > 4 {
            return Err(ConsoleError::InvalidGeometry);
        }
        let min_row = width
            .checked_mul(fmt.bytes_per_pixel as usize)
            .ok_or(ConsoleError::ArithmeticOverflow)?;
        if pitch < min_row {
            return Err(ConsoleError::InvalidGeometry);
        }
        self.width = width;
        self.height = height;
        self.pitch = pitch;
        self.fmt = fmt;
        self.cols = cols;
        self.rows = rows;
        self.cursor_col = 0;
        self.cursor_row = 0;
        self.cursor_drawn = false;
        self.drawn_cursor_col = 0;
        self.drawn_cursor_row = 0;
        self.cells.fill(TermCell::BLANK);
        self.configured = true;
        Ok(())
    }

    pub const fn is_configured(&self) -> bool {
        self.configured
    }

    pub const fn cols(&self) -> usize {
        self.cols
    }

    pub const fn rows(&self) -> usize {
        self.rows
    }

    pub const fn cursor(&self) -> (usize, usize) {
        (self.cursor_col, self.cursor_row)
    }

    pub const fn pixel_format(&self) -> PixelFormat {
        self.fmt
    }

    pub const fn width(&self) -> usize {
        self.width
    }

    pub const fn height(&self) -> usize {
        self.height
    }

    fn check_context(&self) -> Result<(), ConsoleError> {
        if sync::in_hard_irq() || sync::in_nmi_or_fatal() {
            return Err(ConsoleError::ForbiddenInIrqOrNmi);
        }
        if !self.configured {
            return Err(ConsoleError::Unavailable);
        }
        Ok(())
    }

    /// Computes a checked byte offset for pixel `(x, y)` inside `surface`.
    pub fn checked_pixel_offset(&self, x: usize, y: usize) -> Option<usize> {
        if x >= self.width || y >= self.height {
            return None;
        }
        let row_off = y.checked_mul(self.pitch)?;
        let col_off = x.checked_mul(self.fmt.bytes_per_pixel as usize)?;
        row_off.checked_add(col_off)
    }

    fn cell_idx(&self, col: usize, row: usize) -> Option<usize> {
        if col >= self.cols || row >= self.rows {
            return None;
        }
        row.checked_mul(MAX_TERM_COLS)?.checked_add(col)
    }

    fn draw_cell<S: FramebufferSurface>(
        &self,
        surface: &mut S,
        col: usize,
        row: usize,
        cell: TermCell,
        invert_cursor: bool,
    ) -> Result<(), ConsoleError> {
        if !surface.is_accessible() {
            return Err(ConsoleError::SurfaceInvalidated);
        }
        let px0 = col
            .checked_mul(GLYPH_WIDTH)
            .ok_or(ConsoleError::ArithmeticOverflow)?;
        let py0 = row
            .checked_mul(GLYPH_HEIGHT)
            .ok_or(ConsoleError::ArithmeticOverflow)?;
        let (fr, fg, fb) = TextColor::from_u8(cell.color).rgb();
        let (br, bg, bb) = TextColor::bg_rgb();
        let fg_px = encode_rgb_pixel(self.fmt, fr, fg, fb);
        let bg_px = encode_rgb_pixel(self.fmt, br, bg, bb);
        let cur_px = {
            let (cr, cg, cb) = TextColor::cursor_rgb();
            encode_rgb_pixel(self.fmt, cr, cg, cb)
        };
        let glyph = glyph_for_char(cell.as_char());
        let bpp_bytes = self.fmt.bytes_per_pixel;
        let total = surface.total_bytes();
        for (dy, row_bits) in glyph.iter().enumerate() {
            let y = py0 + dy;
            if y >= self.height {
                break;
            }
            let is_cursor_bar = invert_cursor && dy >= GLYPH_HEIGHT - 2;
            for dx in 0..GLYPH_WIDTH {
                let x = px0 + dx;
                if x >= self.width {
                    break;
                }
                let off = self
                    .checked_pixel_offset(x, y)
                    .ok_or(ConsoleError::ArithmeticOverflow)?;
                let end = off
                    .checked_add(bpp_bytes as usize)
                    .ok_or(ConsoleError::ArithmeticOverflow)?;
                if end > total {
                    return Err(ConsoleError::OutOfBounds);
                }
                let bit = (row_bits >> (7 - dx)) & 1;
                let pixel = if is_cursor_bar {
                    cur_px
                } else if bit != 0 {
                    fg_px
                } else {
                    bg_px
                };
                surface.write_pixel_bytes(off, pixel, bpp_bytes)?;
            }
        }
        Ok(())
    }

    fn erase_cursor<S: FramebufferSurface>(&mut self, surface: &mut S) -> Result<(), ConsoleError> {
        if self.cursor_drawn {
            if let Some(idx) = self.cell_idx(self.drawn_cursor_col, self.drawn_cursor_row) {
                let cell = self.cells[idx];
                self.draw_cell(
                    surface,
                    self.drawn_cursor_col,
                    self.drawn_cursor_row,
                    cell,
                    false,
                )?;
            }
            self.cursor_drawn = false;
        }
        Ok(())
    }

    fn paint_cursor<S: FramebufferSurface>(&mut self, surface: &mut S) -> Result<(), ConsoleError> {
        if let Some(idx) = self.cell_idx(self.cursor_col, self.cursor_row) {
            let cell = self.cells[idx];
            self.draw_cell(surface, self.cursor_col, self.cursor_row, cell, true)?;
            self.cursor_drawn = true;
            self.drawn_cursor_col = self.cursor_col;
            self.drawn_cursor_row = self.cursor_row;
        }
        Ok(())
    }

    fn fill_background<S: FramebufferSurface>(&self, surface: &mut S) -> Result<(), ConsoleError> {
        if !surface.is_accessible() {
            return Err(ConsoleError::SurfaceInvalidated);
        }
        let (br, bg, bb) = TextColor::bg_rgb();
        let bg_px = encode_rgb_pixel(self.fmt, br, bg, bb);
        let bpp_bytes = self.fmt.bytes_per_pixel;
        let row_bytes = self
            .width
            .checked_mul(bpp_bytes as usize)
            .ok_or(ConsoleError::ArithmeticOverflow)?;
        let total = surface.total_bytes();
        for y in 0..self.height {
            let row_off = y
                .checked_mul(self.pitch)
                .ok_or(ConsoleError::ArithmeticOverflow)?;
            let row_end = row_off
                .checked_add(row_bytes)
                .ok_or(ConsoleError::ArithmeticOverflow)?;
            if row_end > total {
                return Err(ConsoleError::OutOfBounds);
            }
            surface.fill_span(row_off, self.width, bg_px, bpp_bytes)?;
        }
        Ok(())
    }

    /// Clears the entire cell grid and framebuffer surface to the background color.
    pub fn clear<S: FramebufferSurface>(&mut self, surface: &mut S) -> Result<(), ConsoleError> {
        self.check_context()?;
        self.cells.fill(TermCell::BLANK);
        self.cursor_col = 0;
        self.cursor_row = 0;
        self.cursor_drawn = false;
        self.fill_background(surface)?;
        self.paint_cursor(surface)
    }

    /// Redraws all cells from the bounded cell grid.
    pub fn redraw<S: FramebufferSurface>(&mut self, surface: &mut S) -> Result<(), ConsoleError> {
        self.check_context()?;
        self.fill_background(surface)?;
        for r in 0..self.rows {
            for c in 0..self.cols {
                if let Some(idx) = self.cell_idx(c, r) {
                    let cell = self.cells[idx];
                    if cell != TermCell::BLANK {
                        self.draw_cell(surface, c, r, cell, false)?;
                    }
                }
            }
        }
        self.cursor_drawn = false;
        self.paint_cursor(surface)
    }

    fn scroll_up_one<S: FramebufferSurface>(
        &mut self,
        surface: &mut S,
    ) -> Result<(), ConsoleError> {
        if self.rows <= 1 {
            self.cells.fill(TermCell::BLANK);
            self.cursor_row = 0;
            return self.redraw(surface);
        }
        for r in 1..self.rows {
            for c in 0..self.cols {
                let dst = (r - 1) * MAX_TERM_COLS + c;
                let src = r * MAX_TERM_COLS + c;
                let new_cell = self.cells[src];
                if self.cells[dst] != new_cell {
                    self.cells[dst] = new_cell;
                    self.draw_cell(surface, c, r - 1, new_cell, false)?;
                }
            }
        }
        let last = self.rows - 1;
        for c in 0..self.cols {
            let dst = last * MAX_TERM_COLS + c;
            if self.cells[dst] != TermCell::BLANK {
                self.cells[dst] = TermCell::BLANK;
                self.draw_cell(surface, c, last, TermCell::BLANK, false)?;
            }
        }
        self.cursor_row = last;
        self.cursor_drawn = false;
        Ok(())
    }

    fn advance_line<S: FramebufferSurface>(&mut self, surface: &mut S) -> Result<(), ConsoleError> {
        self.cursor_col = 0;
        if self.cursor_row + 1 < self.rows {
            self.cursor_row += 1;
        } else {
            self.scroll_up_one(surface)?;
        }
        Ok(())
    }

    /// Writes valid UTF-8 text bounded by `max_chars`, returning the number of
    /// characters processed. Invalid UTF-8 is rejected before rendering.
    pub fn write_bytes_bounded<S: FramebufferSurface>(
        &mut self,
        surface: &mut S,
        bytes: &[u8],
        color: TextColor,
        max_chars: usize,
    ) -> Result<usize, ConsoleError> {
        self.check_context()?;
        let s = core::str::from_utf8(bytes).map_err(|_| ConsoleError::InvalidUtf8)?;
        if max_chars == 0 || s.is_empty() {
            return Ok(0);
        }
        self.erase_cursor(surface)?;
        let mut consumed = 0usize;
        for ch in s.chars() {
            if consumed >= max_chars {
                break;
            }
            consumed += 1;
            match ch {
                '\n' => self.advance_line(surface)?,
                '\r' => self.cursor_col = 0,
                '\t' => {
                    let spaces = TAB_WIDTH - (self.cursor_col % TAB_WIDTH);
                    for _ in 0..spaces {
                        if self.cursor_col >= self.cols {
                            self.advance_line(surface)?;
                        }
                        if let Some(idx) = self.cell_idx(self.cursor_col, self.cursor_row) {
                            self.cells[idx] = TermCell::BLANK;
                            self.draw_cell(
                                surface,
                                self.cursor_col,
                                self.cursor_row,
                                TermCell::BLANK,
                                false,
                            )?;
                        }
                        self.cursor_col += 1;
                    }
                }
                '\x08' => {
                    if self.cursor_col > 0 {
                        self.cursor_col -= 1;
                    }
                }
                c if (c as u32) < 0x20 || c == '\x7F' => {
                    // Explicit policy: ignore unsupported C0/DEL controls (no ANSI parsing).
                }
                c => {
                    if self.cursor_col >= self.cols {
                        self.advance_line(surface)?;
                    }
                    let cell = TermCell::from_char(c, color);
                    if let Some(idx) = self.cell_idx(self.cursor_col, self.cursor_row) {
                        self.cells[idx] = cell;
                        self.draw_cell(surface, self.cursor_col, self.cursor_row, cell, false)?;
                    }
                    self.cursor_col += 1;
                }
            }
        }
        self.paint_cursor(surface)?;
        Ok(consumed)
    }

    #[cfg(test)]
    pub(crate) fn cell_char_at(&self, col: usize, row: usize) -> Option<char> {
        let idx = self.cell_idx(col, row)?;
        Some(self.cells[idx].as_char())
    }
}

impl Default for GopTextRenderer {
    fn default() -> Self {
        Self::new()
    }
}
