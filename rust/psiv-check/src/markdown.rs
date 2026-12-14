//! Markdown as the checks read it, parsed by `pulldown-cmark` (CommonMark
//! with GitHub's tables, footnotes, strikethrough and task lists): headings
//! and their GitHub anchors, links, fenced blocks, tables, inline code, and
//! the prose a reader sees.

use std::collections::{HashMap, HashSet};
use std::ops::Range;

use pulldown_cmark::{CodeBlockKind, Event, LinkType, Options, Parser, Tag, TagEnd};

/// Free text with the source line each part of it came from.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Piece {
    pub text: String,
    /// `(offset in text, line)` where each part starts, in order.
    pub starts: Vec<(usize, usize)>,
}

impl Piece {
    /// `text` appended, read from `line`.
    pub fn push(&mut self, text: &str, line: usize) {
        if self.starts.last().is_none_or(|(_, last)| *last != line) {
            self.starts.push((self.text.len(), line));
        }
        self.text.push_str(text);
    }

    /// The line the text at byte `offset` came from.
    pub fn line_at(&self, offset: usize) -> usize {
        let index = self.starts.partition_point(|(start, _)| *start <= offset);
        self.starts
            .get(index.saturating_sub(1))
            .map_or(0, |(_, line)| *line)
    }
}

/// A fenced code block: its info string, the line of its opening fence and
/// its content lines.
#[derive(Debug, Clone, PartialEq)]
pub struct Fence {
    pub info: String,
    pub line: usize,
    /// The parser consumed a closing fence, as opposed to reaching EOF.
    pub closed: bool,
    pub body: Vec<(usize, String)>,
}

/// A heading: its level, its rendered text and its line.
#[derive(Debug, Clone, PartialEq)]
pub struct Heading {
    pub level: usize,
    pub text: String,
    pub line: usize,
}

/// One table cell: its rendered text (inline code without its backticks),
/// its inline code spans and the destinations of its links, in order.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Cell {
    pub text: String,
    pub code: Vec<String>,
    pub links: Vec<String>,
}

/// One table row, the header row included, as its source writes it.
///
/// GitHub renders a row with the header's number of cells: it pads a short
/// row with empty cells and drops the cells past the header's count. `cells`
/// holds only the cells the source writes, so a short row is short here, and
/// `excess` says the source writes cells GitHub drops.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Row {
    pub line: usize,
    pub cells: Vec<Cell>,
    pub excess: bool,
}

/// A table: its header row, then its body rows.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Table {
    pub head: Row,
    pub rows: Vec<Row>,
}

/// What a Markdown file holds, in document order.
#[derive(Debug, Default)]
pub struct Document {
    pub headings: Vec<Heading>,
    /// `(line, target)` of every link and image, and of every reference
    /// definition no link uses (at the definition's line), in line order.
    pub links: Vec<(usize, String)>,
    pub fences: Vec<Fence>,
    pub tables: Vec<Table>,
    /// `(line, content)` of every inline code span, outside fenced blocks.
    pub code: Vec<(usize, String)>,
    /// The prose a reader sees, one piece per block: text, inline code (in
    /// its backticks) and HTML, outside fenced blocks and link targets. An
    /// inline HTML tag and a footnote reference part the text around them,
    /// as a blank would.
    pub pieces: Vec<Piece>,
    /// Every line inside a fenced block, its fences included.
    pub fenced: HashSet<usize>,
}

/// The parser's options: GitHub's extensions.
fn options() -> Options {
    Options::ENABLE_TABLES
        | Options::ENABLE_FOOTNOTES
        | Options::ENABLE_STRIKETHROUGH
        | Options::ENABLE_TASKLISTS
}

/// Whether a tag is a block, whose start or end closes a piece of prose.
fn is_block(tag: &TagEnd) -> bool {
    !matches!(
        tag,
        TagEnd::Emphasis
            | TagEnd::Strong
            | TagEnd::Strikethrough
            | TagEnd::Superscript
            | TagEnd::Subscript
            | TagEnd::Link
            | TagEnd::Image
    )
}

