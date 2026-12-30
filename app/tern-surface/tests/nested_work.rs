//! Nested work disclosures retain source order and hydrate only visible
//! details.

use serde_json::{Value, json};
use stencil_ui::{Key, NodeId};

use crate::support::Pane;

fn nodes(pane: &Pane, selector: &str) -> Vec<NodeId> {
	pane.app.ui.query_all(selector).expect("selector")
}

fn row(pane: &Pane, text: &str) -> NodeId {
	nodes(pane, ".sf-work-line")
		.into_iter()
		.find(|&el| pane.child_text(pane.child(el, "sf-work-row"), "sf-work-text") == text)
		.expect("work row")
}

fn labels(pane: &Pane) -> Vec<String> {
	nodes(pane, ".sf-work-line")
		.into_iter()
		.map(|el| pane.child_text(pane.child(el, "sf-work-row"), "sf-work-text"))
		.collect()
}

fn thought(id: &str, text: &str) -> Value {
	json!({"id": id, "k": "col", "p": {"role": "omp.assistant"}, "c": [
		{"id": format!("{id}.thought"), "k": "section", "p": {
			"role": "omp.thinking", "head": format!("{id}.head"),
			"collapsible": true, "collapsed": true, "took": 1_000,
		}, "c": [
			{"id": format!("{id}.head"), "k": "text", "p": {"text": "Thought"}},
			{"id": format!("{id}.body"), "k": "md", "p": {"text": text}},
		]},
	]})
}

impl Pane {
	fn toggle_nested_work(&mut self, el: NodeId) {
		let button = if self.app.ui.has_class(el, "sf-work-head") {
			self.child(el, "sf-work-label")
		} else {
			el
		};
		self.app.ui.focus(button);
		self.key(Key::Enter);
		settle(self);
	}
}

fn tool(id: &str, name: &str, status: &str) -> Value {
	json!({"id": id, "k": "tool", "p": {
		"name": name, "title": name, "intent": format!("Inspect {id}"), "status": status,
		"collapsible": true, "collapsed": true,
	}, "c": [{"id": format!("{id}.output"), "k": "text", "p": {"text": format!("Result for {id}")}}]})
}

fn message(id: &str, text: &str) -> Value {
	json!({"id": id, "k": "col", "p": {"role": "omp.assistant"}, "c": [
		{"id": format!("{id}.md"), "k": "md", "p": {"text": text}},
	]})
}

fn settle(pane: &mut Pane) {
	pane.sync();
	pane.pass(300.0);
}

#[test]
fn outer_work_folds_between_messages_and_batches_open_independently_of_tool_details() {
	let mut pane = Pane::new();
	pane.work = true;
	pane.main(&[
		message("commentary", "Checking the files."),
		tool("a", "read", "done"),
		tool("b", "read", "done"),
		message("reply", "The files agree."),
		tool("c", "edit", "done"),
		tool("d", "edit", "done"),
		message("answer", "Updated both files."),
	]);
	assert!(labels(&pane).is_empty(), "completed outer folds hide every child row");
	let heads = nodes(&pane, ".sf-work-head");
	assert_eq!(heads.len(), 2, "each message keeps its position between runs");
	for id in ["commentary.md", "reply.md", "answer.md"] {
		assert!(pane.shown(pane.el(id).expect("message remains mounted")));
	}
	pane.click(heads[0]);
	settle(&mut pane);
	assert_eq!(labels(&pane), ["Read 2 files"]);
	assert!(pane.el("a.output").is_none(), "a closed batch has no mounted tool details");
	let batch = row(&pane, "Read 2 files");
	pane.app.ui.focus(batch);
	pane.key(Key::Enter);
	settle(&mut pane);
	assert_eq!(labels(&pane), ["Read 2 files", "Inspect a", "Inspect b"]);
	assert!(pane.el("a.output").is_none(), "opening a batch only shows individual disclosures");
	pane.click(row(&pane, "Inspect a"));
	settle(&mut pane);
	let output = pane.el("a.output").expect("tool output hydrates on demand");
	assert!(pane.shown(output));
	assert!(pane.el("b.output").is_none(), "its sibling remains folded");
	pane.click(batch);
	settle(&mut pane);
	assert_eq!(labels(&pane), ["Read 2 files"]);
	pane.click(batch);
	settle(&mut pane);
	assert!(pane.shown(pane.el("a.output").expect("detail choice retained")));
	pane.click(heads[0]);
	settle(&mut pane);
	assert!(labels(&pane).is_empty());
	pane.click(heads[1]);
	settle(&mut pane);
	assert_eq!(labels(&pane), ["Edited 2 files"], "the other run has its own independent fold");
}

