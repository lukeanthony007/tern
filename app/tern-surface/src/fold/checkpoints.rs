//! A checkpoint is a view over a contiguous range of steps, never a second
//! copy of the transcript. Its first thought anchors both disclosures.

use super::{
	Act, Cx, Document, EventKind, Format, Icon, Key, NodeId, Props, Step, Tag, UiDocument, bodies,
	chips, clock, deco, el_in, ended, refold, slot, tr, view,
};

#[derive(PartialEq)]
pub(super) struct Stage {
	pub(super) end: usize,
	title:          String,
	calls:          usize,
	failures:       usize,
	took:           Option<f64>,
}

/// Use only an explicit heading, never an arbitrary paragraph of thought text.
fn heading(text: &str) -> Option<&str> {
	let line = text.trim_start().lines().next()?.trim();
	let title = if let Some(bold) = line.strip_prefix("**") {
		bold.split_once("**")?.0
	} else {
		line
			.strip_prefix('#')?
			.trim_start_matches('#')
			.strip_prefix(' ')?
	};
	let title = title.trim().trim_end_matches(':');
	(!title.is_empty()).then_some(title)
}

fn purpose<'a>(doc: &'a Document, steps: &'a [Step]) -> Option<&'a str> {
	let (first, actions) = steps.split_first()?;
	first
		.bodies
		.iter()
		.find_map(|body| {
			let md = doc.get(&body.md)?;
			heading(Props(md.props()).str("text")?)
		})
		.or_else(|| {
			actions.iter().find_map(|s| match &s.act {
				Act::Call(c) => c.intent.as_deref(),
				_ => None,
			})
		})
		.or_else(|| {
			actions.iter().find_map(|s| match &s.act {
				Act::Call(c) => Some(c.title.as_str()),
				Act::Event(e) => Some(e.text.as_str()),
				Act::Thoughts => None,
			})
		})
}

/// Keep leading tools and a lone trailing thought directly accessible. A
/// repeated purpose continues its checkpoint without reordering any calls.
pub(super) fn group(doc: &Document, steps: &mut [Step]) {
	let mut start = 0;
	let mut previous: Option<usize> = None;
	while start < steps.len() {
		if !matches!(steps[start].act, Act::Thoughts) {
			start += 1;
			continue;
		}
		let (rails, count) = bodies(doc, &steps[start].ids);
		steps[start].bodies = rails;
		steps[start].thoughts = count;
		let mut end = start + 1;
		while end < steps.len() && !matches!(steps[end].act, Act::Thoughts) {
			end += 1;
		}
		if end > start + 1
			&& let Some(title) = purpose(doc, &steps[start..end])
		{
			let owner =
				previous.filter(|&i| steps[i].stage.as_ref().is_some_and(|s| s.title == title));
			if let Some(i) = owner {
				if let Some(stage) = &mut steps[i].stage {
					stage.end = end;
				}
			} else {
				steps[start].stage = Some(Box::new(Stage {
					end,
					title: title.to_owned(),
					calls: 0,
					failures: 0,
					took: None,
				}));
				previous = Some(start);
			}
			steps[start].nested = true;
		}
		start = end;
	}
	for i in 0..steps.len() {
		let Some(mut stage) = steps[i].stage.take() else {
			continue;
		};
		let range = &steps[i..stage.end];
		stage.calls = range
			.iter()
			.filter(|s| matches!(s.act, Act::Call(_)))
			.count();
		stage.failures = range.iter().map(Step::failures).sum();
		// Parallel calls overlap: prefer elapsed time to summed durations.
		let from = doc
			.get(&range[0].at)
			.and_then(|n| Props(n.props()).num("at"));
		stage.took = from
			.and_then(|from| {
				let to = range
					.iter()
					.filter_map(|s| ended(doc, s))
					.reduce(f64::max)?;
				(to > from).then_some(to - from)
			})
			.or_else(|| range.iter().filter_map(|s| s.took).reduce(|a, b| a + b));
		steps[i].stage = Some(stage);
	}
}