/// The block's end tag for a start tag.
fn end_of(tag: &Tag) -> TagEnd {
    tag.to_end()
}

/// Whether the final line in `range` (starting at `last_line_start`) closes
/// the fenced block that opened at `range.start`.
///
/// `pulldown-cmark` starts a fenced block at its first opening fence byte and
/// ends a closed block right after the closing fence run and any trailing
/// spaces. On an unclosed block whose final EOF line carries only container
/// prefixes or stripped indentation, `range.end` can advance onto that line
/// without emitting body text for it.
fn has_closing_fence(text: &str, range: &Range<usize>, last_line_start: usize) -> bool {
    let bytes = text.as_bytes();
    let Some(open) = bytes.get(range.start..range.end) else {
        return false;
    };
    let Some(marker) = open.first().copied().filter(|&b| matches!(b, b'`' | b'~')) else {
        return false;
    };
    let open_len = open.iter().take_while(|&&b| b == marker).count();
    if open_len < 3 {
        return false;
    }
    let Some(tail) = bytes.get(last_line_start..range.end) else {
        return false;
    };
    let Some(end) = tail
        .iter()
        .rposition(|&b| !matches!(b, b' ' | b'\t' | b'\r' | b'\n'))
    else {
        return false;
    };
    let trimmed = &tail[..=end];
    let close_len = trimmed.iter().rev().take_while(|&&b| b == marker).count();
    if close_len < open_len {
        return false;
    }
    let prefix = &trimmed[..trimmed.len() - close_len];
    prefix.iter().all(|&b| matches!(b, b' ' | b'\t' | b'>'))
}