#[test]
fn leading_thoughts_show_whole_before_independent_batches_and_tool_details() {
	let mut pane = Pane::new();
	pane.work = true;
	pane.main(&[
		thought(
			"first",
			"**Checking files**\n\nRead the supplied files.\n\n**Comparing results**\n\nKeep every \
			 detail.",
		),
		tool("a", "read", "done"),
		tool("b", "read", "done"),
		thought("second", "**Checking symbols**\n\nInspect the remaining symbols."),
		tool("c", "read", "done"),
		tool("failed", "bash", "error"),
		message("answer", "All checked."),
	]);
	assert!(pane.el("first.body").is_none(), "closed work mounts no thought bodies");
	let head = nodes(&pane, ".sf-work-head")[0];
	pane.toggle_nested_work(head);
	assert!(
		nodes(&pane, ".sf-work-checkpoint").is_empty(),
		"no named layer separates text from actions"
	);
	assert_eq!(labels(&pane), ["Read 2 files", "Inspect c", "Inspect failed"]);
	for id in ["first", "second"] {
		let el = pane.el(id).expect("leading thought mounted");
		assert!(pane.app.ui.has_class(el, "sf-work-inline"));
		assert!(!pane.app.ui.has_class(el, "sf-work-line"));
		assert!(pane.shown(pane.el(&format!("{id}.body")).expect("full supplied body")));
	}
	let body = pane.el("first.body").expect("first body");
	let text = pane.app.ui.text_content(body);
	assert!(text.contains("Read the supplied files.") && text.contains("Keep every detail."));
	let steps = nodes(&pane, "[data-id='first.body'] .sf-step");
	assert_eq!(steps.len(), 2);
	assert!(
		steps
			.iter()
			.all(|&step| pane.app.ui.has_class(step, "sf-step-open"))
	);
	let batch = row(&pane, "Read 2 files");
	let first = pane.el("first").expect("first thought");
	let second = pane.el("second").expect("second thought");
	let first_box = pane.app.ui.rect_now(first).raw();
	let batch_box = pane.app.ui.rect_now(batch).raw();
	let second_box = pane.app.ui.rect_now(second).raw();
	assert!(batch_box.x > first_box.x, "actions are gently indented under their thought");
	assert!(batch_box.y + 0.5 >= first_box.bottom() && second_box.y + 0.5 >= batch_box.bottom());
	assert!(pane.el("a.output").is_none(), "inline thoughts open no tool details");
	pane.toggle_nested_work(batch);
	assert!(pane.app.ui.rect_now(row(&pane, "Inspect a")).raw().x > batch_box.x);
	pane.toggle_nested_work(row(&pane, "Inspect a"));
	pane.toggle_nested_work(row(&pane, "Inspect c"));
	assert!(pane.shown(pane.el("a.output").expect("first detail opened")));
	assert!(pane.shown(pane.el("c.output").expect("other thought's action opened")));
	pane.toggle_nested_work(batch);
	assert_eq!(labels(&pane), ["Read 2 files", "Inspect c", "Inspect failed"]);
	assert!(pane.shown(pane.el("c.output").expect("sibling detail stays open")));
	pane.toggle_nested_work(batch);
	assert!(pane.shown(pane.el("a.output").expect("batch retains detail choice")));
	pane.toggle_nested_work(head);
	assert!(labels(&pane).is_empty());
	assert!(pane.el("first.body").is_none_or(|el| !pane.shown(el)));
	pane.toggle_nested_work(head);
	assert!(pane.shown(pane.el("first.body").expect("opening restores the thought")));
	assert!(
		pane.shown(
			pane
				.el("a.output")
				.expect("outer fold retains detail choice")
		)
	);
	pane.toggle_nested_work(batch);
	pane.toggle_nested_work(head);
	pane.frame(json!([["reveal", "b", "start"]]));
	settle(&mut pane);
	assert!(pane.shown(pane.el("b.output").expect("reveal opens run and batch")));
	assert!(
		pane.shown(
			pane
				.el("first.body")
				.expect("leading thought follows outer disclosure")
		)
	);
	assert!(pane.shown(pane.el("c.output").expect("sibling detail choice survives")));
	assert!(
		pane.shown(
			pane
				.el("answer.md")
				.expect("reply stays outside the work tree")
		)
	);
}

