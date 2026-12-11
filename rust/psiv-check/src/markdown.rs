//! Markdown as the checks read it, parsed by `pulldown-cmark` (CommonMark
//! with GitHub's tables, footnotes, strikethrough and task lists): headings
//! and their GitHub anchors, links, fenced blocks, table rows, and the prose
//! a reader sees.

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
    pub body: Vec<(usize, String)>,
}

/// A heading: its level, its rendered text and its line.
#[derive(Debug, Clone, PartialEq)]
pub struct Heading {
    pub level: usize,
    pub text: String,
    pub line: usize,
}

/// What a Markdown file holds, in document order.
#[derive(Debug, Default)]
pub struct Document {
    pub headings: Vec<Heading>,
    /// `(line, target)` of every link and image, and of every reference
    /// definition no link uses (at the definition's line), in line order.
    pub links: Vec<(usize, String)>,
    pub fences: Vec<Fence>,
    /// The line of every table row and the text of its first cell.
    pub rows: Vec<(usize, String)>,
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
        let mut fence: Option<(Fence, Range<usize>)> = None;
        let mut cell: Option<(usize, String)> = None;
        let mut first_cell = false;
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
                        body: Vec::new(),
                    };
                    fence = Some((opened, range));
                }
                Event::End(TagEnd::CodeBlock) if fence.is_some() => {
                    if let Some((done, range)) = fence.take() {
                        let last = line_of(range.end.saturating_sub(1).max(range.start));
                        document.fenced.extend(done.line..=last);
                        document.fences.push(done);
                    }
                }
                Event::Text(content) if fence.is_some() => {
                    if let Some((open, _)) = fence.as_mut() {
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
                Event::Start(Tag::TableRow | Tag::TableHead) => first_cell = true,
                Event::Start(Tag::TableCell) => {
                    flush(&mut piece, &mut document.pieces);
                    if first_cell {
                        cell = Some((line, String::new()));
                    }
                }
                Event::End(TagEnd::TableCell) => {
                    flush(&mut piece, &mut document.pieces);
                    if first_cell {
                        document.rows.extend(cell.take());
                        first_cell = false;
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
                        .for_each(|(_, open)| open.push_str(&content));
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
                    cell.iter_mut()
                        .for_each(|(_, open)| open.push_str(&content));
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
            Document::parse(text).rows,
            [
                (1, "Date".to_owned()),
                (3, "2026-01-02".to_owned()),
                (4, "x".to_owned())
            ]
        );
    }
}