impl Document {
    /// `text` parsed.
    pub fn parse(text: &str) -> Self {
        let starts: Vec<usize> = std::iter::once(0)
            .chain(text.match_indices('\n').map(|(at, _)| at + 1))
            .collect();
        let line_of = |at: usize| starts.partition_point(|start| *start <= at);
        let mut document = Document::default();
        let mut piece = Piece::default();
        let mut heading: Option<Heading> = None;
        // Opening block's source span and last line consumed as code.
        let mut fence: Option<(Fence, Range<usize>, usize)> = None;
        let mut table: Option<Table> = None;
        // The open row with its source range, and where its last cell ended.
        let mut row: Option<(Row, Range<usize>, usize)> = None;
        let mut cell: Option<(Cell, Range<usize>)> = None;
        // The labels reference links use, resolved once every event is read.
        let mut used: Vec<String> = Vec::new();
        let flush = |piece: &mut Piece, pieces: &mut Vec<Piece>| {
            if !piece.text.trim().is_empty() {
                pieces.push(std::mem::take(piece));
            }
            *piece = Piece::default();
        };
        let mut events = Parser::new_ext(text, options()).into_offset_iter();
        for (event, range) in events.by_ref() {
            let line = line_of(range.start);
            match event {
                Event::Start(Tag::CodeBlock(CodeBlockKind::Fenced(info))) => {
                    flush(&mut piece, &mut document.pieces);
                    let opened = Fence {
                        info: info.trim().to_owned(),
                        line,
                        closed: false,
                        body: Vec::new(),
                    };
                    fence = Some((opened, range, line));
                }
                Event::End(TagEnd::CodeBlock) if fence.is_some() => {
                    if let Some((mut done, range, body_end)) = fence.take() {
                        let last = line_of(range.end.saturating_sub(1).max(range.start));
                        // CommonMark accepts unclosed blocks, and `pulldown-cmark`
                        // can extend an unclosed span onto a trailing indented or
                        // container-only EOF line without emitting body text.
                        done.closed =
                            last > body_end && has_closing_fence(text, &range, starts[last - 1]);
                        document.fenced.extend(done.line..=last);
                        document.fences.push(done);
                    }
                }
                Event::Text(content) if fence.is_some() => {
                    if let Some((open, _, body_end)) = fence.as_mut() {
                        *body_end = line_of(range.end.saturating_sub(1).max(range.start));
                        let first = open.line + 1 + open.body.len();
                        let content = content.strip_suffix('\n').unwrap_or(&content);
                        for (index, body) in content.split('\n').enumerate() {
                            open.body.push((first + index, body.to_owned()));
                        }
                    }
                }
                Event::Start(Tag::Heading { level, .. }) => {
                    flush(&mut piece, &mut document.pieces);
                    heading = Some(Heading {
                        level: level as usize,
                        text: String::new(),
                        line,
                    });
                }
                Event::End(TagEnd::Heading(_)) => {
                    flush(&mut piece, &mut document.pieces);
                    document.headings.extend(heading.take());
                }
                Event::Start(Tag::Table(_)) => {
                    flush(&mut piece, &mut document.pieces);
                    table = Some(Table::default());
                }
                Event::End(TagEnd::Table) => {
                    flush(&mut piece, &mut document.pieces);
                    document.tables.extend(table.take());
                }
                Event::Start(Tag::TableRow | Tag::TableHead) => {
                    let start = range.start;
                    row = Some((
                        Row {
                            line,
                            ..Row::default()
                        },
                        range,
                        start,
                    ));
                }
                Event::End(end @ (TagEnd::TableRow | TagEnd::TableHead)) => {
                    flush(&mut piece, &mut document.pieces);
                    if let (Some((mut done, range, last)), Some(open)) =
                        (row.take(), table.as_mut())
                    {
                        // Past the last cell kept, one closing pipe and
                        // blanks, unless the source writes cells GitHub
                        // drops: text, or a second pipe (an empty cell).
                        let rest = &text[last..range.end];
                        done.excess = rest.matches('|').count() > 1
                            || rest.chars().any(|c| c != '|' && !c.is_whitespace());
                        if end == TagEnd::TableHead {
                            open.head = done;
                        } else {
                            open.rows.push(done);
                        }
                    }
                }
                Event::Start(Tag::TableCell) => {
                    flush(&mut piece, &mut document.pieces);
                    cell = Some((Cell::default(), range));
                }
                Event::End(TagEnd::TableCell) => {
                    flush(&mut piece, &mut document.pieces);
                    if let (Some((done, range)), Some((open, row_range, last))) =
                        (cell.take(), row.as_mut())
                    {
                        // A cell GitHub pads a short row with starts where
                        // the row ends; every written cell starts before.
                        if range.start < row_range.end {
                            open.cells.push(done);
                            *last = range.end;
                        }
                    }
                }
                Event::Start(
                    Tag::Link {
                        link_type,
                        dest_url,
                        id,
                        ..
                    }
                    | Tag::Image {
                        link_type,
                        dest_url,
                        id,
                        ..
                    },
                ) => {
                    if let Some((open, _)) = cell.as_mut() {
                        open.links.push(dest_url.to_string());
                    }
                    if !matches!(link_type, LinkType::Autolink | LinkType::Email) {
                        document.links.push((line, dest_url.into_string()));
                    }
                    if !id.is_empty() {
                        used.push(id.into_string());
                    }
                }
                Event::Start(tag) => {
                    if is_block(&end_of(&tag)) {
                        flush(&mut piece, &mut document.pieces);
                    }
                }
                Event::End(tag) => {
                    if is_block(&tag) {
                        flush(&mut piece, &mut document.pieces);
                    }
                }
                Event::Text(content) => {
                    for (index, part) in content.split_inclusive('\n').enumerate() {
                        piece.push(part, line + index);
                    }
                    heading
                        .iter_mut()
                        .for_each(|open| open.text.push_str(&content));
                    cell.iter_mut()
                        .for_each(|(open, _)| open.text.push_str(&content));
                }
                Event::Code(content) => {
                    // A span that wraps keeps each part on its own line.
                    let raw = &text[range.clone()];
                    let parts: Vec<&str> = raw.trim_matches('`').split('\n').collect();
                    if parts.len() > 1 {
                        let last = parts.len() - 1;
                        for (index, part) in parts.into_iter().enumerate() {
                            let open = if index == 0 { "`" } else { " " };
                            let close = if index == last { "`" } else { "" };
                            piece.push(&format!("{open}{}{close}", part.trim()), line + index);
                        }
                    } else {
                        piece.push(&format!("`{content}`"), line);
                    }
                    heading
                        .iter_mut()
                        .for_each(|open| open.text.push_str(&content));
                    if let Some((open, _)) = cell.as_mut() {
                        open.text.push_str(&content);
                        open.code.push(content.to_string());
                    }
                    document.code.push((line, content.into_string()));
                }
                Event::Html(content) => {
                    // An HTML block's lines read as one run, like a paragraph's.
                    for (index, part) in content.split_inclusive('\n').enumerate() {
                        let part = part
                            .strip_suffix('\n')
                            .map_or(part.to_owned(), |part| format!("{} ", part.trim_end()));
                        piece.push(&part, line + index);
                    }
                }
                Event::InlineHtml(content) => {
                    // A tag (`<br>`, `<span>`) parts the text on either side.
                    piece.push(" ", line);
                    for (index, part) in content.split_inclusive('\n').enumerate() {
                        piece.push(part, line + index);
                    }
                    piece.push(" ", line + content.matches('\n').count());
                }
                Event::SoftBreak | Event::HardBreak | Event::FootnoteReference(_) => {
                    piece.push(" ", line);
                }
                _ => {}
            }
        }
        flush(&mut piece, &mut document.pieces);
        // A definition no link uses is still a target a reader may follow.
        let definitions = events.reference_definitions();
        let used: HashSet<usize> = used
            .iter()
            .filter_map(|label| definitions.get(label))
            .map(|definition| definition.span.start)
            .collect();
        let mut unused: Vec<(usize, String)> = definitions
            .iter()
            .filter(|(_, definition)| !used.contains(&definition.span.start))
            .map(|(_, definition)| {
                let line = line_of(definition.span.start);
                (line, definition.dest.to_string())
            })
            .collect();
        unused.sort();
        document.links.extend(unused);
        document.links.sort_by_key(|(line, _)| *line);
        document
    }