#[test]
fn adjacent_supplied_thoughts_cross_hidden_and_annotation_boundaries_inline() {
	let mut pane = Pane::new();
	pane.work = true;
	let mut hidden = thought("hidden", "**Not a visible thought**");
	hidden["p"]["hidden"] = json!(true);
	pane.main(&[
		thought("first", "# Reviewing supplied files\n\nThe supplied summary."),
		hidden,
		json!({"id": "note", "k": "col", "c": [
			{"id": "note.text", "k": "text", "p": {
				"role": "omp.notice.ttsr", "text": "Rule applied",
			}},
		]}),
		thought("more", "**Checking the same files**"),
		tool("a", "read", "done"),
		tool("b", "read", "done"),
		message("answer", "Reviewed."),
	]);
	pane.toggle_nested_work(nodes(&pane, ".sf-work-head")[0]);
	assert_eq!(labels(&pane), ["Read 2 files"]);
	for (id, supplied) in
		[("first.body", "The supplied summary."), ("more.body", "Checking the same files")]
	{
		let body = pane.el(id).expect("the supplied chain opens together");
		assert!(pane.shown(body));
		assert!(pane.app.ui.text_content(body).contains(supplied), "every supplied section reads");
	}
	let first = pane
		.app
		.ui
		.rect_now(pane.el("first.body").expect("first body"))
		.raw();
	let more = pane
		.app
		.ui
		.rect_now(pane.el("more.body").expect("following body"))
		.raw();
	let batch = pane.app.ui.rect_now(row(&pane, "Read 2 files")).raw();
	assert!(
		more.y + 0.5 >= first.bottom() && batch.y + 0.5 >= more.bottom(),
		"source order stays intact"
	);
	assert!(pane.el("hidden.body").is_none_or(|el| !pane.shown(el)), "hidden source stays hidden");
	assert!(pane.el("a.output").is_none(), "thinking opens no tool output");
}

#[test]
fn plain_leading_text_reads_whole_and_trailing_thoughts_keep_their_disclosure() {
	let mut pane = Pane::new();
	pane.work = true;
	pane.main(&[
		thought("first", "A supplied summary without a heading.\n\nEvery paragraph remains visible."),
		tool("a", "read", "done"),
		thought("tail", "**No following action**"),
		thought("tail.more", "One more supplied section."),
		message("answer", "Done."),
	]);
	pane.toggle_nested_work(nodes(&pane, ".sf-work-head")[0]);
	assert_eq!(labels(&pane), ["Inspect a", "Thinking"]);
	let first = pane
		.el("first.body")
		.expect("plain leading text reads without a made-up title");
	assert!(pane.shown(first));
	let text = pane.app.ui.text_content(first);
	assert!(text.contains("A supplied summary without a heading."));
	assert!(text.contains("Every paragraph remains visible."));
	assert!(pane.el("tail.body").is_none_or(|el| !pane.shown(el)));
	let thinking = row(&pane, "Thinking");
	assert_eq!(
		pane.child_text(pane.child(thinking, "sf-work-row"), "sf-work-time"),
		"2 thoughts · 2.0s"
	);
	pane.toggle_nested_work(thinking);
	for id in ["tail.body", "tail.more.body"] {
		assert!(pane.shown(pane.el(id).expect("trailing thought chain opens together")));
	}
	pane.toggle_nested_work(thinking);
	assert!(!pane.app.ui.has_class(thinking, "open"));
	// The second reply leaves the window before the lead's exit finishes.
	pane.pass(300.0);
	for id in ["tail", "tail.more", "tail.body", "tail.more.body"] {
		assert!(pane.el(id).is_none_or(|el| !pane.shown(el)), "{id} folds with its chain");
	}
	assert!(pane.shown(first), "folding the trailing chain leaves leading text visible");
	assert!(pane.el("a.output").is_none(), "thoughts open no action details");
}

