//! A context menu is about the pressed agent, not the current tab.

use stencil_harness::{Session, Viewport};
use tern::view::{Tern, picker};

fn run(session: &mut Session<Tern>, line: &str) {
	session
		.control(line)
		.0
		.unwrap_or_else(|e| panic!("{line}: {e}"));
}

fn desktop(menus: serde_json::Value) -> String {
	let surfaces = serde_json::json!([{"kind":"desktop","frame":{
		"top":6,"thickness":32,"gap":12,"bar_inset":4,"icon":16,"controls":28,
		"shade":20,"block_shade":26,"end":["inbox","search","settings","sidebarRight"],
		"left":{"width":201,"window":true,"visible":true,"active":"tabs","views":["tabs","sessions"]},
		"right":{"width":240,"window":false,"visible":true,"active":"agents","views":["agents","inbox"]},
		"sidebarMenus":menus
	}}]);
	format!("surfaces {surfaces}")
}

#[test]
fn new_workspace_picks_a_folder_before_starting_an_agent_in_the_current_session() {
	let dir = tempfile::tempdir().expect("shots");
	let projects = dir.path().join("projects");
	let chosen = projects.join("style");
	std::fs::create_dir_all(&chosen).unwrap();
	std::fs::write(projects.join("style.txt"), "").unwrap();
	let mut session = Session::<Tern>::new(Vec::new()).expect("a GPU and a boot");
	let viewport = Viewport { width: 1200.0, height: 750.0, scale: 1.0 };
	session
		.open("workspace", dir.path().to_owned(), viewport, false, "")
		.expect("tern boots");
	run(&mut session, "ready");
	run(&mut session, "layout tiles");
	let config = desktop(serde_json::json!({"agents":[["newWorkspace"]]}));
	run(&mut session, &config);
	run(&mut session, "wait 300");
	let s = &mut session.app().session;
	s.settings.start_folder = projects.to_string_lossy().into_owned();
	s.settings.agent_command = String::from("cat");
	let space = s.space;
	let original = s.focus_id();
	let tabs = s.tabs.len();
	let spaces = s.spaces.len();

	run(&mut session, r#"click ".ws-ag-foot .su-button""#);
	run(&mut session, "wait 250");
	let state = picker::state(session.app()).expect("folder picker");
	assert_eq!(state["mode"], "new-workspace");
	assert_eq!(state["dir"], tern::session::display_path(&projects));
	assert_eq!(session.app().session.tabs.len(), tabs);
	run(&mut session, "key Escape");
	run(&mut session, "wait 250");
	assert!(!picker::is_open(session.app()));
	let s = &session.app().session;
	assert_eq!(
		(s.space, s.spaces.len(), s.tabs.len(), s.focus_id()),
		(space, spaces, tabs, original)
	);

	run(&mut session, r#"click ".ws-ag-foot" right"#);
	run(&mut session, r#"click ".pop > .mi""#);
	run(&mut session, "wait 250");
	assert_eq!(picker::state(session.app()).unwrap()["mode"], "new-workspace");
	run(&mut session, r#"type "style""#);
	run(&mut session, "wait 250");
	assert_eq!(picker::state(session.app()).unwrap()["rows"], 1, "folders only");
	run(&mut session, "key Enter");
	run(&mut session, "wait 350");
	assert!(!picker::is_open(session.app()));
	let s = &session.app().session;
	assert_eq!((s.space, s.spaces.len(), s.tabs.len()), (space, spaces, tabs + 1));
	assert_ne!(s.focus_id(), original);
	let pane = s.focused().expect("new tab");
	assert!(pane.is_agent());
	assert_eq!(pane.agent.command.as_deref(), Some("cat"));
	assert_eq!(pane.dir.path, chosen);

	// Merely adding another machine used to append a host suffix to local
	// folders too.
	run(&mut session, "remote loopback me@devbox");
	run(&mut session, "wait 300");
	let app = session.app();
	assert!(app.session.spans_hosts());
	let heading = app.ui.query_all(".ws-ag-head span").unwrap()[0];
	assert_eq!(app.ui.text_content(heading), "style");
}

#[test]
fn background_menu_and_folder_actions_do_not_switch_tabs_until_open() {
	let dir = tempfile::tempdir().expect("shots");
	let mut session = Session::<Tern>::new(Vec::new()).expect("a GPU and a boot");
	let viewport = Viewport { width: 1200.0, height: 750.0, scale: 1.0 };
	session
		.open("agent-menu", dir.path().to_owned(), viewport, false, "")
		.expect("tern boots");
	for line in [
		"ready",
		"layout tiles",
		r#"surface-play "goldens/fixtures/omp-chat.jsonl" until 2"#,
		"wait 300",
	] {
		run(&mut session, line);
	}
	let agent = session.app().session.focus_id().expect("chat");
	run(&mut session, "tab new");
	run(&mut session, "ready");
	let other = session.app().session.focus_id().expect("another tab");
	assert_ne!(agent, other);
	for invalid in [
		serde_json::json!({"agents":[["close"]]}),
		serde_json::json!({"agent":[["open"],["open"]]}),
		serde_json::json!({"agentGroup":[[]]}),
	] {
		assert!(session.control(&desktop(invalid)).0.is_err());
	}
	let config = desktop(serde_json::json!({
		"agent":[["copyPath"],["open"]],"agentGroup":[["toggleGroup"]],"agents":[["collapseAll","expandAll"]]
	}));
	for line in [
		&config[..],
		"wait 300",
		r#"click ".ws-ag-head span" right"#,
		r#"click ".pop > .mi""#,
		"wait 350",
	] {
		run(&mut session, line);
	}
	assert_eq!(
		session
			.app()
			.ui
			.query_all(".ws-ag-group.folded")
			.unwrap()
			.len(),
		1
	);
	for line in [r#"click ".ws-ag-foot" right"#, r#"click ".pop > .mi""#, "wait 350"] {
		run(&mut session, line);
	}
	assert!(
		session
			.app()
			.ui
			.query_all(".ws-ag-group.folded")
			.unwrap()
			.is_empty()
	);
	let press = format!(r#"click ".ws-ag-row[data-agent-pane='{agent}']" right"#);
	run(&mut session, &press);
	assert_eq!(session.app().session.focus_id(), Some(other));
	run(&mut session, r#"click ".pop > .mi:first-child""#);
	run(&mut session, "wait 250");
	assert_eq!(session.app().session.focus_id(), Some(other));
	let ui = &mut session.app().ui;
	let row = ui.query_all(".ws-ag-row").unwrap()[0];
	ui.focus(row);
	run(&mut session, "key Shift+F10");
	run(&mut session, r#"click ".pop > .mi:last-child""#);
	run(&mut session, "wait 250");
	assert_eq!(session.app().session.focus_id(), Some(agent));
	run(&mut session, &desktop(serde_json::json!({"agent":[]})));
	run(&mut session, "wait 300");
	run(&mut session, &press);
	assert!(session.app().ui.query_all(".pop > .mi").unwrap().is_empty());

	// Launch from a background agent and close it without closing its new
	// terminal. A session lock must still win over the close menu item.
	let config = desktop(serde_json::json!({"agent":[["newTerminal"],["close"]]}));
	let cwd = session.app().session.pane(agent).unwrap().dir.path.clone();
	run(&mut session, &config);
	session.app().session.new_tab_in(dir.path().to_owned());
	session.app().render();
	run(&mut session, "ready");
	run(&mut session, "wait 300");
	let previous = session.app().session.focus_id().unwrap();
	assert_ne!(session.app().session.pane(previous).unwrap().dir.path, cwd);
	run(&mut session, &press);
	run(&mut session, r#"click ".pop > .mi:first-child""#);
	// Let the menu finish dismissing and dispatch the action before waiting
	// for the new shell; the previous shell is already ready.
	run(&mut session, "wait 250");
	run(&mut session, "ready");
	let s = &mut session.app().session;
	let terminal = s.focus_id().unwrap();
	assert_ne!(terminal, agent);
	assert_ne!(terminal, previous);
	assert_eq!(s.pane(terminal).unwrap().dir.path, cwd);
	assert!(!s.pane(terminal).unwrap().is_agent());
	s.settings.confirm_close = tern::settings::ConfirmClose::Never;
	let space = s.space;
	for locked in [true, false] {
		session.app().session.set_locked(space, locked);
		run(&mut session, &press);
		run(&mut session, r#"click ".pop > .mi:last-child""#);
		run(&mut session, "wait 250");
		assert_eq!(session.app().session.pane(agent).is_some(), locked);
		assert_eq!(session.app().session.focus_id(), Some(terminal));
	}
}
