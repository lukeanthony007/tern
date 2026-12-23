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
fn thoughts_own_following_actions_without_swallowing_the_next_thought_or_reply() {
	let mut pane = Pane::new();
	pane.work = true;
	let thought = |id: &str, text: &str| {
		json!({"id": id, "k": "col", "p": {"role": "omp.assistant"}, "c": [
			{"id": format!("{id}.thought"), "k": "section", "p": {
				"role": "omp.thinking", "head": format!("{id}.head"), "collapsible": true, "collapsed": true,
			}, "c": [
				{"id": format!("{id}.head"), "k": "text", "p": {"text": "Thought"}},
				{"id": format!("{id}.body"), "k": "md", "p": {"text": text}},
			]},
		]})
	};
	pane.main(&[
		thought("first", "**Checking files**\n\nRead the supplied files."),
		tool("a", "read", "done"),
		tool("b", "read", "done"),
		thought("second", "**Checking symbols**"),
		tool("c", "read", "done"),
		tool("failed", "bash", "error"),
		message("answer", "All checked."),
	]);
	pane.click(nodes(&pane, ".sf-work-head")[0]);
	settle(&mut pane);
	assert_eq!(labels(&pane), ["Thought", "Thought", "Inspect failed"]);
	let thoughts: Vec<_> = nodes(&pane, ".sf-work-line.thought");
	pane.click(thoughts[0]);
	settle(&mut pane);
	assert!(pane.shown(pane.el("first.body").expect("supplied thought body")));
	assert!(pane.el("second.body").is_none(), "only the selected thought opens");
	let batch = row(&pane, "Read 2 files");
	let first_x = pane.app.ui.rect_now(thoughts[0]).raw().x;
	let batch_x = pane.app.ui.rect_now(batch).raw().x;
	assert!(batch_x > first_x, "actions are nested under their thought");
	pane.click(batch);
	settle(&mut pane);
	assert!(pane.app.ui.rect_now(row(&pane, "Inspect a")).raw().x > batch_x);
	pane.click(row(&pane, "Inspect a"));
	settle(&mut pane);
	pane.click(thoughts[1]);
	settle(&mut pane);
	pane.click(thoughts[0]);
	settle(&mut pane);
	assert_eq!(labels(&pane), ["Thought", "Thought", "Inspect c", "Inspect failed"]);
	assert!(pane.el("a.output").is_none_or(|el| !pane.shown(el)));
	pane.click(thoughts[0]);
	settle(&mut pane);
	assert!(
		pane.shown(
			pane
				.el("a.output")
				.expect("tool choice survives parent fold")
		)
	);
	pane.click(thoughts[0]);
	settle(&mut pane);
	pane.frame(json!([["reveal", "b", "start"]]));
	settle(&mut pane);
	assert!(
		pane.shown(
			pane
				.el("b.output")
				.expect("reveal opens the owning thought")
		)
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
	pane.click(nodes(&pane, ".sf-work-head")[0]);
	settle(&mut pane);
	assert_eq!(labels(&pane), ["Ran 2 commands", "Inspect failed", "Read 2 files"]);
	assert!(pane.shown(pane.el("live").expect("live step mounted")));
	pane.click(nodes(&pane, ".sf-work-head")[0]);
	settle(&mut pane);
	assert!(
		labels(&pane).contains(&"Inspect failed".to_owned()),
		"failure stays visible in the live tail"
	);
	pane.frame(json!([
		["set", "live", {"status": "done"}],
		["add", "answer", "main", null, message("answer", "Finished with one failed command.")],
	]));
	settle(&mut pane);
	assert_eq!(
		labels(&pane),
		["Inspect failed"],
		"a failure never disappears behind completed work"
	);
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
