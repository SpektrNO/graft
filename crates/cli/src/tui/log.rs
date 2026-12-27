//! A bounded log of sanitized output lines.

use std::collections::VecDeque;

use backend_proot::OutputStream;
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
        let mut room = if self.stderr {
            width.saturating_sub(STDERR_MARK.len())
        } else {
            width
        };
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

/// Byte length of the prefix of `text` that fits in `room` columns, breaking
/// after a space when one is available.
fn fit(text: &str, room: usize) -> usize {
    let mut used = 0;
    let mut space = None;
    let mut buf = [0u8; 4];
    for (at, c) in text.char_indices() {
        let width = Span::raw(&*c.encode_utf8(&mut buf)).width();
        if used + width > room && at > 0 {
            return space.unwrap_or(at);
        }
        used += width;
        if c == ' ' {
            space = Some(at + 1);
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
}

impl Log {
    pub(super) fn push(&mut self, text: &str, stderr: bool) {
        for part in text.split('\n') {
            if self.lines.len() == MAX_LINES {
                self.lines.pop_front();
            }
            let line = LogLine {
                text: sanitize(part),
                stderr,
            };
            if self.scroll > 0 {
                self.scroll += line.rows(self.width).len();
            }
            self.lines.push_back(line);
        }
    }

    /// Set the column width used for wrapping and scrolling.
    pub(super) fn set_width(&mut self, width: usize) {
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
    }

    pub(super) fn scroll_up(&mut self, by: usize, height: usize) {
        let total: usize = self
            .lines
            .iter()
            .map(|line| line.rows(self.width).len())
            .sum();
        let max = total.saturating_sub(height.max(1));
        self.scroll = (self.scroll + by).min(max);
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
        let mut skip = self.scroll;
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
        if rows.len() < height && self.scroll > 0 {
            // Older lines were dropped while scrolled up.
            rows = self
                .lines
                .iter()
                .flat_map(|line| line.rows(self.width))
                .take(height)
                .collect();
            return rows;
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
