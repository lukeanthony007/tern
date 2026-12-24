use stencil_harness::{Session, Viewport};

use super::{Control, Phase, Reading, Slot, Tern, control, player, resolve};

/// Reopening a reply from its hold menu must not toggle the player off or
/// lose the current position. Start with an in-progress reading; no device
/// or local voice command is needed.
#[test]
fn hold_reopens_the_same_player_at_its_current_position() {
	let tmp = tempfile::tempdir().unwrap();
	let shots = std::env::var_os("TERN_READING_SHOTS").map(std::path::PathBuf::from);
	let fixture = concat!(env!("CARGO_MANIFEST_DIR"), "/goldens/fixtures/omp-transcript-user.jsonl");
	let mut session =
		Session::<Tern>::new(vec!["--dir".into(), tmp.path().display().to_string()]).unwrap();
	for (width, height, dark, suffix) in [(390., 844., true, "-dark"), (320., 640., false, "-light")]
	{
		session
			.open(
				"phone-read",
				shots.clone().unwrap_or_else(|| tmp.path().to_owned()),
				Viewport { width, height, scale: 1. },
				dark,
				suffix,
			)
			.unwrap();
		let run = |session: &mut Session<Tern>, line: &str| {
			session
				.control(line)
				.0
				.unwrap_or_else(|error| panic!("{line}: {error}"));
		};
		for line in ["phone on", "ready", &format!("surface-play {fixture:?} until 61"), "wait 700"] {
			run(&mut session, line);
		}
		let app = session.app();
		let pane = app.session.focus_id().unwrap();
		let body = resolve(&app.ui, app.stage.pane_root(pane).unwrap(), Slot::Body).unwrap();
		let reply = app.ui.query_all("[data-id='r.t0']").unwrap()[0];
		let at = app.ui.rect_now(reply).raw().center();
		let text = app.ui.text_content(reply);
		let root = player::mount(&mut app.ui, body);
		let reading = Reading {
			pane,
			root,
			title: text.clone(),
			text: Some(text.into()),
			phase: Some(Phase::Playing),
			position: 17.,
			duration: 60.,
			speed: 1.,
			..Reading::default()
		};
		player::sync(&mut app.ui, &reading);
		app.readings.push(reading);
		for line in [
			&format!("touch down 1 {} {}", at.x, at.y),
			"wait 700",
			&format!("touch up 1 {} {}", at.x, at.y),
			"wait 400",
		] {
			run(&mut session, line);
		}
		let ui = &session.app().ui;
		let rows = ui.query_all(".sf-hold-row").unwrap();
		let index = rows
			.iter()
			.position(|&el| ui.text_content(el).contains("Read message"))
			.expect("Read message on the reply, even without a Copy footer");
		if shots.is_some() {
			run(&mut session, "shot menu");
		}
		run(&mut session, &format!("click \".sf-hold-row:nth-child({})\"", index + 1));
		run(&mut session, "wait 650");
		if shots.is_some() {
			run(&mut session, "shot player");
		}
		let app = session.app();
		assert!(app.ui.query_all(".sf-hold").unwrap().is_empty());
		assert_eq!(app.ui.query_all(".reading-player.expanded").unwrap(), [root]);
		assert_eq!(app.readings[0].position, 17.);
		let card = app.ui.rect_now(root).raw();
		assert!(card.x >= 0. && card.x + card.w <= width && card.w >= width - 28., "{card:?}");
		for button in app.ui.query_all(".rd-controls .rd-button").unwrap() {
			let rect = app.ui.rect_now(button).raw();
			assert!(
				rect.w >= 44.
					&& rect.h >= 44.
					&& rect.x + rect.w <= card.x + card.w
					&& rect.y + rect.h <= card.y + card.h,
				"{rect:?} in {card:?}"
			);
		}
		control(app, root, Control::Close);
		assert!(!app.ui.contains(root));
	}
}
