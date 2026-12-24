//! Open Graph is discoverable through the phone's real search and Commands
//! palette. A staged remote host keeps these headless checks offline: the
//! launch stays queued on that host and never runs the user's graph program.

use stencil_harness::{Session, Viewport};
use stencil_window::Json;
use tern::{
	session::{
		Landing,
		hosts::{self, HostId, HostState},
	},
	view::{Tern, commands::Command, palette},
};

fn run(session: &mut Session<Tern>, line: &str) -> Option<Json> {
	let (result, _) = session.control(line);
	result.unwrap_or_else(|error| panic!("{line}: {error}"))
}

/// An existing split tab on an offline remote host, optionally in phone mode.
fn remote(session: &mut Session<Tern>, phone: bool) -> HostId {
	if phone {
		run(session, "phone");
	}
	let app = session.app();
	let host = app
		.session
		.stage_host("graph-test@127.0.0.1:1")
		.expect("stage an offline host");
	app.session.set_host_state(host, HostState::Connected);
	app.session
		.new_space_on(host, Some(String::from("Existing work")));
	app.render();
	run(session, "split right");
	run(session, "wait 600");
	host
}

fn assert_tappable(session: &mut Session<Tern>, selector: &str) {
	let ui = &session.app().ui;
	let nodes = ui.query_all(selector).expect("selector");
	let &[node] = nodes.as_slice() else {
		panic!("expected one {selector}, got {}", nodes.len());
	};
	let at = ui.rect_now(node).raw().center();
	assert!(
		ui.hit_test(at.x, at.y)
			.is_some_and(|hit| ui.inclusive_ancestors(hit).any(|ancestor| ancestor == node)),
		"{selector} is not tappable at {at:?}"
	);
}

#[test]
fn phone_search_finds_animus_and_opens_graph_without_splitting_existing_work() {
	let dir = tempfile::tempdir().expect("headless output");
	let mut session = Session::<Tern>::new(Vec::new()).expect("a GPU and a boot");
	let viewport = Viewport { width: 390.0, height: 844.0, scale: 2.0 };
	session
		.open("phone-graph", dir.path().to_path_buf(), viewport, false, "")
		.expect("tern boots");
	let host = remote(&mut session, true);
	let (space, old_tab, old_focus, old_command, old_layout, old_tabs, old_panes) = {
		let s = &mut session.app().session;
		s.nav.landing = Landing::Beside;
		let tab = s.tab().expect("the working tab");
		(
			s.space,
			tab.id,
			tab.focus,
			s.pane(tab.focus)
				.expect("the working program")
				.agent
				.command
				.clone(),
			tab.root.layout(tern::layout::FULL).0,
			s.tabs.len(),
			s.panes.len(),
		)
	};
	for line in ["click .ph-menu", "wait 600", "click .dw-search", "type Animus"] {
		run(&mut session, line);
	}
	let graph = ".dw-hit[aria-label='Open Graph']";
	assert_tappable(&mut session, graph);
	// Actions must retain it; Tabs must not misclassify it as a place.
	for line in ["click .dw-scope:nth-child(3)", "click .dw-scope:nth-child(2)"] {
		run(&mut session, line);
	}
	assert!(session.app().ui.query_all(graph).unwrap().is_empty());
	run(&mut session, "click .dw-scope:nth-child(3)");
	assert_tappable(&mut session, graph);
	run(&mut session, &format!("click {graph:?}"));

	let s = &session.app().session;
	assert_eq!(s.space, space, "the current session is unchanged");
	assert_eq!(s.current_host(), host);
	assert_eq!(s.tabs.len(), old_tabs + 1);
	assert_eq!(s.panes.len(), old_panes + 1);
	let previous = s
		.tabs
		.iter()
		.find(|tab| tab.id == old_tab)
		.expect("existing tab remains");
	assert_eq!(previous.focus, old_focus);
	assert_eq!(previous.root.layout(tern::layout::FULL).0, old_layout);
	assert_eq!(
		s.pane(old_focus)
			.expect("existing program remains")
			.agent
			.command,
		old_command
	);
	let tab = s.tab().expect("the new graph tab");
	assert_ne!(tab.id, old_tab);
	assert_eq!(tab.root.leaves(), [tab.focus]);
	assert_eq!(hosts::host_of(tab.focus), host, "the launch belongs to the remote host");
	assert_eq!(
		s.focused().unwrap().agent.command.as_deref(),
		Some("style animus map --viewer phone")
	);
	assert_eq!(s.nav.landing, Landing::Beside, "the phone's placement preference is preserved");
	assert!(session.app().ui.query_all(".dw-qi").unwrap().is_empty(), "selection dismisses search");
}

fn command_palette_graph(phone: bool, width: f32, expected: &str) {
	let dir = tempfile::tempdir().expect("headless output");
	let mut session = Session::<Tern>::new(Vec::new()).expect("a GPU and a boot");
	let viewport = Viewport { width, height: 844.0, scale: 1.0 };
	session
		.open("graph-commands", dir.path().to_path_buf(), viewport, false, "")
		.expect("tern boots");
	let host = remote(&mut session, phone);
	let (space, old_tab, old_layout, old_count) = {
		let s = &mut session.app().session;
		s.nav.landing = Landing::Over;
		let tab = s.tab().expect("working tab");
		(s.space, tab.id, tab.root.layout(tern::layout::FULL).0, s.tabs.len())
	};
	Command::ShowCommands.run(session.app());
	run(&mut session, "type \"Open Graph\"");
	assert_eq!(palette::scope(session.app()), palette::Scope::Commands);
	run(&mut session, "key Enter");

	let s = &session.app().session;
	assert_eq!(s.space, space);
	assert_eq!(s.tabs.len(), old_count + 1);
	let previous = s
		.tabs
		.iter()
		.find(|tab| tab.id == old_tab)
		.expect("existing tab remains");
	assert_eq!(previous.root.layout(tern::layout::FULL).0, old_layout);
	let graph = s.tab().expect("graph tab");
	assert_ne!(graph.id, old_tab);
	assert_eq!(graph.root.leaves(), [graph.focus]);
	assert_eq!(hosts::host_of(graph.focus), host);
	assert_eq!(s.focused().unwrap().agent.command.as_deref(), Some(expected));
	assert_eq!(s.nav.landing, Landing::Over, "a graph never lands over existing work");
	assert!(!palette::is_open(session.app()));
}

#[test]
fn the_phone_command_palette_launches_the_phone_graph_in_a_new_tab() {
	command_palette_graph(true, 390.0, "style animus map --viewer phone");
}

#[test]
fn a_wide_phone_client_keeps_touch_controls_in_the_desktop_layout() {
	command_palette_graph(true, 1180.0, "style animus map --viewer phone");
}

#[test]
fn the_desktop_command_palette_launches_the_desktop_graph_in_a_new_tab() {
	command_palette_graph(false, 1180.0, "style animus map --viewer desktop");
}
