//! The tuhinga reader: a VSF tuhinga (`vsf::tuhinga`) laid out and drawn in the text reader's pane, and the question asked when a Markdown file is attached (owner, 2026-12-24).
//!
//! A tuhinga is flattened once, when it opens, into display lines that depend on no width: each block is one line (a code block one per line of code), carrying its pieces of text, its size, its mark and how deep it sits.
//! The fold to the pane's width happens at draw time for the lines in view only, so a resize or a zoom keeps the reader's place the way the plain reader does.
//! Every size here is a multiple of the reader's text size, which is itself derived from the screen's span.

use super::*;
use vsf::tuhinga::{Block, Kind, Tuhinga, Run, ALIGN_CENTRE, ALIGN_END, CODE, EMPHASIS, STRIKE, STRONG};

/// Words set one way.
pub(super) struct Piece {
    pub text: String,
    pub style: u8,
    pub link: bool,
}

/// What a display line is.
pub(super) enum Shape {
    Words,
    /// A line across the pane.
    Rule,
    /// A table's row: each cell's place in its column and its words.
    Row { cells: Vec<(Option<usize>, Vec<Piece>)>, head: bool },
}

/// One display line of a tuhinga.
pub(super) struct Line {
    pub pieces: Vec<Piece>,
    pub shape: Shape,
    /// The text size as a multiple of the reader's.
    pub size: f32,
    pub weight: u16,
    /// A line of a code block: fixed face, and a leading space is kept.
    pub code: bool,
    /// What stands before the first row: a bullet, a number, a box.
    pub mark: String,
    /// How many list levels the line sits inside (0 outside any list).
    pub lists: usize,
    /// How many quotes the line sits inside.
    pub quotes: usize,
    /// Blank space above the line, in rows of the reader's text.
    pub gap: f32,
}

/// A Markdown file waiting on its sender's answer: send the tuhinga made from it, or the file as it is.
pub(super) struct AskSend {
    pub conv: crate::types::ConversationId,
    pub name: String,
    pub original: Vec<u8>,
    pub tuhinga: Vec<u8>,
}

/// A tuhinga open in the reader.
pub(super) struct TuhingaDoc {
    pub lines: Vec<Line>,
    pub ask: Option<AskSend>,
}

/// The largest Markdown file the sender is asked about; a larger one sends as the file it is.
/// The conversion and the first layout run on the UI thread, and this bound keeps them to a few milliseconds.
pub(super) const ASK_MAX_BYTES: usize = 1 << 20;

/// Is this file Markdown by its name? The name is the only sign: Markdown has no magic, and any text is valid Markdown.
pub(super) fn is_markdown(name: &str) -> bool {
    name.rsplit_once('.').is_some_and(|(_, ext)| ext.eq_ignore_ascii_case("md") || ext.eq_ignore_ascii_case("markdown"))
}

/// The name a tuhinga made from `name` is sent under: the same stem, as a VSF file.
pub(super) fn tuhinga_name(name: &str) -> String {
    format!("{}.vsf", name.rsplit_once('.').map_or(name, |(stem, _)| stem))
}

fn pieces_of(runs: &[Run]) -> Vec<Piece> {
    runs.iter().map(|r| Piece { text: r.text.clone(), style: r.style, link: r.link.is_some() }).collect()
}

/// The pieces as the lines a hard break divides them into.
fn split_breaks(pieces: Vec<Piece>) -> Vec<Vec<Piece>> {
    let mut lines: Vec<Vec<Piece>> = vec![Vec::new()];
    for piece in pieces {
        for (nth, part) in piece.text.split('\n').enumerate() {
            if nth > 0 {
                lines.push(Vec::new());
            }
            if !part.is_empty() {
                // `lines` holds one line from its making and only grows, so there is always a last.
                lines.last_mut().expect("a line is open").push(Piece { text: part.to_string(), style: piece.style, link: piece.link });
            }
        }
    }
    lines
}