pub(super) fn meta(count: usize, noun: &str, took: Option<f64>) -> String {
	let mut label = match count {
		0 => String::new(),
		1 => format!("1 {noun}"),
		_ => format!("{count} {noun}s"),
	};
	if let Some(ms) = took {
		if !label.is_empty() {
			label.push_str(" · ");
		}
		label.push_str(&clock::format(ms, Format::Short));
	}
	label
}

pub(super) fn failures(ui: &mut UiDocument, el: NodeId, count: usize, aria: &mut String) {
	ui.toggle_class(el, "sf-hidden", count == 0);
	if count != 0 {
		let text = tr!("tape.failed_count", count = count);
		ui.set_text(el, &text);
		aria.push_str(", ");
		aria.push_str(&text);
	} else {
		ui.set_text(el, "");
	}
}

pub(super) struct StageLine {
	pub(super) el: NodeId,
	title:         NodeId,
	failures:      NodeId,
	meta:          NodeId,
}

impl StageLine {
	fn new(cx: &mut Cx<'_>, key: &str, id: &str) -> Self {
		let ui = &mut *cx.ui;
		let el = deco(ui, "sf-work-checkpoint");
		let row = el_in(ui, el, Tag::Div, "sf-work-row");
		let chev = el_in(ui, row, Tag::Span, "sf-chev");
		ui.set_attr(chev, "aria-hidden", "true");
		chips::set_icon(ui, chev, Some(Icon::Chev));
		let title = el_in(ui, row, Tag::Span, "sf-work-text");
		let failures = el_in(ui, row, Tag::Span, "sf-work-failures");
		let meta = el_in(ui, row, Tag::Span, "sf-work-meta");
		for kind in [EventKind::Click, EventKind::KeyDown] {
			let (key, id) = (key.to_owned(), id.to_owned());
			cx.on(el, kind, move |st, ui, ev| {
				if kind == EventKind::KeyDown && !matches!(ev.key, Some(Key::Enter | Key::Space)) {
					return;
				}
				ev.stop();
				ev.prevent();
				if kind == EventKind::Click && view::click_selected(ui) {
					return;
				}
				let Some(head) = st.transcript.folds.get_mut(&key) else {
					return;
				};
				let Some(i) = head.steps.iter().position(|step| step.ids[0] == id) else {
					return;
				};
				head
					.choices
					.insert(id.clone(), !head.projection.items[i].stage_open);
				head.moving = true;
				refold(ui, st, &key);
			});
		}
		Self { el, title, failures, meta }
	}

	pub(super) fn draw(&self, ui: &mut UiDocument, stage: &Stage, open: bool) {
		let meta = meta(stage.calls, "call", stage.took);
		ui.set_text(self.title, &stage.title);
		ui.set_text(self.meta, &meta);
		ui.toggle_class(self.meta, "sf-hidden", meta.is_empty());
		let mut aria = stage.title.clone();
		if !meta.is_empty() {
			aria.push_str(", ");
			aria.push_str(&meta);
		}
		failures(ui, self.failures, stage.failures, &mut aria);
		ui.set_attr(self.el, "aria-label", aria);
		ui.set_attr(self.el, "aria-expanded", if open { "true" } else { "false" });
		ui.toggle_class(self.el, "open", open);
	}
}

/// Register only anchors in the mounted transcript window. A click on the
/// outer head can then place its first checkpoint synchronously.
pub(super) fn mount(cx: &mut Cx<'_>, key: &str, region: NodeId) {
	let Some(head) = cx.st.transcript.folds.get(key) else {
		return;
	};
	if head.inline {
		return;
	}
	let mut missing = Vec::new();
	for step in &head.steps {
		if step.stage.is_some()
			&& !head.stages.contains_key(&step.ids[0])
			&& cx
				.st
				.nodes
				.get(&step.at)
				.is_some_and(|m| slot(cx.ui, m.el, region).is_some())
		{
			missing.push(step.ids[0].clone());
		}
	}
	for id in missing {
		let line = StageLine::new(cx, key, &id);
		if let Some(head) = cx.st.transcript.folds.get_mut(key) {
			head.stages.insert(id, line);
		}
	}
}
