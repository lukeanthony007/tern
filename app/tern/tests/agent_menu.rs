//! Agent sidebar gestures act on the pressed agent, not the current tab.

use stencil_harness::{Session, Viewport};
use tern::view::{Tern, picker};

fn run(session: &mut Session<Tern>, line: &str) -> Option<serde_json::Value> {
	session
		.control(line)
		.0
		.unwrap_or_else(|e| panic!("{line}: {e}"))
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
fn background_agent_drag_cancels_without_switching_and_tiles_the_live_pane() {
	let dir = tempfile::tempdir().expect("shots");
	let shots = std::env::var_os("STYLE_AGENT_SHOTS").map(std::path::PathBuf::from);
	let mut session = Session::<Tern>::new(Vec::new()).expect("a GPU and a boot");
	let config = desktop(serde_json::json!({"agent":[["open"]]}));
	for (width, dark) in [(1200.0, false), (1200.0, true), (980.0, true)] {
		let theme = if dark { "dark" } else { "light" };
		let viewport = Viewport { width, height: 750.0, scale: 1.0 };
		session
			.open("agent-drag", shots.as_deref().unwrap_or(dir.path()).to_owned(), viewport, dark, "")
			.expect("tern boots");
		for line in [
			"ready",
			"layout tiles",
			r#"surface-play "goldens/fixtures/omp-chat.jsonl" until 2"#,
			"wait 300",
		] {
			run(&mut session, line);
		}
		let app = session.app();
		let agent = app.session.focus_id().expect("live agent");
		let agent_root = app.stage.pane_root(agent).expect("mounted agent chat");
		for line in ["tab new", "ready", &config, "wait 500"] {
			run(&mut session, line);
		}
		let app = session.app();
		let other = app.session.focus_id().expect("target pane");
		let target_tab = app.session.tab().unwrap().id;
		let count = app.session.panes.len();
		assert_ne!(agent, other);
		let child = format!(".ws-ag-row[data-agent-pane='{agent}'] .ws-ag-t");
		let lift = |session: &mut Session<Tern>| {
			let ui = &session.app().ui;
			let label = ui.query_all(&child).unwrap()[0];
			let at = ui.rect_now(label).raw().center();
			run(session, &format!("down {} {}", at.x, at.y));
			run(session, &format!("move {} {}", at.x - 2.0, at.y));
			assert!(session.app().ui.input().drag_out().is_none());
			run(session, &format!("move {} {}", at.x - 12.0, at.y));
			let drag = session
				.app()
				.ui
				.input()
				.drag_out()
				.expect("drag the agent row");
			assert_eq!(drag.allowed, stencil_ui::DragOps::MOVE);
			drag.data.text.clone().expect("outgoing pane payload")
		};

		lift(&mut session);
		assert_eq!(session.app().session.focus_id(), Some(other));
		run(&mut session, "drag-end none");
		run(&mut session, "wait 350");
		assert_eq!(session.app().session.focus_id(), Some(other), "cancel never navigates");
		assert_ne!(session.app().session.tab_of(agent), session.app().session.tab_of(other));

		run(&mut session, &format!("click {child:?}"));
		run(&mut session, "wait 500");
		assert_eq!(session.app().session.focus_id(), Some(agent));
		let text = lift(&mut session);
		let app = session.app();
		let center = app
			.ui
			.rect_now(app.stage.pane_root(agent).unwrap())
			.raw()
			.center();
		assert!(
			session
				.control(&format!("drop {} {} text {text:?} move", center.x, center.y))
				.0
				.is_err(),
			"a pane refuses itself"
		);
		run(&mut session, "drag-end none");
		session.app().session.focus(other);
		session.app().render();
		run(&mut session, "wait 500");

		let text = lift(&mut session);
		let app = session.app();
		let target = app.stage.pane_root(other).expect("target view");
		let rect = app.ui.rect_now(target).raw();
		let drop = format!("drop {} {} text {text:?} move", rect.x + rect.w * 0.1, rect.center().y);
		let held = run(&mut session, &format!("{drop} hold")).expect("native tile preview");
		assert_eq!(held["op"], "move");
		run(&mut session, "wait 350");
		assert_eq!(session.app().session.focus_id(), Some(other));
		assert_eq!(session.app().ui.query_all(".tn-drop.on").unwrap().len(), 1);
		if shots.is_some() {
			run(&mut session, &format!("shot agent-drag-{width}-{theme}-preview"));
		}
		run(&mut session, &drop);
		run(&mut session, "drag-end move");
		run(&mut session, "wait 500");
		let app = session.app();
		assert!(app.ui.input().drag_out().is_none());
		assert!(app.ui.query_all(".tn-drop.on").unwrap().is_empty());
		let s = &app.session;
		assert_eq!(s.focus_id(), Some(agent), "the moved agent takes focus");
		assert_eq!(s.panes.len(), count, "no pane was copied");
		assert_eq!(s.tab().unwrap().id, target_tab);
		assert_eq!(s.tab().unwrap().root.leaves(), [agent, other]);
		assert_eq!(app.stage.pane_root(agent), Some(agent_root), "the same chat stayed mounted");
		let agent_rect = app.ui.rect_now(agent_root).raw();
		let other_rect = app.ui.rect_now(target).raw();
		assert!(agent_rect.w > 0.0 && agent_rect.right() <= other_rect.x);
		if shots.is_some() {
			run(&mut session, &format!("shot agent-drag-{width}-{theme}-tiled"));
		}
	}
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
