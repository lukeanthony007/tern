//! Read the same Markdown blocks as the transcript before speech is split
//! into passages. A passage can start in the middle of a code fence, and the
//! phone's selection preview no longer has the fence at all.

use stencil_markdown::{Block, Inline, Math, Options, parse, plain};
use stencil_term::{Document, Node};

/// The words of a visible assistant answer. `None` means no answer content;
/// an empty string means the answer was entirely visual.
pub fn spoken_reply(doc: &Document, answer: &Node) -> Option<String> {
	let mut prose = super::read_prose(doc, answer).peekable();
	prose.peek()?;
	let mut out = String::new();
	for node in prose {
		append_markdown(&mut out, node.text());
	}
	Some(out)
}

fn append_markdown(out: &mut String, source: &str) {
	let doc = parse(source, &Options { math: Math::Strict, ..Options::default() });
	append_blocks(out, &doc.blocks);
}

fn paragraph(out: &mut String, content: &[Inline<'_>]) {
	let words = plain(content);
	let text = words.trim();
	if text.chars().any(char::is_alphanumeric) {
		if !out.is_empty() {
			out.push_str("\n\n");
		}
		out.push_str(text);
	}
}

fn append_blocks(out: &mut String, blocks: &[Block<'_>]) {
	for block in blocks {
		match block {
			Block::Heading { content, .. } | Block::Paragraph(content) => paragraph(out, content),
			Block::Callout { title, .. } | Block::Details { summary: title, .. } => {
				paragraph(out, title)
			},
			Block::Tabs(panes) | Block::Columns(panes) | Block::Cards(panes) => {
				for pane in panes {
					paragraph(out, &pane.title);
					append_blocks(out, &pane.blocks);
				}
				continue;
			},
			_ => {},
		}
		// Recurse through lists, quotes and directives. Leaves other than
		// paragraphs and headings (including diagrams and code) stay silent.
		block.for_each_nested(&mut |children| append_blocks(out, children));
	}
}

#[cfg(test)]
mod tests {
	use super::append_markdown;

	#[test]
	fn visual_blocks_never_reach_the_passage_splitter() {
		let mut out = String::new();
		let code = "println!(\"Not prose.\");\n".repeat(500);
		append_markdown(&mut out, &format!("## Findings\n\n````rust\n{code}```\nMore code.\n````\n\n> ~~~mermaid\n> graph LR\n> A --> B\n> ~~~\n>\n> Use `start` to **resume**.\n\n    indented();\n\n- See [the guide](https://example.org/path).\n\n  ```diff\n  +code\n  ```\n\n```mermaid\nflowchart TD\nA --> B"));
		assert_eq!(out, "Findings\n\nUse start to resume.\n\nSee the guide.");
	}

	#[test]
	fn unfinished_fences_do_not_swallow_the_next_markdown_node() {
		let mut out = String::new();
		append_markdown(&mut out, "Before.\n\n~~~js\nfoo();\n");
		append_markdown(&mut out, "| Data |\n| --- |\n| 42 |\n\nAfter.");
		assert_eq!(out, "Before.\n\nAfter.");
	}
}
