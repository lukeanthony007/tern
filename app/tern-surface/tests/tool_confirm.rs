//! A tool waiting for approval (`status:"ask"`): its buttons send `action`
//! events, the scope picked rides along, and a closed surface sends nothing.

use serde_json::{Value, json};
use stencil_ui::NodeId;
use tern_surface::Output;

use crate::support::{Pane, apc};

/// Puts `nodes` in `main`.
fn main(pane: &mut Pane, nodes: &[Value]) {
	pane.frame(json!([["add", "main", "s1", null, {"id": "main", "k": "col", "c": nodes}]]));
	pane.sync();
}

/// The events queued since the last take.
fn events(pane: &mut Pane) -> Vec<Value> {
	pane
		.view
		.take()
		.into_iter()
		.filter_map(|out| match out {
			Output::Event(ev) => Some(ev),
			_ => None,
		})
		.collect()
}

/// A bash call asking in look `confirm` with `ask`.
fn asking(confirm: &str, ask: Value) -> Value {
	json!({"id": "t", "k": "tool", "p": {
		"name": "bash", "title": "Run", "target": "rm -rf dist", "targetKind": "command",
		"status": "ask", "confirm": confirm, "ask": ask,
	}})
}

/// The panel's buttons (in order) and scope radios of tool `t`.
fn parts(pane: &Pane) -> (Vec<NodeId>, Vec<NodeId>) {
	let ui = &pane.app.ui;
	let panel = pane.child(pane.el("t").expect("tool"), "sf-tool-ask");
	let (mut buttons, mut radios, mut stack) = (Vec::new(), Vec::new(), vec![panel]);
	let mut found = Vec::new();
	while let Some(n) = stack.pop() {
		found.push(n);
		stack.extend(ui.children(n).iter().rev().copied());
	}
	for n in found {
		if ui.has_class(n, "sf-tool-ask-btn") {
			buttons.push(n);
		} else if ui.has_class(n, "sf-tool-scope") {
			radios.push(n);
		}
	}
	(buttons, radios)
}

#[test]
fn card_buttons_send_deny_always_and_allow() {
	let mut pane = Pane::new();
	main(&mut pane, &[asking("card", json!({"scope": "once"}))]);
	let (buttons, radios) = parts(&pane);
	assert_eq!(buttons.len(), 3, "Deny, Always, Allow");
	assert!(radios.is_empty());
	for (b, act) in buttons.into_iter().zip(["deny", "always", "allow"]) {
		pane.click(b);
		pane.sync();
		assert_eq!(events(&mut pane), [
			json!({"ev": "action", "id": "t", "act": act, "value": "once", "sf": "s1"})
		]);
	}
}

#[test]
fn a_tool_approval_stays_actionable_outside_closed_work_until_it_starts_running() {
	let mut pane = Pane::new();
	pane.work = true;
	main(&mut pane, &[
		json!({"id": "previous", "k": "tool", "p": {
			"name": "read", "title": "Read", "status": "done",
		}}),
		asking("strip", json!({})),
	]);
	let (buttons, _) = parts(&pane);
	assert_eq!(buttons.len(), 2);
	assert!(buttons.iter().all(|&button| pane.shown(button)), "approval remains visible");
	assert!(
		pane
			.app
			.ui
			.query_all(".sf-work-line")
			.expect("selector")
			.is_empty(),
		"the preceding work still stays closed"
	);
	events(&mut pane);
	pane.click(buttons[1]);
	pane.sync();
	assert_eq!(events(&mut pane), [json!({
		"ev": "action", "id": "t", "act": "allow", "sf": "s1",
	})]);

	pane.frame(json!([["set", "t", {"status": "running", "ask": null}]]));
	pane.sync();
	pane.pass(300.0);
	let heads = pane.app.ui.query_all(".sf-work-head").expect("selector");
	assert_eq!(heads.len(), 1, "the approved call joins the preceding work run");
	assert!(
		pane
			.app
			.ui
			.query_all(".sf-tool-ask-btn")
			.expect("selector")
			.is_empty(),
		"resolved approval controls are gone"
	);
	assert!(
		pane
			.app
			.ui
			.query_all(".sf-work-line")
			.expect("selector")
			.is_empty(),
		"the newly running tool does not expose work rows"
	);
	assert!(
		pane.el("t").is_none_or(|el| !pane.shown(el)),
		"the approved tool now stays under the closed work head"
	);
	pane.click(heads[0]);
	pane.sync();
	pane.pass(300.0);
	assert!(
		pane.shown(
			pane
				.el("t")
				.expect("opening work restores the running tool")
		)
	);
}

#[test]
fn strip_without_a_scope_sends_bare_actions() {
	let mut pane = Pane::new();
	main(&mut pane, &[asking("strip", json!({}))]);
	let (buttons, _) = parts(&pane);
	assert_eq!(buttons.len(), 2, "Deny, Allow");
	pane.click(buttons[1]);
	pane.sync();
	assert_eq!(events(&mut pane), [json!({"ev": "action", "id": "t", "act": "allow", "sf": "s1"})]);
}

#[test]
fn the_picked_scope_rides_on_allow_until_the_program_sets_another() {
	let mut pane = Pane::new();
	let scopes = json!([
		{"id": "once", "label": "Only this time"},
		{"id": "session", "label": "For this session"},
		{"id": "repo", "label": "Always, in this repo"},
	]);
	main(&mut pane, &[asking("scopes", json!({"scopes": scopes}))]);
	let (buttons, radios) = parts(&pane);
	assert_eq!(radios.len(), 3);
	let checked = |pane: &Pane, r: NodeId| pane.app.ui.has_class(r, "on");
	assert!(checked(&pane, radios[0]), "the first scope by default");
	pane.click(radios[2]);
	assert!(checked(&pane, radios[2]) && !checked(&pane, radios[0]), "picked at once");
	pane.sync();
	assert!(events(&mut pane).is_empty(), "picking a scope tells the program nothing");
	pane.click(buttons[1]);
	pane.sync();
	assert_eq!(events(&mut pane), [
		json!({"ev": "action", "id": "t", "act": "allow", "value": "repo", "sf": "s1"})
	]);
	// The program's new scope wins over the local pick.
	pane.frame(json!([["set", "t", {"ask": {"scopes": scopes, "scope": "session"}}]]));
	pane.sync();
	let (buttons, radios) = parts(&pane);
	assert!(checked(&pane, radios[1]));
	pane.click(buttons[0]);
	pane.sync();
	assert_eq!(events(&mut pane), [
		json!({"ev": "action", "id": "t", "act": "deny", "value": "session", "sf": "s1"})
	]);
}

#[test]
fn a_surface_that_does_not_listen_sends_nothing() {
	let mut pane = Pane::new();
	pane
		.screen
		.feed(&apc("o", &json!({"id": "q", "mode": "inline", "listen": false})));
	pane.screen.feed(&apc(
		"f",
		&json!({"sf": "q", "s": 1, "ops": [
			["add", "main", "q", null, {"id": "main", "k": "col", "c": [asking("scopes", json!({}))]}],
		]}),
	));
	pane.sync();
	let (buttons, radios) = parts(&pane);
	pane.click(radios[1]);
	assert!(pane.app.ui.has_class(radios[0], "on"), "no local flip");
	pane.click(buttons[1]);
	pane.sync();
	assert!(events(&mut pane).is_empty());
}
