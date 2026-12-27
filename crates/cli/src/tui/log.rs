//! A bounded log of sanitized output lines.

use std::collections::VecDeque;

use backend_proot::OutputStream;
use ratatui::style::Style;
use ratatui::text::Span;

pub(super) const MAX_LINES: usize = 2000;
const MAX_LINE_BYTES: usize = 4096;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct LogLine {
    pub(super) text: String,
    pub(super) stderr: bool,
}

/// Marks the first row of a stderr line.
pub(super) const STDERR_MARK: &str = "ERR  ";

/// One screen row of a wrapped log line.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct LogRow<'a> {
    pub(super) text: &'a str,
    pub(super) stderr: bool,
    /// Whether this row carries the stderr mark.
    pub(super) marked: bool,
}

impl LogLine {
    /// Split into rows of at most `width` columns. Zero keeps one row.
    fn rows(&self, width: usize) -> Vec<LogRow<'_>> {
        let row = |text, first: bool| LogRow {
            text,
            stderr: self.stderr,
            marked: self.stderr && first,
        };
        if width == 0 {
            return vec![row(&self.text, true)];
        }
        let mut rows = Vec::new();
        let mut rest = self.text.as_str();
        let mut room = width;
        if self.stderr {
            room = width.saturating_sub(STDERR_MARK.len());
            if first_columns(rest) > room {
                // Too narrow for the mark and text together.
                rows.push(row("", true));
                room = width;
            }
        }
        loop {
            let (head, tail) = rest.split_at(fit(rest, room));
            rows.push(row(head, rows.is_empty()));
            if tail.is_empty() {
                return rows;
            }
            rest = tail;
            room = width;
        }
    }
}

/// Columns `ratatui` uses to draw one grapheme cluster.
fn columns(grapheme: &str) -> usize {
    Span::raw(grapheme).width()
}

fn first_columns(text: &str) -> usize {
    Span::raw(text)
        .styled_graphemes(Style::default())
        .next()
        .map_or(0, |grapheme| columns(grapheme.symbol))
}

/// Byte length of the prefix of `text` that fits in `room` columns, breaking
/// after a space when one is available.
fn fit(text: &str, room: usize) -> usize {
    let mut used = 0;
    let mut space = None;
    let mut at = 0;
    let span = Span::raw(text);
    for grapheme in span.styled_graphemes(Style::default()) {
        let symbol = grapheme.symbol;
        let width = columns(symbol);
        if used + width > room && at > 0 {
            return space.unwrap_or(at);
        }
        used += width;
        at += symbol.len();
        if symbol == " " {
            space = Some(at);
        }
    }
    text.len()
}

#[derive(Default)]
pub(super) struct Log {
    lines: VecDeque<LogLine>,
    /// Rows hidden below the visible window. Zero follows new output.
    scroll: usize,
    width: usize,
    height: usize,
    /// Wrapped rows across all lines at the current width.
    total: usize,
}

impl Log {
    pub(super) fn push(&mut self, text: &str, stderr: bool) {
        for part in text.split('\n') {
            if self.lines.len() == MAX_LINES {
                if let Some(old) = self.lines.pop_front() {
                    self.total -= old.rows(self.width).len();
                }
            }
            let line = LogLine {
                text: sanitize(part),
                stderr,
            };
            let added = line.rows(self.width).len();
            self.total += added;
            if self.scroll > 0 {
                self.scroll += added;
                self.clamp();
            }
            self.lines.push_back(line);
        }
    }

    fn max_scroll(&self) -> usize {
        self.total.saturating_sub(self.height.max(1))
    }

    fn clamp(&mut self) {
        self.scroll = self.scroll.min(self.max_scroll());
    }

    /// Set the size of the window used for wrapping and scrolling.
    pub(super) fn resize(&mut self, width: usize, height: usize) {
        self.height = height;
        self.set_width(width);
        self.clamp();
    }

    /// Set the column width used for wrapping and scrolling.
    fn set_width(&mut self, width: usize) {
        if width == self.width {
            return;
        }
        if self.scroll > 0 {
            // Keep the same log line at the bottom of the view.
            let mut hidden = 0;
            let mut count = 0;
            for line in self.lines.iter().rev() {
                let rows = line.rows(self.width).len();
                if hidden + rows > self.scroll {
                    break;
                }
                hidden += rows;
                count += 1;
            }
            self.scroll = self
                .lines
                .iter()
                .rev()
                .take(count)
                .map(|line| line.rows(width).len())
                .sum::<usize>()
                .max(1);
        }
        self.width = width;
        self.total = self.lines.iter().map(|line| line.rows(width).len()).sum();
    }