/// A tuhinga as its display lines.
pub(super) fn lines_of(tuhinga: &Tuhinga) -> Vec<Line> {
    let mut out: Vec<Line> = Vec::new();
    // The count each open numbered list has reached, by depth.
    let mut counts: Vec<u64> = Vec::new();
    let mut was_row = false;
    for block in &tuhinga.blocks {
        let Block { kind, indent, quote, runs } = block;
        let lists = indent.map_or(0, |d| d + 1);
        let quotes = quote.map_or(0, |d| d + 1);
        let is_row = matches!(kind, Kind::Row { .. });
        // A table's rows sit together; every other block stands off from the one before.
        let gap = if out.is_empty() || (is_row && was_row) { 0. } else { 0.5 };
        was_row = is_row;
        let line = |pieces: Vec<Piece>, shape: Shape, size: f32, weight: u16, code: bool, mark: String, gap: f32| Line { pieces, shape, size, weight, code, mark, lists, quotes, gap };
        // A block outside every list ends the counting; an item ends the counting of the lists deeper than it.
        match kind {
            Kind::Numbered { .. } | Kind::Bullet | Kind::Task { .. } => counts.truncate(lists),
            _ if lists == 0 => counts.clear(),
            _ => {}
        }
        match kind {
            Kind::Heading { level } => {
                // 2, 1.5, 1.25 and on toward 1: the level comes from a file, and 2 to the power of its negative is defined at any size of it.
                let size = 1. + (-(*level as f32)).exp2();
                out.push(line(pieces_of(runs), Shape::Words, size, 700, false, String::new(), 1.));
            }
            Kind::Bullet => out.push(line(pieces_of(runs), Shape::Words, 1., 400, false, "\u{2022}".to_string(), gap * 0.5)),
            Kind::Numbered { first } => {
                // `lists` is at least 1 for an item, and `counts` was cut to at most that above.
                while counts.len() < lists {
                    counts.push(0);
                }
                let at = lists - 1;
                let n = match first {
                    Some(first) => *first as u64,
                    None => counts[at] + 1,
                };
                counts[at] = n;
                out.push(line(pieces_of(runs), Shape::Words, 1., 400, false, format!("{}.", crate::fmt_num64(n)), gap * 0.5));
            }
            Kind::Task { done } => out.push(line(pieces_of(runs), Shape::Words, 1., 400, false, if *done { "\u{2611}" } else { "\u{2610}" }.to_string(), gap * 0.5)),
            Kind::Code { .. } => {
                let text: String = runs.iter().map(|r| r.text.as_str()).collect();
                let text = text.strip_suffix('\n').unwrap_or(&text);
                for (nth, code_line) in text.split('\n').enumerate() {
                    let piece = Piece { text: code_line.replace('\t', "    "), style: CODE, link: false };
                    out.push(line(vec![piece], Shape::Words, 1., 500, true, String::new(), if nth == 0 { gap } else { 0. }));
                }
            }
            Kind::Rule => out.push(line(Vec::new(), Shape::Rule, 1., 400, false, String::new(), gap)),
            Kind::Row { head, cells } => {
                let cells = cells.iter().map(|c| (c.align, pieces_of(&c.runs))).collect();
                out.push(line(Vec::new(), Shape::Row { cells, head: *head }, 1., if *head { 700 } else { 400 }, false, String::new(), gap));
            }
            Kind::Image { alt, .. } => out.push(line(vec![Piece { text: alt.clone(), style: EMPHASIS, link: false }], Shape::Words, 1., 400, false, "\u{25A3}\u{FE0E}".to_string(), gap)),
            Kind::Paragraph | Kind::Other(_) => {
                for (nth, pieces) in split_breaks(pieces_of(runs)).into_iter().enumerate() {
                    out.push(line(pieces, Shape::Words, 1., 400, false, String::new(), if nth == 0 { gap } else { 0. }));
                }
            }
        }
    }
    out
}

/// How a piece is set, at the line's size and weight.
fn piece_style(piece: &Piece, line: &Line, size: f32) -> TextStyle<'static> {
    let code = line.code || piece.style & CODE != 0;
    let colour = if piece.link { *theme::LINK_COLOUR } else { *theme::CONTACT_NAME_COLOUR };
    let weight = if piece.style & STRONG != 0 { 700 } else if code { 500 } else { line.weight };
    // tan 12°, the slant fluor's own text names as the classic italic.
    let shear = if piece.style & EMPHASIS != 0 { 0.2126 } else { 0. };
    TextStyle::new(size * line.size * if code { 0.92 } else { 1. }, colour).weight(weight).font(if code { "Oxanium" } else { "Open Sans" }).shear(shear)
}

/// One word of a laid row: where it starts, which piece set it, and its width.
pub(super) struct Word {
    pub x: f32,
    pub piece: usize,
    pub text: String,
    pub w: f32,
}

