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

fn checkpoint(pane: &Pane, text: &str) -> NodeId {
	nodes(pane, ".sf-work-checkpoint")
		.into_iter()
		.find(|&el| pane.child_text(pane.child(el, "sf-work-row"), "sf-work-text") == text)
		.expect("named checkpoint")
}

fn checkpoint_labels(pane: &Pane) -> Vec<String> {
	nodes(pane, ".sf-work-checkpoint")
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
fn checkpoints_keep_thinking_batches_and_tool_details_independent() {
	let mut pane = Pane::new();
	pane.work = true;
	pane.main(&[
		thought("first", "**Checking files**\n\nRead the supplied files."),
		tool("a", "read", "done"),
		tool("b", "read", "done"),
		thought("second", "**Checking symbols**"),
		tool("c", "read", "done"),
		tool("failed", "bash", "error"),
		message("answer", "All checked."),
	]);
	assert!(checkpoint_labels(&pane).is_empty(), "closed work mounts no checkpoint children");
	pane.toggle_nested_work(nodes(&pane, ".sf-work-head")[0]);
	assert_eq!(checkpoint_labels(&pane), ["Checking files", "Checking symbols"]);
	assert!(labels(&pane).is_empty(), "opening work lists checkpoints, not thought timers");
	let first = checkpoint(&pane, "Checking files");
	let second = checkpoint(&pane, "Checking symbols");
	pane.toggle_nested_work(first);
	assert_eq!(labels(&pane), ["Thinking", "Read 2 files"]);
	assert!(pane.el("first.body").is_none(), "checkpoint thinking starts collapsed");
	assert!(pane.el("a.output").is_none(), "tool details start collapsed too");
	let thinking = row(&pane, "Thinking");
	pane.toggle_nested_work(thinking);
	assert!(pane.shown(pane.el("first.body").expect("supplied thought body")));
	let batch = row(&pane, "Read 2 files");
	let checkpoint_x = pane.app.ui.rect_now(first).raw().x;
	let thinking_x = pane.app.ui.rect_now(thinking).raw().x;
	let batch_x = pane.app.ui.rect_now(batch).raw().x;
	assert!(
		thinking_x > checkpoint_x && batch_x > checkpoint_x,
		"thinking and actions share a parent"
	);
	pane.toggle_nested_work(batch);
	assert!(pane.app.ui.rect_now(row(&pane, "Inspect a")).raw().x > batch_x);
	pane.toggle_nested_work(row(&pane, "Inspect a"));
	pane.toggle_nested_work(thinking);
	assert!(pane.el("first.body").is_none_or(|el| !pane.shown(el)));
	assert!(
		pane.shown(
			pane
				.el("a.output")
				.expect("folding thinking leaves tool details open")
		)
	);
	pane.toggle_nested_work(second);
	assert!(labels(&pane).ends_with(&[
		"Thinking".into(),
		"Inspect c".into(),
		"Inspect failed".into()
	]));
	assert!(pane.el("second.body").is_none(), "opening another checkpoint exposes no thinking");
	pane.toggle_nested_work(first);
	assert_eq!(labels(&pane), ["Thinking", "Inspect c", "Inspect failed"]);
	assert!(pane.el("a.output").is_none_or(|el| !pane.shown(el)));
	pane.toggle_nested_work(first);
	assert!(
		pane.shown(
			pane
				.el("a.output")
				.expect("tool choice survives checkpoint fold")
		)
	);
	assert!(
		pane.el("first.body").is_none_or(|el| !pane.shown(el)),
		"thinking's closed choice survives"
	);
	pane.toggle_nested_work(first);
	pane.toggle_nested_work(nodes(&pane, ".sf-work-head")[0]);
	pane.frame(json!([["reveal", "b", "start"]]));
	settle(&mut pane);
	assert!(
		pane.shown(
			pane
				.el("b.output")
				.expect("reveal opens run, checkpoint and batch")
		)
	);
	assert!(
		pane.el("first.body").is_none_or(|el| !pane.shown(el)),
		"revealing a tool opens no thinking"
	);
	assert!(
		pane
			.app
			.ui
			.has_class(checkpoint(&pane, "Checking symbols"), "open"),
		"sibling choice survives"
	);
	assert!(
		pane.shown(
			pane
				.el("answer.md")
				.expect("reply stays outside the work tree")
		)
	);
}

#[test]
fn adjacent_supplied_thoughts_cross_hidden_and_annotation_boundaries_as_one_checkpoint() {
	let mut pane = Pane::new();
	pane.work = true;
	let mut hidden = thought("hidden", "**Not a visible checkpoint**");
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
	assert_eq!(checkpoint_labels(&pane), ["Reviewing supplied files"]);
	assert!(labels(&pane).is_empty());
	pane.toggle_nested_work(checkpoint(&pane, "Reviewing supplied files"));
	assert_eq!(labels(&pane), ["Thinking", "Read 2 files"]);
	let thinking = row(&pane, "Thinking");
	assert_eq!(
		pane.child_text(pane.child(thinking, "sf-work-row"), "sf-work-time"),
		"2 thoughts · 2.0s"
	);
	pane.toggle_nested_work(thinking);
	for id in ["first.body", "more.body"] {
		assert!(pane.shown(pane.el(id).expect("the supplied chain opens together")));
	}
	assert!(pane.el("hidden.body").is_none_or(|el| !pane.shown(el)), "hidden source stays hidden");
	assert!(pane.el("a.output").is_none(), "thinking opens no tool output");
}

#[test]
fn checkpoint_titles_fall_back_to_the_first_tools_intent_and_trailing_thoughts_stay_direct() {
	let mut pane = Pane::new();
	pane.work = true;
	pane.main(&[
		thought("first", "A supplied summary without a heading."),
		tool("a", "read", "done"),
		thought("tail", "**No following action**"),
		thought("tail.more", "One more supplied section."),
		message("answer", "Done."),
	]);
	pane.toggle_nested_work(nodes(&pane, ".sf-work-head")[0]);
	assert_eq!(
		checkpoint_labels(&pane),
		["Inspect a"],
		"plain thought text is not invented into a title"
	);
	assert_eq!(labels(&pane), ["Thinking"], "the trailing chain is directly accessible");
	let thinking = row(&pane, "Thinking");
	assert_eq!(
		pane.child_text(pane.child(thinking, "sf-work-row"), "sf-work-time"),
		"2 thoughts · 2.0s"
	);
	pane.toggle_nested_work(thinking);
	for id in ["tail.body", "tail.more.body"] {
		assert!(pane.shown(pane.el(id).expect("trailing thought chain opens together")));
	}
	assert!(pane.el("first.body").is_none(), "the checkpoint remains independent");
	assert!(
		!pane
			.app
			.ui
			.has_class(checkpoint(&pane, "Inspect a"), "open")
	);
}

#[test]
fn folded_parents_count_failures_without_exposing_their_details() {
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
	let first = checkpoint(&pane, "Inspecting files");
	let second = checkpoint(&pane, "Updating files");
	assert_eq!(pane.child_text(pane.child(first, "sf-work-row"), "sf-work-failures"), "2 failed");
	assert_eq!(pane.child_text(pane.child(second, "sf-work-row"), "sf-work-failures"), "1 failed");
	assert_eq!(pane.child_text(pane.child(first, "sf-work-row"), "sf-work-meta"), "3 calls · 3.0s");
	assert!(labels(&pane).is_empty(), "failure summaries do not force open their checkpoints");
	pane.toggle_nested_work(first);
	assert_eq!(labels(&pane), ["Thinking", "Inspect failed.a", "Inspect ok", "Inspect failed.b"]);
	assert!(pane.el("failed.a.output").is_none(), "failure details still need their own disclosure");
	pane.toggle_nested_work(row(&pane, "Inspect failed.a"));
	assert!(
		pane.shown(
			pane
				.el("failed.a.output")
				.expect("the failed output remains inspectable")
		)
	);
	pane.toggle_nested_work(first);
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
	let first = checkpoint(&pane, "Inspecting files");
	assert_eq!(pane.child_text(pane.child(first, "sf-work-row"), "sf-work-failures"), "1 failed");
	assert!(!pane.app.ui.has_class(first, "open"), "count updates keep manual folds closed");
}

#[test]
fn live_checkpoints_follow_work_until_a_manual_choice_overrides_them() {
	let mut pane = Pane::new();
	pane.work = true;
	pane.main(&[thought("first", "**Inspecting files**"), tool("a", "read", "running")]);
	assert!(checkpoint_labels(&pane).is_empty(), "live work also starts behind the outer head");
	pane.toggle_nested_work(nodes(&pane, ".sf-work-head")[0]);
	assert!(
		pane
			.app
			.ui
			.has_class(checkpoint(&pane, "Inspecting files"), "open")
	);
	assert_eq!(labels(&pane), ["Thinking"], "the live tool is shown whole, not as a completed line");
	assert!(pane.shown(pane.el("a").expect("the current action is visible")));
	assert!(pane.el("first.body").is_none(), "live checkpoints do not auto-expand thinking");
	pane.frame(json!([
		["set", "a", {"status": "done"}],
		["add", "second", "main", null, thought("second", "**Updating files**")],
		["add", "b", "main", null, tool("b", "edit", "running")],
	]));
	settle(&mut pane);
	assert!(
		!pane
			.app
			.ui
			.has_class(checkpoint(&pane, "Inspecting files"), "open"),
		"moving on folds untouched work"
	);
	assert!(
		pane
			.app
			.ui
			.has_class(checkpoint(&pane, "Updating files"), "open"),
		"the new current checkpoint opens"
	);
	pane.toggle_nested_work(checkpoint(&pane, "Inspecting files"));
	pane.toggle_nested_work(checkpoint(&pane, "Updating files"));
	pane.frame(json!([
		["set", "b", {"status": "done"}],
		["add", "third", "main", null, thought("third", "**Checking results**")],
		["add", "c", "main", null, tool("c", "bash", "running")],
	]));
	settle(&mut pane);
	assert!(
		pane
			.app
			.ui
			.has_class(checkpoint(&pane, "Inspecting files"), "open"),
		"manual open survives moving on"
	);
	assert!(
		!pane
			.app
			.ui
			.has_class(checkpoint(&pane, "Updating files"), "open"),
		"manual close survives moving on"
	);
	assert!(
		pane
			.app
			.ui
			.has_class(checkpoint(&pane, "Checking results"), "open")
	);
	pane.frame(json!([
		["set", "c", {"status": "done"}],
		["add", "answer", "main", null, message("answer", "Done.")],
	]));
	settle(&mut pane);
	assert!(
		!pane
			.app
			.ui
			.has_class(checkpoint(&pane, "Checking results"), "open"),
		"finishing folds an untouched live checkpoint"
	);
	assert!(
		pane
			.app
			.ui
			.has_class(checkpoint(&pane, "Inspecting files"), "open"),
		"finishing keeps manual choices"
	);
}

#[test]
fn revealing_a_following_thought_opens_its_checkpoint_and_whole_thinking_chain() {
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
			.has_class(checkpoint(&pane, "Inspecting files"), "open")
	);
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