#[test]
fn a_leading_thought_without_a_body_invents_no_text() {
	let mut pane = Pane::new();
	pane.work = true;
	let mut empty = thought("empty", "");
	empty["c"][0]["c"]
		.as_array_mut()
		.expect("thought children")
		.truncate(1);
	pane.main(&[empty, tool("a", "read", "done"), message("answer", "Done.")]);
	pane.toggle_nested_work(nodes(&pane, ".sf-work-head")[0]);
	assert_eq!(labels(&pane), ["Inspect a"], "no synthetic Thinking row");
	assert!(pane.el("empty.body").is_none(), "no body is manufactured");
	assert!(nodes(&pane, ".sf-step").is_empty(), "no thought text is invented");
	pane.toggle_nested_work(row(&pane, "Inspect a"));
	assert!(
		pane.shown(
			pane
				.el("a.output")
				.expect("the action is still inspectable")
		)
	);
}

#[test]
fn the_outer_fold_counts_failures_without_exposing_their_details() {
	let mut pane = Pane::new();
	pane.work = true;
	let mut failed = tool("failed.a", "read", "error");
	failed["p"]["took"] = json!(2_000);
	pane.main(&[
		thought("first", "**Inspecting files**"),
		failed,
		tool("ok", "read", "done"),
		tool("failed.b", "bash", "error"),
		thought("second", "**Updating files**"),
		tool("failed.c", "edit", "error"),
		message("answer", "Three actions failed."),
	]);
	let head = nodes(&pane, ".sf-work-head")[0];
	assert_eq!(pane.child_text(head, "sf-work-failures"), "3 failed");
	assert!(labels(&pane).is_empty());
	pane.toggle_nested_work(head);
	assert_eq!(labels(&pane), [
		"Inspect failed.a",
		"Inspect ok",
		"Inspect failed.b",
		"Inspect failed.c"
	]);
	for id in ["first.body", "second.body"] {
		assert!(
			pane.shown(
				pane
					.el(id)
					.expect("leading text reads before failed actions")
			)
		);
	}
	assert!(pane.el("failed.a.output").is_none(), "failure details still need their own disclosure");
	pane.toggle_nested_work(row(&pane, "Inspect failed.a"));
	assert!(
		pane.shown(
			pane
				.el("failed.a.output")
				.expect("the failed output remains inspectable")
		)
	);
	pane.toggle_nested_work(head);
	assert_eq!(
		pane.child_text(head, "sf-work-failures"),
		"3 failed",
		"folding changes no failure count"
	);
	pane.frame(json!([["set", "failed.b", {"status": "done"}]]));
	settle(&mut pane);
	assert_eq!(
		pane.child_text(head, "sf-work-failures"),
		"2 failed",
		"the closed run reflects the latest status"
	);
	assert!(!pane.app.ui.has_class(head, "open"), "count updates keep the manual fold closed");
	assert!(labels(&pane).is_empty(), "status updates expose no failed details");
	pane.toggle_nested_work(head);
	assert!(
		pane.shown(
			pane
				.el("failed.a.output")
				.expect("inspected failure choice survives")
		)
	);
}