/// Fold `pieces` into rows no wider than `max_w`: words break at spaces, and a word wider than the pane stands alone on its row.
/// A space belongs to the word before it, so a row never starts with one (a code line keeps its leading spaces: they are its shape).
fn fold(text: &mut fluor::text::TextRenderer, pieces: &[Piece], line: &Line, size: f32, max_w: f32) -> Vec<Vec<Word>> {
    let mut rows: Vec<Vec<Word>> = vec![Vec::new()];
    let mut x = 0f32;
    for (pi, piece) in pieces.iter().enumerate() {
        let style = piece_style(piece, line, size);
        let space_w = text.measure_text(" ", &style);
        // `split_inclusive` keeps each space on the word it follows, so the widths add up to the piece's own.
        for word in piece.text.split_inclusive(' ') {
            let bare = if line.code { word } else { word.trim_end_matches(' ') };
            let w = text.measure_text(bare, &style);
            let trailing = if line.code { 0. } else { (word.len() - bare.len()) as f32 * space_w };
            let row_open = rows.last().is_some_and(|r| !r.is_empty());
            if row_open && x + w > max_w {
                rows.push(Vec::new());
                x = 0.;
            }
            if !bare.is_empty() {
                rows.last_mut().expect("a row is open").push(Word { x, piece: pi, text: bare.to_string(), w });
            }
            x += w + trailing;
        }
    }
    rows
}

/// The left edge a line's words start from, past its quotes, its lists and its mark.
fn inset(line: &Line, size: f32) -> f32 {
    let step = size * 1.2;
    line.quotes as f32 * step * 0.75 + line.lists as f32 * step * 1.25
}

/// The height a line takes at this width: its gap and its rows.
pub(super) fn height(text: &mut fluor::text::TextRenderer, line: &Line, size: f32, wrap_w: f32) -> f32 {
    let step = size * 1.2;
    let rows = match &line.shape {
        Shape::Words => fold(text, &line.pieces, line, size, wrap_w - inset(line, size)).len(),
        Shape::Rule => 1,
        Shape::Row { cells, .. } => {
            let col_w = col_width(cells.len(), wrap_w - inset(line, size));
            // The row is as tall as its tallest cell, and one row tall where it has none: a greatest-of, never a limit.
            cells.iter().map(|(_, pieces)| fold(text, pieces, line, size, col_w - step * 0.5).len()).fold(1, usize::max)
        }
    };
    line.gap * step + rows as f32 * step * line.size
}

/// The width of one of `n` equal columns across `w`; one column where a row has no cells.
fn col_width(n: usize, w: f32) -> f32 {
    // WHY: a row read from a file may hold no cells, and the division needs a count.
    w / if n == 0 { 1. } else { n as f32 }
}

fn draw_rows(canvas: &mut Canvas, text: &mut fluor::text::TextRenderer, rows: &[Vec<Word>], pieces: &[Piece], line: &Line, size: f32, x0: f32, col_w: f32, align: Option<usize>, top: f32, clip: fluor::paint::Clip) {
    let row_h = size * 1.2 * line.size;
    for (ri, row) in rows.iter().enumerate() {
        let used = row.last().map_or(0., |w| w.x + w.w);
        let shift = match align {
            Some(ALIGN_END) => col_w - used,
            Some(ALIGN_CENTRE) => (col_w - used) * 0.5,
            _ => 0.,
        };
        let base = top + row_h * (ri as f32 + 1.);
        for word in row {
            let piece = &pieces[word.piece];
            let style = piece_style(piece, line, size);
            text.draw_text_left(canvas, &word.text, x0 + shift + word.x, base, &style, Some(clip), None);
            if piece.style & STRIKE != 0 {
                // A hairline thru the middle of the lower-case letters, a third of the row above the baseline.
                paint::fill_rect(canvas, (x0 + shift + word.x) as isize, (base - row_h * 0.28) as isize, word.w as isize, (size / 16.) as isize, *theme::CONTACT_NAME_COLOUR, Some(clip), None);
            }
        }
    }
}