    pub(super) fn scroll_up(&mut self, by: usize, height: usize) {
        self.height = height;
        self.scroll = (self.scroll + by).min(self.max_scroll());
    }

    pub(super) fn scroll_down(&mut self, by: usize) {
        self.scroll = self.scroll.saturating_sub(by);
    }

    pub(super) fn follow(&mut self) {
        self.scroll = 0;
    }

    pub(super) fn is_following(&self) -> bool {
        self.scroll == 0
    }

    /// The `height` wrapped rows currently in view.
    pub(super) fn visible(&self, height: usize) -> Vec<LogRow<'_>> {
        let mut rows = Vec::with_capacity(height);
        let mut skip = self.scroll.min(self.total.saturating_sub(height));
        for line in self.lines.iter().rev() {
            for row in line.rows(self.width).into_iter().rev() {
                if skip > 0 {
                    skip -= 1;
                } else if rows.len() < height {
                    rows.push(row);
                } else {
                    break;
                }
            }
            if rows.len() == height {
                break;
            }
        }
        rows.reverse();
        rows
    }

    #[cfg(test)]
    pub(super) fn all(&self) -> Vec<String> {
        self.lines.iter().map(|line| line.text.clone()).collect()
    }
}

/// Splits one byte stream into lines, bounding the length of each.
pub(super) struct LineSplitter {
    stream: OutputStream,
    pending: Vec<u8>,
}

impl LineSplitter {
    pub(super) fn new(stream: OutputStream) -> Self {
        Self {
            stream,
            pending: Vec::new(),
        }
    }

    pub(super) fn feed(&mut self, bytes: &[u8], emit: &mut impl FnMut(OutputStream, String)) {
        for &byte in bytes {
            if byte == b'\n' {
                self.flush(emit);
            } else {
                self.pending.push(byte);
                if self.pending.len() >= MAX_LINE_BYTES {
                    self.flush(emit);
                }
            }
        }
    }

    /// Emit a trailing line that had no newline.
    pub(super) fn finish(&mut self, emit: &mut impl FnMut(OutputStream, String)) {
        if !self.pending.is_empty() {
            self.flush(emit);
        }
    }

    fn flush(&mut self, emit: &mut impl FnMut(OutputStream, String)) {
        emit(
            self.stream,
            String::from_utf8_lossy(&self.pending).into_owned(),
        );
        self.pending.clear();
    }
}

/// Remove terminal escape sequences and control characters.
pub(super) fn sanitize(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\u{1b}' => match chars.next() {
                Some('[') => skip_csi(&mut chars),
                Some(']' | 'P' | 'X' | '^' | '_') => skip_string(&mut chars),
                Some(c) if ('\u{20}'..='\u{2f}').contains(&c) => {
                    while chars
                        .next_if(|c| ('\u{20}'..='\u{2f}').contains(c))
                        .is_some()
                    {}
                    chars.next();
                }
                _ => {}
            },
            '\u{9b}' => skip_csi(&mut chars),
            '\u{90}' | '\u{98}' | '\u{9d}' | '\u{9e}' | '\u{9f}' => skip_string(&mut chars),
            '\t' => out.push_str("    "),
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    out
}

fn skip_csi(chars: &mut std::iter::Peekable<std::str::Chars<'_>>) {
    for c in chars.by_ref() {
        if ('\u{40}'..='\u{7e}').contains(&c) {
            break;
        }
    }
}