#[test]
fn live_actions_keep_their_leading_text_and_manual_detail_choices() {
	let mut pane = Pane::new();
	pane.work = true;
	pane.main(&[thought("first", "**Inspecting files**"), tool("a", "read", "running")]);
	assert!(pane.el("first.body").is_none(), "live work starts behind the outer head");
	let head = nodes(&pane, ".sf-work-head")[0];
	pane.toggle_nested_work(head);
	assert!(labels(&pane).is_empty(), "the live tool shows whole, not as a completed line");
	assert!(pane.shown(pane.el("a").expect("the current action is visible")));
	assert!(
		pane.shown(
			pane
				.el("first.body")
				.expect("leading text is immediately visible")
		)
	);
	pane.frame(json!([
		["set", "a", {"status": "done"}],
		["add", "second", "main", null, thought("second", "**Updating files**")],
		["add", "b", "main", null, tool("b", "edit", "running")],
	]));
	settle(&mut pane);
	assert_eq!(labels(&pane), ["Inspect a"]);
	for id in ["first.body", "second.body"] {
		assert!(pane.shown(pane.el(id).expect("moving on keeps every leading thought")));
	}
	pane.toggle_nested_work(row(&pane, "Inspect a"));
	pane.frame(json!([
		["set", "b", {"status": "done"}],
		["add", "third", "main", null, thought("third", "**Checking results**")],
		["add", "c", "main", null, tool("c", "bash", "running")],
	]));
	settle(&mut pane);
	assert_eq!(labels(&pane), ["Inspect a", "Inspect b"]);
	assert!(pane.shown(pane.el("a.output").expect("manual open survives moving on")));
	assert!(pane.el("b.output").is_none(), "untouched action details stay closed");
	pane.toggle_nested_work(row(&pane, "Inspect b"));
	pane.toggle_nested_work(row(&pane, "Inspect b"));
	pane.frame(json!([
		["set", "c", {"status": "done"}],
		["add", "answer", "main", null, message("answer", "Done.")],
	]));
	settle(&mut pane);
	assert_eq!(labels(&pane), ["Inspect a", "Inspect b", "Inspect c"]);
	assert!(
		pane.shown(
			pane
				.el("a.output")
				.expect("finishing preserves manual open")
		)
	);
	assert!(pane.el("b.output").is_none_or(|el| !pane.shown(el)), "manual close survives");
	assert!(
		pane.shown(
			pane
				.el("third.body")
				.expect("finished leading text remains visible")
		)
	);
	pane.toggle_nested_work(head);
	pane.frame(json!([["set", "c", {"status": "error"}]]));
	settle(&mut pane);
	assert!(labels(&pane).is_empty(), "updates respect the closed outer fold");
	assert!(pane.el("third.body").is_none_or(|el| !pane.shown(el)));
	pane.toggle_nested_work(head);
	assert!(
		pane.shown(
			pane
				.el("a.output")
				.expect("reopening restores the chosen detail")
		)
	);
	assert!(pane.el("b.output").is_none_or(|el| !pane.shown(el)));
}

#[test]
fn revealing_a_following_thought_opens_the_outer_work_and_whole_chain() {
	let mut pane = Pane::new();
	pane.work = true;
	pane.main(&[
		thought("first", "**Inspecting files**"),
		thought("more", "Another supplied section."),
		tool("a", "read", "done"),
		message("answer", "Done."),
	]);
	pane.frame(json!([["reveal", "more.body", "start"]]));
	settle(&mut pane);
	assert!(
		pane
			.app
			.ui
			.has_class(nodes(&pane, ".sf-work-head")[0], "open")
	);
	assert_eq!(labels(&pane), ["Inspect a"], "revealing a thought adds no synthetic disclosure");
	for id in ["first.body", "more.body"] {
		assert!(
			pane.shown(
				pane
					.el(id)
					.expect("revealing a follower opens the complete chain")
			)
		);
	}
	assert!(pane.el("a.output").is_none(), "revealing thinking opens no action details");
}

#[test]
fn similar_tools_never_batch_across_failures_live_steps_or_different_verbs() {
	let mut pane = Pane::new();
	pane.work = true;
	pane.main(&[
		tool("a", "bash", "done"),
		tool("b", "eval", "done"),
		tool("failed", "bash", "error"),
		tool("c", "read", "done"),
		tool("d", "read", "done"),
		tool("live", "read", "running"),
	]);
	assert!(labels(&pane).is_empty(), "a closed live run hides failures and recent steps too");
	assert!(pane.el("live").is_none_or(|el| !pane.shown(el)), "live tools stay under the head");
	pane.click(nodes(&pane, ".sf-work-head")[0]);
	settle(&mut pane);
	assert_eq!(labels(&pane), ["Ran 2 commands", "Inspect failed", "Read 2 files"]);
	assert!(pane.shown(pane.el("live").expect("live step mounted")));
	pane.click(nodes(&pane, ".sf-work-head")[0]);
	settle(&mut pane);
	assert!(labels(&pane).is_empty(), "closing work hides the failure with the live tail");
	assert!(pane.el("live").is_none_or(|el| !pane.shown(el)));
	pane.frame(json!([
		["set", "live", {"status": "done"}],
		["add", "answer", "main", null, message("answer", "Finished with one failed command.")],
	]));
	settle(&mut pane);
	assert!(labels(&pane).is_empty(), "finishing a closed run reveals no failed step");
	pane.click(nodes(&pane, ".sf-work-head")[0]);
	settle(&mut pane);
	assert!(
		labels(&pane).contains(&"Inspect failed".to_owned()),
		"opening completed work still exposes the failure"
	);
	pane.click(row(&pane, "Inspect failed"));
	settle(&mut pane);
	assert!(pane.shown(pane.el("failed.output").expect("failure details retained")));
}