/// Draw one line with its top edge at `top`; returns the height it took.
pub(super) fn draw_line(canvas: &mut Canvas, text: &mut fluor::text::TextRenderer, line: &Line, size: f32, pad_x: f32, wrap_w: f32, top: f32, clip: fluor::paint::Clip) -> f32 {
    let step = size * 1.2;
    let top = top + line.gap * step;
    let left = pad_x + inset(line, size);
    let width = wrap_w - inset(line, size);
    // A quote's bars, one a level, down the line's whole height.
    let rows_h = match &line.shape {
        Shape::Words => {
            let rows = fold(text, &line.pieces, line, size, width);
            if !line.mark.is_empty() {
                let mark = TextStyle::new(size * line.size, *theme::LABEL_COLOUR).weight(500).font("Oxanium");
                text.draw_text_right(canvas, &line.mark, left - step * 0.35, top + step * line.size, &mark, Some(clip), None);
            }
            draw_rows(canvas, text, &rows, &line.pieces, line, size, left, width, None, top, clip);
            rows.len() as f32 * step * line.size
        }
        Shape::Rule => {
            paint::fill_rect(canvas, left as isize, (top + step * 0.5) as isize, width as isize, (size / 16.) as isize, *theme::LABEL_COLOUR, Some(clip), None);
            step
        }
        Shape::Row { cells, head } => {
            let col_w = col_width(cells.len(), width);
            let mut tallest = 1usize;
            for (ci, (align, pieces)) in cells.iter().enumerate() {
                let rows = fold(text, pieces, line, size, col_w - step * 0.5);
                tallest = tallest.max(rows.len());
                draw_rows(canvas, text, &rows, pieces, line, size, left + ci as f32 * col_w, col_w - step * 0.5, *align, top, clip);
            }
            let h = tallest as f32 * step;
            if *head {
                paint::fill_rect(canvas, left as isize, (top + h + step * 0.15) as isize, width as isize, (size / 16.) as isize, *theme::LABEL_COLOUR, Some(clip), None);
            }
            h
        }
    };
    for q in 0..line.quotes {
        paint::fill_rect(canvas, (pad_x + q as f32 * step * 0.75 + step * 0.2) as isize, top as isize, (size / 8.) as isize, rows_h as isize, *theme::LABEL_COLOUR, Some(clip), None);
    }
    line.gap * step + rows_h
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tuhinga(md: &str) -> Vec<Line> {
        lines_of(&vsf::tuhinga::from_markdown(md, |_| None))
    }

    /// A numbered list counts on from the number it began at, each depth on its own, and a block outside the list ends the count.
    #[test]
    fn numbered_lists_count_from_their_first() {
        let lines = tuhinga("3. a\n4. b\n   1. inner\n5. c\n\ntext\n\n1. again\n");
        let marks: Vec<&str> = lines.iter().map(|l| l.mark.as_str()).filter(|m| !m.is_empty()).collect();
        assert_eq!(marks, [format!("{}.", crate::fmt_num64(3)), format!("{}.", crate::fmt_num64(4)), format!("{}.", crate::fmt_num64(1)), format!("{}.", crate::fmt_num64(5)), format!("{}.", crate::fmt_num64(1))]);
    }

    /// A code block is one display line a line of code, a hard break divides a paragraph, and headings shrink toward the text's own size.
    #[test]
    fn lines_follow_the_blocks() {
        let lines = tuhinga("# big\n\n### small\n\n```\na\n b\n```\n\none  \ntwo\n");
        assert_eq!(lines.len(), 6);
        assert!(lines[0].size > lines[1].size && lines[1].size > 1.);
        assert!(lines[2].code && lines[3].code);
        assert_eq!(lines[3].pieces[0].text, " b");
        assert_eq!((lines[4].gap > 0., lines[5].gap), (true, 0.));
    }

    /// Every kind of line folds and draws at a narrow and a wide pane: no row passes the pane's width unless it is one unbreakable word, and what a line draws is as tall as it measured.
    #[test]
    fn lines_fold_and_draw_at_any_width() {
        const W: usize = 1 << 9;
        const H: usize = 1 << 8;
        let lines = tuhinga("# A heading that is long enough to fold at a narrow pane\n\nplain *soft* **hard** `lit` ~~gone~~ [there](https://example.org) and more words to fold\n\n> quoted\n> - [x] a task\n\n1. one\n   - inner\n\n```\n    let a = 1;\n```\n\n---\n\n| left | right |\n|:--|--:|\n| a cell with several words | 2 |\n");
        let mut text = fluor::text::TextRenderer::new();
        let mut pixels = vec![0u64; W * H];
        let mut damage = fluor::canvas::Damage::new();
        let mut canvas = Canvas::new(&mut pixels, W, H, &mut damage);
        let clip = fluor::paint::Clip::new(0, 0, W, H);
        let size = 16.;
        for wrap_w in [(1 << 6) as f32, (1 << 9) as f32] {
            for line in &lines {
                let measured = height(&mut text, line, size, wrap_w);
                let drawn = draw_line(&mut canvas, &mut text, line, size, 0., wrap_w, 0., clip);
                assert!((measured - drawn).abs() < 0.01, "a line measured {measured} and drew {drawn}");
                if let Shape::Words = line.shape {
                    let width = wrap_w - inset(line, size);
                    for row in fold(&mut text, &line.pieces, line, size, width) {
                        let used = row.last().map_or(0., |w| w.x + w.w);
                        assert!(used <= width + 0.5 || row.len() == 1, "a row of {} words is {used} wide in {width}", row.len());
                    }
                }
            }
        }
    }

    /// Markdown is told by its name, and a tuhinga is named after the file it was made from.
    #[test]
    fn names() {
        assert!(is_markdown("Notes.MD") && is_markdown("a.markdown") && !is_markdown("a.txt") && !is_markdown("md"));
        assert_eq!(tuhinga_name("plan.v2.md"), "plan.v2.vsf");
    }
}