fn skip_string(chars: &mut std::iter::Peekable<std::str::Chars<'_>>) {
    while let Some(c) = chars.next() {
        match c {
            '\u{7}' | '\u{9c}' => break,
            '\u{1b}' if chars.next_if_eq(&'\\').is_some() => break,
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_escape_sequences() {
        assert_eq!(sanitize("\u{1b}[31mred\u{1b}[0m"), "red");
        assert_eq!(sanitize("\u{1b}[2J\u{1b}[Hclear"), "clear");
        assert_eq!(sanitize("\u{1b}]0;title\u{7}after"), "after");
        assert_eq!(
            sanitize("\u{1b}]8;;http://x\u{1b}\\link\u{1b}]8;;\u{1b}\\"),
            "link"
        );
        assert_eq!(sanitize("\u{1b}(Bok\r"), "ok");
        assert_eq!(sanitize("\u{9b}1mbold\u{7}"), "bold");
        assert_eq!(sanitize("a\tb"), "a    b");
        assert_eq!(sanitize("cut\u{1b}["), "cut");
    }

    #[test]
    fn keeps_a_bounded_number_of_lines() {
        let mut log = Log::default();
        for i in 0..MAX_LINES + 5 {
            log.push(&i.to_string(), false);
        }
        assert_eq!(log.all().len(), MAX_LINES);
        assert_eq!(log.all()[0], "5");
    }

    #[test]
    fn scrolling_holds_the_view() {
        let mut log = Log::default();
        for i in 0..20 {
            log.push(&i.to_string(), false);
        }
        let view = |log: &Log| -> Vec<String> {
            log.visible(5)
                .iter()
                .map(|row| row.text.to_string())
                .collect()
        };
        assert_eq!(view(&log), ["15", "16", "17", "18", "19"]);
        log.scroll_up(5, 5);
        log.push("20", true);
        assert_eq!(view(&log), ["10", "11", "12", "13", "14"]);
        log.scroll_up(100, 5);
        assert_eq!(view(&log)[0], "0");
        log.scroll_down(100);
        assert!(log.is_following());
        assert_eq!(view(&log)[4], "20");
    }

    #[test]
    fn scroll_is_clamped_when_old_lines_are_dropped() {
        let mut log = Log::default();
        log.resize(40, 10);
        for i in 0..MAX_LINES {
            log.push(&i.to_string(), false);
        }
        log.scroll_up(MAX_LINES, 10);
        for i in MAX_LINES..MAX_LINES + 500 {
            log.push(&i.to_string(), false);
        }
        assert_eq!(log.scroll, MAX_LINES - 10);
        assert_eq!(log.visible(10)[0].text, "500");
        log.scroll_down(9);
        assert_eq!(log.visible(10)[0].text, "509");
    }

    #[test]
    fn wraps_by_grapheme_width() {
        let text = format!(
            "{} disk-is-almost-full-on-/data",
            "\u{26a0}\u{fe0f}".repeat(10)
        );
        let line = LogLine {
            text,
            stderr: false,
        };
        let rows = line.rows(40);
        assert!(rows.len() > 1);
        for row in &rows {
            assert!(Span::raw(row.text).width() <= 40, "{:?}", row.text);
        }
        let joined: String = rows.iter().map(|row| row.text).collect();
        assert_eq!(joined, line.text);

        let line = LogLine {
            text: "\u{26a0}\u{fe0f}".repeat(5),
            stderr: false,
        };
        let rows: Vec<&str> = line.rows(4).iter().map(|row| row.text).collect();
        let pair = "\u{26a0}\u{fe0f}".repeat(2);
        assert_eq!(rows, [pair.as_str(), pair.as_str(), "\u{26a0}\u{fe0f}"]);
    }

    #[test]
    fn narrow_widths_keep_stderr_text() {
        for (text, width) in [("XYZ", 5), ("XYZ", 3), ("\u{754c}Z", 6)] {
            let line = LogLine {
                text: text.into(),
                stderr: true,
            };
            let rows = line.rows(width);
            assert!(rows[0].marked);
            assert_eq!(rows[0].text, "");
            let joined: String = rows.iter().map(|row| row.text).collect();
            assert_eq!(joined, text);
        }
    }

    #[test]
    fn splits_chunks_into_lines() {
        let mut lines = Vec::new();
        let mut emit = |_, line: String| lines.push(line);
        let mut splitter = LineSplitter::new(OutputStream::Stdout);
        splitter.feed(b"one\ntw", &mut emit);
        splitter.feed(b"o\n\nthree", &mut emit);
        splitter.finish(&mut emit);
        splitter.feed(&vec![b'x'; MAX_LINE_BYTES + 1], &mut emit);
        splitter.finish(&mut emit);
        assert_eq!(lines[..4], ["one", "two", "", "three"]);
        assert_eq!(lines[4].len(), MAX_LINE_BYTES);
        assert_eq!(lines[5], "x");
    }
}
