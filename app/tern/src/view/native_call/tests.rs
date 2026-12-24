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

/// Replay OMP's real idle composer and a turn including the user's action
/// footer and streamed Markdown. Only the settled answer should be read.
#[test]
fn native_call_tracks_the_real_omp_composer_through_a_streamed_turn() {
	use stencil_term::{Config, Inbox, Screen, Terminal};

	use crate::{
		session::{Session, tests::Played},
		settings::Settings,
		view::surface::recorded,
	};

	let mut app = Tern::new(Session::new(Settings::default(), std::env::temp_dir(), true));
	let id = app.session.focus_id().unwrap();
	let mut screen = Screen::with_config(80, 24, Config { surfaces: true, ..Config::default() });
	let idle = include_str!("../../../goldens/fixtures/omp-idle.jsonl")
		.lines()
		.take_while(|line| !line.contains(r#""verb":"x""#))
		.collect::<Vec<_>>()
		.join("\n");
	screen.feed(&recorded(&idle));
	screen.feed(b"\x1b]7501;state=idle:app=omp\x07");
	let pane = app.session.pane_mut(id).unwrap();
	pane.agent.listed_omp_session = Some("/tmp/call.jsonl".into());
	pane.term = Some(Terminal::remote(screen, Played, &Inbox::new()));
	assert!(super::turn::available(pane));
	let mut turn =
		super::turn::Turn::submit(&mut app, id, "Fix the build, then **explain** it").unwrap();
	let mut seq = 3;
	for line in include_str!("../../../goldens/fixtures/omp-transcript-user.jsonl").lines() {
		let msg: serde_json::Value = serde_json::from_str(line).unwrap();
		let Some(ops) = msg["body"]["ops"].as_array() else {
			continue;
		};
		let ops: Vec<_> = ops
			.iter()
			.filter(|op| matches!(op[1].as_str(), Some("p" | "r" | "r.t0")))
			.collect();
		if ops.is_empty() {
			continue;
		}
		seq += 1;
		let screen = app
			.session
			.pane_mut(id)
			.unwrap()
			.term
			.as_mut()
			.unwrap()
			.screen_mut();
		if seq == 4 {
			screen.feed(b"\x1b]7501;state=working:app=omp\x07");
		}
		let body = json!({"sf":"s:1","s":seq,"ops":ops});
		screen.feed(format!("\x1b_tsp;f;{body}\x1b\\").as_bytes());
		app.session.poll();
		assert_eq!(turn.poll(&app, id).unwrap(), None);
	}
	app.session
		.pane_mut(id)
		.unwrap()
		.term
		.as_mut()
		.unwrap()
		.screen_mut()
		.feed(b"\x1b]7501;state=done:app=omp\x07");
	app.session.poll();
	assert_eq!(turn.poll(&app, id).unwrap().as_deref(), Some("Sure — the frame loop is fine."));
}

#[test]
fn native_call_phone_controls_fit_and_taps_return_to_the_same_chat() {
	let tmp = tempfile::tempdir().unwrap();
	let out = std::env::var_os("STYLE_CALL_SHOTS").map_or_else(|| tmp.path().to_owned(), Into::into);
	let fixture = concat!(env!("CARGO_MANIFEST_DIR"), "/goldens/fixtures/omp-idle.jsonl");
	let mut session =
		Session::<Tern>::new(vec!["--dir".into(), tmp.path().display().to_string()]).unwrap();
	let tap = |session: &mut Session<Tern>, selector: &str| {
		let ui = &mut session.app().ui;
		let node = ui.query_all(selector).unwrap()[0];
		let at = ui.rect_now(node).raw().center();
		let hit = ui.hit_test(at.x, at.y).unwrap();
		assert!(
			ui.inclusive_ancestors(hit).any(|n| n == node),
			"{selector} at {at:?} hit {:?} instead: {:?}",
			ui.rect_now(hit).raw(),
			ui.inclusive_ancestors(hit)
				.map(|n| stencil_devtools::node::describe(ui, n))
				.collect::<Vec<_>>()
		);
		run(session, &format!("touch down 1 {} {}", at.x, at.y));
		run(session, &format!("touch up 1 {} {}", at.x, at.y));
		run(session, "wait 650");
	};
	for (width, height, dark, suffix) in [(390., 844., true, "-dark"), (320., 640., false, "-light")]
	{
		session
			.open("phone-call", out.clone(), Viewport { width, height, scale: 1. }, dark, suffix)
			.unwrap();
		for line in [
			"phone on",
			"ready",
			&format!("surface-play {fixture:?} until 3"),
			"wait 700",
			"shot idle",
		] {
			run(&mut session, line);
		}
		let app = session.app();
		let pane = app.session.focus_id().unwrap();
		let original = app.stage.grid_handle(pane).unwrap();
		let (commands, rx) = flume::bounded(12);
		let (_events, events) = flume::bounded(2);
		super::mount(app, pane, commands, events).unwrap();
		for phase in ["listening", "hearing", "speaking"] {
			super::receive(
				session.app(),
				Message::Event(json!({
					"type":"state", "phase":phase, "level":0.8, "phone":true
				})),
			);
			run(&mut session, "wait 700");
			run(&mut session, &format!("shot {phase}"));
		}
		let ui = &session.app().ui;
		for button in ui.query_all(".tn-call-controls button").unwrap() {
			let rect = ui.rect_now(button).raw();
			assert!(
				rect.w >= 44.
					&& rect.h >= 44.
					&& rect.x >= 0.
					&& rect.x + rect.w <= width
					&& rect.y + rect.h <= height,
				"{rect:?}"
			);
		}
		tap(&mut session, ".tn-call-controls [title='Stop speaking']");
		tap(&mut session, ".tn-call-controls [title='Mute']");
		let commands: Vec<_> = rx.try_iter().collect();
		assert!(commands.iter().any(|v| v["type"] == "hush"));
		assert!(commands.iter().any(|v| v["type"] == "mute"));
		tap(&mut session, ".tn-call-chat");
		assert!(session.app().call.as_ref().unwrap().chat);
		run(&mut session, "shot minimized");
		tap(&mut session, ".tn-call-return");
		assert!(!session.app().call.as_ref().unwrap().chat);
		tap(&mut session, ".tn-call-controls .tn-call-end");
		assert!(session.app().call.is_none());
		assert_eq!(session.app().stage.grid_handle(pane), Some(original));
	}
}

#[cfg(native)]
fn whiteboard(app: &mut Tern, pane: u64, body: &str) {
	use tern_carly::{Call, Origin};

	use crate::view::carly::{lua, tools::Outcome};

	let code = format!("local p = '{pane}'\n{body}");
	let call = Call {
		id:     "call-board".into(),
		name:   "lua".into(),
		origin: Origin::User,
		args:   json!({"code":code}),
	};
	let answer = match lua::run(app, &call) {
		Outcome::Now(answer) => answer,
		// Lua may yield at a slice boundary while a theme change restyles
		// the board, even though read and edit don't await anything.
		Outcome::Wait(mut pending) => loop {
			if let Some(answer) = pending.step(app, web_time::Instant::now()) {
				break answer;
			}
			app.poll();
		},
	};
	assert!(!answer.error, "{}", answer.text);
}

#[cfg(native)]
fn edit_in_call(session: &mut Session<Tern>, pane: u64) {
	whiteboard(
		session.app(),
		pane,
		r"
		local board = cx.whiteboard:read(p)
		assert(board.total == 0 and board.view.w > 0, 'empty board has the current page area')
		assert(not pcall(function() cx.whiteboard:read(nil) end), 'no implicit call target')
		assert(not pcall(function()
			cx.whiteboard:edit(p, {
				{op='add',type='rect',x=0,y=0,w=100,h=60},
				{op='move',ids={'missing'},dx=20}
			})
		end))
		assert(cx.whiteboard:read(p).total == 0, 'failed batch rolled back')
	",
	);
	assert!(!session.app().call.as_ref().unwrap().drawing);
	whiteboard(
		session.app(),
		pane,
		r"
		local made = cx.whiteboard:edit(p, {
			{op='add',type='rect',text='Input',x=60,y=80,w=140,h=60,ref='a'},
			{op='add',type='ellipse',text='Output',x=320,y=80,w=140,h=60,ref='b'},
			{op='add',type='arrow',from_shape='a',to_shape='b'},
			{op='show',ids={'a','b'}}
		})
		local board = cx.whiteboard:read(p)
		assert(board.total == 3 and board.undo == 1)
		local arrow = board.shapes[3]
		assert(arrow.from_shape == made.refs.a and arrow.to_shape == made.refs.b)
	",
	);
	assert!(session.app().call.as_ref().unwrap().drawing);
	run(session, "wait 700");
	run(session, "shot objects");
	run(session, r#"click ".tn-call-controls [title='Hide canvas']""#);
	whiteboard(
		session.app(),
		pane,
		r"
		local id = cx.whiteboard:read(p).shapes[1].id
		cx.whiteboard:edit(p, {{op='move',ids={id},dy=30},{op='text',ids={id},text='Voice'}})
		local item = cx.whiteboard:read(p,{ids={id}}).shapes[1]
		assert(item.id == id and item.y == 110 and item.text == 'Voice')
	",
	);
	assert!(!session.app().call.as_ref().unwrap().drawing, "hand-hidden board stays put");
}

fn illustrate(
	session: &mut Session<Tern>,
	pane: u64,
	dark: bool,
	commands: &flume::Receiver<serde_json::Value>,
) {
	use stencil_canvas::model::Kind;

	use crate::settings::ThemePref;
	let initial = session.app().session.settings.theme;
	let mut previous = None;
	let check = "<path d='M32 60 L52 80 L88 40' fill='none' stroke='var(--fg)' stroke-width='9'/>";
	for (name, detail, on_dark) in
		[("preview", Some(""), dark), ("complete", Some(check), dark), ("switched", None, !dark)]
	{
		if let Some(detail) = detail {
			let svg = format!(
				"<svg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 120 120' width='120' \
				 height='120'><circle cx='60' cy='60' r='50' fill='none' stroke='currentColor' \
				 stroke-width='8'/><circle cx='60' cy='110' r='6' fill='#008080'/>{detail}</svg>"
			);
			super::receive(
				session.app(),
				Message::Event(json!({
					"type":"scene","open":true,"scene":{"revision":u8::from(previous.is_some()),"items":[
						{"id":"picture","kind":"svg","source":svg,"x":0,"y":0,"w":180,"h":180}
					]}
				})),
			);
		} else {
			// No new scene or user turn: the existing image follows the window.
			let app = session.app();
			app.session.settings.theme = if on_dark {
				ThemePref::Dark
			} else {
				ThemePref::Light
			};
			app.show_theme(false);
			assert!(
				commands
					.try_iter()
					.any(|m| m == json!({"type":"canvas.theme","dark":on_dark}))
			);
		}
		#[cfg(native)]
		whiteboard(session.app(), pane, &format!("assert(cx.whiteboard:read(p).dark == {on_dark})"));
		let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
		loop {
			// Unlike a virtual wait, a paint services the SVG's GPU picture
			// request.
			session.control("shot rasterize").0.unwrap();
			run(session, "wait 32");
			let editor = super::canvas(session.app()).unwrap().editor();
			let mut images = editor
				.doc()
				.records()
				.shapes()
				.filter_map(|shape| match &shape.kind {
					Kind::Image(image) => Some((shape.id, image.asset)),
					_ => None,
				});
			let Some((id, asset)) = images.next().filter(|&current| Some(current) != previous) else {
				assert!(std::time::Instant::now() < deadline, "no new {name} image");
				continue;
			};
			assert!(images.next().is_none(), "frames must replace the same image");
			if let Some((last, _)) = previous {
				assert_eq!(id, last);
			}
			let bytes = &editor.doc().asset(asset).unwrap().bytes;
			let image =
				stencil_image::decode(stencil_image::Format::Png, bytes, stencil_image::Limits::NONE)
					.unwrap();
			let pixel = |x: u32, y: u32| image.pixel(x * image.width / 120, y * image.height / 120).0;
			let contrast = |[r, g, b, a]: [u8; 4]| {
				assert_eq!(a, 255);
				assert!(
					if on_dark {
						r.min(g).min(b) > 150
					} else {
						r.max(g).max(b) < 120
					},
					"{name}: wrong ink {r},{g},{b} on dark={on_dark}"
				);
			};
			contrast(pixel(60, 10));
			if name != "preview" {
				contrast(pixel(70, 60));
			}
			assert_eq!(pixel(60, 36)[3], 0, "no opaque page behind the drawing");
			assert_eq!(pixel(60, 110), [0, 128, 128, 255], "literal fill stays put");
			previous = Some((id, asset));
			break;
		}
		run(session, "wait 450");
		run(session, &format!("shot {name}"));
	}
	let app = session.app();
	app.session.settings.theme = initial;
	app.show_theme(false);
}

#[cfg(native)]
fn desktop_zoom(session: &mut Session<Tern>, pane: u64) {
	use stencil_ui::{InputEvent, Modifiers, ScrollPhase};

	use crate::{
		settings::{Layout, surfaces},
		view::surfaces::desktop_spec,
	};

	let app = session.app();
	app.session.settings.layout = Layout::Tiles;
	app.session.settings.surfaces = surfaces::read(desktop_spec()).unwrap();
	app.render();
	run(session, "wait 700");
	let app = session.app();
	let surface = super::canvas(app).unwrap().surface();
	let at = app.ui.rect(surface).raw().center();
	let sidebar = app.ui.query_all(".ws-right .ws-header").unwrap()[0];
	let rail = app.ui.rect(sidebar).raw();
	let frame = app.session.settings.ui_size();
	let percent = |app: &Tern| app.session.pane(pane).unwrap().content_percent();
	let camera = |app: &Tern| super::canvas(app).unwrap().editor().landing().zoom;
	let original = percent(app);
	let notch = |x, y| InputEvent::Magnify { x, y, scale: 1.2, phase: ScrollPhase::None };
	let wheel = |dx, dy, shift| InputEvent::Wheel {
		x: at.x,
		y: at.y,
		dx,
		dy,
		precise: true,
		phase: ScrollPhase::None,
		momentum: ScrollPhase::None,
		mods: Modifiers { primary: true, shift, ..Default::default() },
	};
	let mut zoom = camera(app);
	for event in [
		notch(at.x, at.y),
		wheel(0.0, -10.0, false),
		wheel(-10.0, 0.0, true),
		notch(rail.center().x, rail.center().y),
	] {
		app.ui.handle_input(event);
		app.drain_deferred();
		assert!(camera(app) > zoom, "the visible drawing should zoom");
		zoom = camera(app);
		assert_eq!(percent(app), original);
		assert_eq!(app.session.settings.ui_size(), frame);
		assert_eq!(app.ui.rect(sidebar).raw(), rail);
	}
	run(session, "wait 600");
	run(session, "shot canvas-zoom");
	run(session, "click .tn-call-chat");
	run(session, "wait 600");
	let app = session.app();
	let before = camera(app);
	app.ui.handle_input(notch(at.x, at.y));
	app.drain_deferred();
	assert!(percent(app) > original, "chat takes zoom back from the board");
	assert_eq!(camera(app), before);
	assert_eq!(app.session.settings.ui_size(), frame);
	assert_eq!(app.ui.rect(sidebar).raw(), rail);
	run(session, "wait 600");
	run(session, "shot pane-zoom");
}

fn feedback(session: &mut Session<Tern>) {
	let event =
		|session: &mut Session<Tern>, data| super::receive(session.app(), Message::Event(data));
	let state = |session: &mut Session<Tern>, phase: &str| {
		event(session, json!({"type":"state", "phase":phase}));
	};
	let height = |session: &mut Session<Tern>, selector| {
		let ui = &mut session.app().ui;
		let node = ui.query_all(selector).unwrap()[0];
		ui.rect(node).raw().h
	};
	let label = |session: &mut Session<Tern>| {
		let app = session.app();
		app.ui.text_content(app.call.as_ref().unwrap().nodes.phase)
	};
	let shot = |session: &mut Session<Tern>, name, ms| {
		for line in [&format!("motion-at {ms}"), &format!("shot {name}"), "thaw"] {
			run(session, line);
		}
	};

	// Let the chat slide out before the media worker reports microphone
	// readiness.
	run(session, "wait 600");
	run(session, "freeze-anims");
	state(session, "listening");
	shot(session, "connected", 190);
	assert_eq!(label(session), "Listening");
	run(session, "wait 1100");

	// Older workers still send partial words. Neither they nor ambient mic
	// levels should appear on the stage.
	let glow = |session: &mut Session<Tern>| {
		let app = session.app();
		let mic = app.call.as_ref().unwrap().nodes.mic;
		app.ui
			.node(mic)
			.style()
			.computed
			.number(stencil_ui::css::Property::Opacity)
			.unwrap()
	};
	let mic = |session: &mut Session<Tern>, phase: &str, level: f64| {
		event(
			session,
			json!({"type":"state","phase":phase,"level":level,"heard":"unfinished draft"}),
		);
		run(session, "wait 400");
		let app = session.app();
		let root = app.call.as_ref().unwrap().nodes.root;
		assert!(!app.ui.text_content(root).contains("unfinished draft"));
	};
	mic(session, "listening", 0.9);
	assert_eq!(glow(session), 0.0);
	mic(session, "hearing", 0.28);
	let soft = glow(session);
	run(session, "shot mic-soft");
	for level in [0.8, 0.45, 0.3, 0.65, 0.95, 0.85] {
		event(session, json!({"type":"state","phase":"hearing","level":level}));
		run(session, "wait 90");
	}
	assert!(soft > 0.0 && glow(session) > soft);
	run(session, "shot mic");
	mic(session, "writing", 0.85);
	assert_eq!(glow(session), 0.0);
	assert_eq!(label(session), "Transcribing");
	let mark = height(session, ".tn-call-mark");
	assert!(mark > 0.0);
	assert_eq!(height(session, ".tn-call-pulse"), 0.0);
	run(session, "freeze-anims");
	event(session, json!({"type":"sent"}));
	state(session, "working");
	shot(session, "sent", 240);
	assert!(height(session, ".tn-call-pulse") > mark);
	assert_eq!(height(session, ".tn-call-mark"), mark);
	let app = session.app();
	let face = app.call.as_ref().unwrap().nodes.face;
	assert!(app.ui.text_content(face).is_empty());
	assert_eq!(app.ui.query_all(".tn-call-face .ico").unwrap().len(), 1);
	run(session, "wait 900");
	assert_eq!(height(session, ".tn-call-pulse"), 0.0);
	assert_eq!(label(session), "Thinking");
	run(session, "shot thinking");

	// A loud mic must not move the agent's waveform. A syllable must.
	event(session, json!({"type":"sent"}));
	event(session, json!({"type":"state", "phase":"speaking", "level":1.0}));
	run(session, "wait 350");
	let bars = ".tn-call-wave > span:nth-child(3)";
	let quiet = height(session, bars);
	assert_eq!(glow(session), 0.0);
	assert!(quiet > 0.0);
	event(session, json!({"type":"speaker", "level":0.9}));
	event(session, json!({"type":"state", "phase":"speaking", "level":0.0}));
	run(session, "wait 350");
	assert!(height(session, bars) > quiet * 2.0);
	run(session, "shot speaking");
	event(session, json!({"type":"state", "phase":"speaking", "paused":true}));
	event(session, json!({"type":"speaker", "level":1.0}));
	run(session, "wait 350");
	assert_eq!(label(session), "Paused");
	assert_eq!(height(session, ".tn-call-wave"), 0.0);
	state(session, "listening");
	run(session, "wait 100");
	run(session, "shot listening-again");
	let app = session.app();
	let face = app.call.as_ref().unwrap().nodes.face;
	assert!(!app.ui.has_class(face, "connected"), "reply end must not replay the opening");
	state(session, "reconnecting");
	state(session, "hearing");
	assert!(
		session.app().ui.has_class(face, "connected"),
		"a restored mic can hear speech immediately"
	);

	run(session, "reduce-motion on");
	state(session, "reconnecting");
	run(session, "wait 50");
	state(session, "listening");
	run(session, "wait 100");
	run(session, "shot reduced");
	mic(session, "hearing", 0.25);
	let steady = glow(session);
	mic(session, "hearing", 1.0);
	assert!(steady > 0.0 && glow(session) == steady);
	mic(session, "muted", 1.0);
	assert_eq!(glow(session), 0.0);
	event(session, json!({"type":"state","phase":"error","error":"Microphone blocked"}));
	let app = session.app();
	assert!(
		app.ui
			.text_content(app.call.as_ref().unwrap().nodes.root)
			.contains("Microphone blocked")
	);
	state(session, "speaking");
	event(session, json!({"type":"speaker", "level":1.0}));
	run(session, "wait 350");
	assert_eq!(height(session, bars), quiet);
	run(session, "reduce-motion off");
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
		assert_eq!(rx.try_recv().unwrap(), json!({"type":"canvas.theme","dark":dark}));
		feedback(&mut session);
		super::receive(
			session.app(),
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

		let (commands, _rx) = flume::bounded(12);
		let (_events, events) = flume::bounded(2);
		super::mount(session.app(), pane, commands, events).unwrap();
		run(&mut session, "wait 600");
		#[cfg(native)]
		edit_in_call(&mut session, pane);
		super::end(session.app());
		#[cfg(native)]
		whiteboard(session.app(), pane, "assert(not pcall(function() cx.whiteboard:read(p) end))");

		let (commands, rx) = flume::bounded(12);
		let (_events, events) = flume::bounded(2);
		super::mount(session.app(), pane, commands, events).unwrap();
		run(&mut session, "wait 600");
		illustrate(&mut session, pane, dark, &rx);
		#[cfg(native)]
		if width >= 1200.0 {
			desktop_zoom(&mut session, pane);
		}
		super::end(session.app());
	}
}