    /// The line of every table row, header rows included, and the text of
    /// its first cell.
    pub fn first_cells(&self) -> impl Iterator<Item = (usize, &str)> {
        self.tables
            .iter()
            .flat_map(|table| std::iter::once(&table.head).chain(&table.rows))
            .map(|row| (row.line, row.cells.first().map_or("", |cell| &cell.text)))
    }

    /// Every anchor the headings define, a repeated slug numbered `-1`,
    /// `-2`, ... in document order.
    pub fn slugs(&self) -> HashSet<String> {
        let mut seen: HashMap<String, usize> = HashMap::new();
        let mut slugs = HashSet::new();
        for heading in &self.headings {
            let slug = slugify(&heading.text);
            if slug.is_empty() {
                continue;
            }
            let slug = match seen.get_mut(&slug) {
                Some(count) => {
                    *count += 1;
                    format!("{slug}-{count}")
                }
                None => {
                    seen.insert(slug.clone(), 0);
                    slug
                }
            };
            slugs.insert(slug);
        }
        slugs
    }
}

/// The language an info string names, lowercase; empty for a bare block.
pub fn fence_language(info: &str) -> String {
    info.split_whitespace().next().unwrap_or("").to_lowercase()
}

/// GitHub's anchor slug for one heading's rendered text: lowercase, every
/// character but letters, digits, spaces, hyphens and underscores dropped,
/// spaces turned into hyphens.
pub fn slugify(text: &str) -> String {
    text.to_lowercase()
        .chars()
        .filter(|c| c.is_alphanumeric() || matches!(c, ' ' | '-' | '_'))
        .map(|c| if c == ' ' { '-' } else { c })
        .collect()
}

