use serde_json::json;
use stencil_harness::{Session, Viewport};

use super::{Message, Tern};

fn run(session: &mut Session<Tern>, line: &str) {
	if line.starts_with("shot ") && std::env::var_os("STYLE_CALL_SHOTS").is_none() {
		return;
	}
	session
		.control(line)
		.0
		.unwrap_or_else(|error| panic!("{line}: {error}"));
}

/// Exercise the real grid and canvas without asking for a microphone or
/// attaching to the developer's daemon. The only test boundary is media I/O.
#[test]
fn native_call_scrolls_to_the_same_chat_and_keeps_the_canvas() {
	let root = std::path::PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").unwrap());
	let fixture = root.join("goldens/fixtures/omp-composer-idle.jsonl");
	let play = format!("surface-play {:?} until 1", fixture.display().to_string());
	let tmp = tempfile::tempdir().unwrap();
	let out = std::env::var_os("STYLE_CALL_SHOTS").map_or_else(|| tmp.path().to_owned(), Into::into);
	let args = vec!["--dir".to_owned(), tmp.path().display().to_string()];
	let mut session = Session::<Tern>::new(args).unwrap();
	for (width, height, dark, suffix) in [
		(1440.0, 900.0, true, "-dark"),
		(1280.0, 800.0, false, "-light"),
		(390.0, 844.0, true, "-compact"),
	] {
		session
			.open("native-call", out.clone(), Viewport { width, height, scale: 1.0 }, dark, suffix)
			.unwrap();
		for line in ["ready", &play, "wait 700"] {
			run(&mut session, line);
		}
		let app = session.app();
		let pane = app.session.focus_id().unwrap();
		let original = app.stage.grid_handle(pane).unwrap();
		let (commands, rx) = flume::bounded(12);
		let (_events, events) = flume::bounded(2);
		super::mount(app, pane, commands, events).unwrap();
		super::receive(
			app,
			Message::Event(
				json!({"type":"state","phase":"listening","muted":false,"devices":[{"id":"test", "label":"Studio microphone"}],"patience":"patient"}),
			),
		);
		for line in [
			"wait 700",
			"shot call",
			r#"click ".tn-call-controls [title='Mute']""#,
			"hover .tn-call-face",
			"freeze-anims",
			"wheel 0 -120",
			"motion-at 100",
			"shot travel",
			"thaw",
			"wait 700",
			"shot chat",
		] {
			run(&mut session, line);
		}
		assert_eq!(rx.try_recv().unwrap()["type"], "mute");
		assert!(session.app().call.as_ref().unwrap().chat);
		assert_eq!(session.app().stage.grid_handle(pane), Some(original));
		for line in ["hover .tv", "wheel 0 120", "wait 700"] {
			run(&mut session, line);
		}
		assert!(!session.app().call.as_ref().unwrap().chat);
		let more = r#"click ".tn-call-controls [title='More options']""#;
		for line in [
			more,
			"wait 300",
			"shot options",
			more,
			r#"click ".tn-call-controls [title='Show canvas']""#,
			"wait 300",
		] {
			run(&mut session, line);
		}
		assert!(
			rx.try_iter()
				.any(|command| command == json!({"type":"canvas","open":true}))
		);
		super::receive(
			session.app(),
			Message::Event(
				json!({"type":"scene","open":true,"scene":{"revision":1,"items":[{"id":"plan","kind":"box","label":"Voice notes","x":80,"y":100,"w":170,"h":76}]}}),
			),
		);
		for line in ["wait 600", "shot board"] {
			run(&mut session, line);
		}
		// A hand drag on the agent's centred shape must reach the next voice
		// turn.
		let app = session.app();
		let surface = super::canvas(app).unwrap().surface();
		let rect = app.ui.rect(surface).raw();
		let (x, y) = (rect.x + rect.w * 0.5, rect.y + rect.h * 0.5);
		assert_eq!(app.ui.hit_test(x, y), Some(surface), "canvas must receive pointer input");
		run(&mut session, &format!("click {x} {y}"));
		run(&mut session, "wait 500");
		run(&mut session, "shot selected");
		let app = session.app();
		let view = super::canvas(app).unwrap();
		assert!(view.holds_focus(&app.ui), "canvas lost keyboard focus");
		assert!(!view.editor().selection().is_empty(), "agent shape should be selectable");
		for line in [
			format!("down {x} {y}"),
			format!("move {} {y}", x + 25.0),
			format!("move {} {y}", x + 60.0),
			"up".to_owned(),
			"wait 600".to_owned(),
			"shot moved".to_owned(),
		] {
			run(&mut session, &line);
		}
		let messages: Vec<_> = rx.try_iter().collect();
		assert!(
			messages.iter().any(|command| command["type"] == "board"
				&& command["context"]["items"][0]["id"] == "plan"
				&& command["context"]["items"][0]["x"]
					.as_f64()
					.is_some_and(|x| x > 80.0)),
			"missing hand move: {messages:?}"
		);
		for line in ["click .tn-call-chat", "wait 600", "click .tn-call-return", "wait 600"] {
			run(&mut session, line);
		}
		let board = super::canvas(session.app()).expect("board kept when reading");
		assert!(!board.editor().doc().paint_order().is_empty());
		for line in ["click \".tn-call-controls .tn-call-end\"", "wait 500", "shot ended"] {
			run(&mut session, line);
		}
		assert!(rx.try_iter().any(|command| command["type"] == "end"));
		assert!(session.app().call.is_none());
		assert!(session.app().ui.query_all(".tn-call").unwrap().is_empty());
		assert_eq!(session.app().stage.grid_handle(pane), Some(original));
	}
}