#[test]
fn a_closed_run_keeps_pending_running_and_failed_updates_under_one_keyboard_disclosure() {
	let mut pane = Pane::new();
	pane.work = true;
	pane.main(&[tool("job", "bash", "pending")]);
	let head = nodes(&pane, ".sf-work-head")[0];
	let label = pane.child(head, "sf-work-label");
	for status in ["pending", "running", "error"] {
		pane.frame(json!([
			["set", "job", {"status": status}],
			["set", "job.output", {"text": format!("Job is {status}")}],
		]));
		settle(&mut pane);
		assert_eq!(nodes(&pane, ".sf-work-head"), [head], "updates keep one stable head");
		assert!(labels(&pane).is_empty(), "{status} adds no row outside closed work");
		assert!(pane.el("job.output").is_none(), "{status} hydrates no hidden output");
	}
	pane.frame(json!([["add", "answer", "main", null, message("answer", "The job failed.")]]));
	settle(&mut pane);
	assert!(labels(&pane).is_empty(), "the finished answer leaves the failed job closed");
	pane.app.ui.focus(label);
	pane.key(Key::Space);
	settle(&mut pane);
	assert_eq!(labels(&pane), ["Inspect job"]);
	pane.click(row(&pane, "Inspect job"));
	settle(&mut pane);
	let output = pane
		.el("job.output")
		.expect("opening restores the latest output");
	assert_eq!(pane.app.ui.text_content(output), "Job is error");
	pane.app.ui.focus(label);
	pane.key(Key::Enter);
	settle(&mut pane);
	assert!(labels(&pane).is_empty());
	assert!(
		pane.el("job.output").is_none_or(|el| !pane.shown(el)),
		"closing also hides inspected failure details"
	);
	pane.app.ui.focus(label);
	pane.key(Key::Enter);
	settle(&mut pane);
	assert!(pane.shown(pane.el("job.output").expect("the detail choice survives")));
}

#[test]
fn disabling_fold_work_restores_a_live_tools_existing_details() {
	let mut pane = Pane::new();
	pane.work = true;
	pane.main(&[tool("job", "bash", "running")]);
	assert!(pane.el("job.output").is_none());
	pane.work = false;
	settle(&mut pane);
	assert!(nodes(&pane, ".sf-work-head").is_empty());
	let job = pane.el("job").expect("unfolded live tool");
	let head = pane.child(job, "sf-tool-head");
	pane.click(head);
	settle(&mut pane);
	assert!(
		pane.shown(
			pane
				.el("job.output")
				.expect("ordinary tool details remain inspectable")
		)
	);
	pane.work = true;
	settle(&mut pane);
	assert_eq!(nodes(&pane, ".sf-work-head").len(), 1);
	assert!(labels(&pane).is_empty());
	assert!(pane.el("job.output").is_none_or(|el| !pane.shown(el)));
}

#[test]
fn reveal_opens_both_outer_work_and_the_batch_containing_the_selected_tool() {
	let mut pane = Pane::new();
	pane.work = true;
	pane.main(&[tool("a", "read", "done"), tool("b", "read", "done"), message("answer", "Done.")]);
	pane.frame(json!([["reveal", "b", "start"]]));
	settle(&mut pane);
	assert_eq!(labels(&pane), ["Read 2 files", "Inspect a", "Inspect b"]);
	assert!(pane.shown(pane.el("b.output").expect("revealed tool output")));
	assert!(pane.el("a.output").is_none());
}

#[test]
fn a_large_closed_batch_keeps_later_messages_in_the_first_virtual_window() {
	let mut pane = Pane::new();
	pane.work = true;
	pane.view.pace(true);
	let mut blocks: Vec<_> = (0..200)
		.map(|i| tool(&format!("read{i}"), "read", "done"))
		.collect();
	blocks.push(message("answer", "All files read."));
	pane.clip(300.0);
	pane.main(&blocks);
	assert!(pane.el("answer.md").is_some(), "closed work does not consume the mount budget");
	assert!(pane.el("read100").is_none());
	pane.click(nodes(&pane, ".sf-work-head")[0]);
	settle(&mut pane);
	assert_eq!(labels(&pane), ["Read 200 files"]);
	assert!(pane.el("read100").is_none(), "closed inner batches keep source items virtualized");
	assert!(pane.el("answer.md").is_some());
	assert!(pane.app.ui.items_len(pane.region()) < 10);
}