/// Every anchor the headings of the Markdown `text` define.
pub fn heading_slugs(text: &str) -> HashSet<String> {
    Document::parse(text).slugs()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn set(items: &[&str]) -> HashSet<String> {
        items.iter().map(|item| (*item).to_owned()).collect()
    }

    #[test]
    fn headings_and_their_slugs() {
        let text = "# Notes\n## Notes\n```\n# Notes\n```\n## Notes ##\n## 2. How a `shop` [opens](x.md)\nSetext\n---\n    # code\n#tag\n";
        let document = Document::parse(text);
        let levels: Vec<(usize, &str, usize)> = document
            .headings
            .iter()
            .map(|heading| (heading.level, heading.text.as_str(), heading.line))
            .collect();
        assert_eq!(
            levels,
            [
                (1, "Notes", 1),
                (2, "Notes", 2),
                (2, "Notes", 6),
                (2, "2. How a shop opens", 7),
                (2, "Setext", 8),
            ]
        );
        assert_eq!(
            document.slugs(),
            set(&[
                "notes",
                "notes-1",
                "notes-2",
                "2-how-a-shop-opens",
                "setext"
            ])
        );
    }

    #[test]
    fn fences_open_and_close_like_commonmark() {
        let text = "~~~~ yaml\na\n~~~\nb\n~~~~~\n``` x`y\nc\n";
        let document = Document::parse(text);
        assert_eq!(
            document.fences,
            [Fence {
                info: "yaml".to_owned(),
                line: 1,
                closed: true,
                body: vec![
                    (2, "a".to_owned()),
                    (3, "~~~".to_owned()),
                    (4, "b".to_owned())
                ],
            }]
        );
        assert_eq!(document.fenced, (1..=5).collect());
    }

    #[test]
    fn indented_and_container_fences_distinguish_closed_from_eof_prefixes() {
        for unclosed in [
            "  ```bash\n  cmd\n  ",
            "   ```bash\n   cmd\n   ",
            "  ```bash\n  ",
            "```bash\ncmd\n   ",
            "> ```bash\n> cmd\n>",
            "> ~~~bash\n> cmd\n>   ",
            "> > ```bash\n> > cmd\n> > ",
            "- ```bash\n  cmd\n  ",
            "  ````bash\n  cmd\n  ```\n  ",
            "  ~~~bash\n  cmd\n  ```\n  ",
        ] {
            let document = Document::parse(unclosed);
            assert_eq!(document.fences.len(), 1, "{unclosed:?}");
            assert!(
                !document.fences[0].closed,
                "expected unclosed: {unclosed:?}"
            );
        }
        for closed in [
            "  ```bash\n  cmd\n  ```",
            "  ```bash\n  cmd\n  ```  ",
            "  ```bash\n  cmd\n  ````  \r\n",
            "  ```bash\n  ```",
            "   ~~~bash\n   cmd\n~~~",
            "> ```bash\n> cmd\n> ```",
            "> > ~~~bash\n> > cmd\n> > ~~~~  \n",
            "- ```bash\n  cmd\n  ```",
        ] {
            let document = Document::parse(closed);
            assert_eq!(document.fences.len(), 1, "{closed:?}");
            assert!(document.fences[0].closed, "expected closed: {closed:?}");
        }
    }

    #[test]
    fn links_skip_code_and_autolinks() {
        // A label matches its definition whatever its case; a definition no
        // link uses is read at its own line.
        let text = "[a](b.md#c) and `[x](y)` and [d](<e f.md> \"t\")\n![i](p.png) <https://x.org> [R]\n\n[r]: ref.md\n[u]: x.md\n";
        let document = Document::parse(text);
        let links: Vec<(usize, &str)> = document
            .links
            .iter()
            .map(|(line, target)| (*line, target.as_str()))
            .collect();
        assert_eq!(
            links,
            [
                (1, "b.md#c"),
                (1, "e f.md"),
                (2, "p.png"),
                (2, "ref.md"),
                (5, "x.md")
            ]
        );
    }

    #[test]
    fn inline_html_and_footnote_references_part_the_text() {
        let text = "| b.md<br>docs/a.md | <span>x.md</span>[^n] |\n| --- | --- |\n\n[^n]: t.md\n";
        let pieces: Vec<String> = Document::parse(text)
            .pieces
            .iter()
            .map(|piece| piece.text.split_whitespace().collect::<Vec<_>>().join(" "))
            .collect();
        assert_eq!(
            pieces,
            ["b.md <br> docs/a.md", "<span> x.md </span>", "t.md"]
        );
    }

    #[test]
    fn prose_pieces_join_wrapped_lines_and_keep_html() {
        let text = "See `docs/a.md` \"Post-Rika northern\ncrossing\" [link](t.md) `git\nshow x` text.\n\n<!-- house/x.md's\n\"Run checks\" -->\n\n```sh\nignored/path\n```\n";
        let pieces: Vec<(String, usize)> = Document::parse(text)
            .pieces
            .iter()
            .map(|piece| {
                (
                    piece.text.trim().to_owned(),
                    piece.line_at(piece.text.len() - 1),
                )
            })
            .collect();
        assert_eq!(
            pieces,
            [
                (
                    "See `docs/a.md` \"Post-Rika northern crossing\" link `git show x` text."
                        .to_owned(),
                    3
                ),
                ("<!-- house/x.md's \"Run checks\" -->".to_owned(), 6),
            ]
        );
    }

    #[test]
    fn table_rows_carry_their_first_cell() {
        let text = "| Date | What |\n| --- | --- |\n| 2026-01-02 | a |\n| `x` | b |\n";
        assert_eq!(
            Document::parse(text).first_cells().collect::<Vec<_>>(),
            [(1, "Date"), (3, "2026-01-02"), (4, "x")]
        );
    }

    fn cell(text: &str, code: &[&str], links: &[&str]) -> Cell {
        Cell {
            text: text.to_owned(),
            code: code.iter().map(|item| (*item).to_owned()).collect(),
            links: links.iter().map(|item| (*item).to_owned()).collect(),
        }
    }

    #[test]
    fn table_cells_carry_their_code_and_links() {
        let text = "Intro `a`.\n\n| A | B |\n| --- | :-: |\n| `x`, `y` z | [l](d.md#h) and [m][r] |\n\n[r]: e.md\n";
        let document = Document::parse(text);
        assert_eq!(
            document.tables,
            [Table {
                head: Row {
                    line: 3,
                    cells: vec![cell("A", &[], &[]), cell("B", &[], &[])],
                    excess: false,
                },
                rows: vec![Row {
                    line: 5,
                    cells: vec![
                        cell("x, y z", &["x", "y"], &[]),
                        cell("l and m", &[], &["d.md#h", "e.md"]),
                    ],
                    excess: false,
                }],
            }]
        );
        assert_eq!(
            document.code,
            [
                (1, "a".to_owned()),
                (5, "x".to_owned()),
                (5, "y".to_owned())
            ]
        );
    }

    #[test]
    fn a_short_row_keeps_its_cells_and_a_long_one_says_so() {
        // GitHub pads the short row and drops the long rows' third cells,
        // the empty one too; an empty cell the source writes, `||`
        // included, is still a cell.
        let text = "| A | B |\n| --- | --- |\n| a |\n| a | b | c |\n| a | b |   \n|| b |\n| a | b | |\n| a | b";
        let rows: Vec<(usize, usize, bool)> = Document::parse(text).tables[0]
            .rows
            .iter()
            .map(|row| (row.line, row.cells.len(), row.excess))
            .collect();
        assert_eq!(
            rows,
            [
                (3, 1, false),
                (4, 2, true),
                (5, 2, false),
                (6, 2, false),
                (7, 2, true),
                (8, 2, false)
            ]
        );
    }
}
