//! A sidebar is a local host for a screen-mode block, not an extra session
//! pane. Only the installed Style service runs here. Its normal block entry
//! resolves the id against the app's enabled panels and owns the subprocess.
use flume::{Receiver, TryRecvError};
use stencil_math::Size;
use stencil_term::{Config, Inbox, Link, Screen, Terminal};
use stencil_thread::{Builder, Qos};
use stencil_ui::{EventKind, Key, NodeId};
use tern_plugins::host::{BlockLaunch, Out, Runtime};
use tern_surface::{Hosts, Output, View};

use crate::view::{Tern, stage, surface};

struct Saved(stencil_hash::HashMap<String, String>);

struct Mount {
	name:  String,
	id:    String,
	phase: Phase,
}

type Started = Result<(Runtime, Box<dyn Link>), String>;
enum Phase {
	Waiting,
	Loading(Receiver<Started>),
	Running(Box<Running>),
}

struct Running {
	term:  Terminal,
	inbox: Inbox,
	view:  View,
	host:  Runtime,
	ack:   Option<(stencil_term::SurfaceId, u64)>,
}

pub(super) fn dock(app: &mut Tern, body: NodeId, id: &str, name: &str) {
	app.ui.add_class(body, "ws-panel");
	app.ui.set_attr(body, "tabindex", "0");
	app.ui.set_text(body, "Loading…");
	app.ui
		.set_state(body, Mount { name: name.into(), id: id.into(), phase: Phase::Waiting });
	// A focused control (including a spatial canvas) handles its own keys
	// first. Never capture typing from a sibling pane or global shortcuts.
	app.ui.on(body, EventKind::KeyDown, move |doc, ev| {
		if ev.target != body || ev.mods.primary || ev.mods.secondary || ev.mods.alt {
			return;
		}
		let Some(Mount { phase: Phase::Running(live), .. }) = doc.state_mut::<Mount>(body) else {
			return;
		};
		let key = match ev.key {
			Some(Key::Char(c)) => stencil_term::Key::Char(c),
			Some(Key::Escape) => stencil_term::Key::Escape,
			Some(Key::Enter) => stencil_term::Key::Enter,
			Some(Key::Backspace) => stencil_term::Key::Backspace,
			Some(Key::Up) => stencil_term::Key::Up,
			Some(Key::Down) => stencil_term::Key::Down,
			Some(Key::Left) => stencil_term::Key::Left,
			Some(Key::Right) => stencil_term::Key::Right,
			_ => return,
		};
		let mods = if ev.mods.shift {
			stencil_term::Mods::SHIFT
		} else {
			stencil_term::Mods::EMPTY
		};
		if live.term.press(key, mods) {
			ev.prevent();
			ev.stop();
		}
	});
}

pub(super) fn undock(app: &mut Tern, body: NodeId) {
	if let Some(Mount { phase: Phase::Running(live), .. }) = app.ui.take_state::<Mount>(body) {
		let Running { view, term, host, .. } = *live;
		let _ = view.unmount(&mut app.ui);
		drop(term);
		// Runtime teardown joins the plugin thread. Never wait on a child
		// process while laying out the replacement view.
		let _ = Builder::new("sidebar-stop", Qos::Utility).spawn(move || drop(host));
	}
}

fn start(app: &Tern, mount: &Mount, cols: u16, rows: u16) -> Result<Phase, String> {
	let paths = crate::plugins::paths().ok_or("No plugin directory")?;
	let switches = crate::plugins::switches(&app.session.settings);
	if !switches.allows("style-mux") || (app.session.ephemeral() && !crate::plugins::overridden()) {
		return Err("Enable the Style Mux plugin to use this panel.".into());
	}
	let wake = app.session.waker();
	let clock = app.session.plugin_time();
	let state = app
		.ui
		.state::<Saved>(app.ui.root())
		.and_then(|s| s.0.get(&mount.name))
		.cloned();
	let launch = BlockLaunch {
		kind: "style-mux.panel".into(),
		args: vec![mount.id.clone()],
		state,
		cwd: None,
	};
	let (tx, rx) = flume::bounded(1);
	Builder::new("sidebar-start", Qos::User)
		.spawn(move || {
			let host = Runtime::isolated(paths, switches, "style-mux", wake.clone(), clock);
			// The runtime is private to this mount; the block number is never
			// published to a daemon and cannot alias one of its pane ids.
			let result = host
				.start_block(1, &launch, cols, rows)
				.map(|link| (host, link));
			if tx.send(result).is_ok() {
				wake.wake();
			}
		})
		.map_err(|e| e.to_string())?;
	Ok(Phase::Loading(rx))
}

pub(super) fn tick(app: &mut Tern, body: NodeId) {
	if !app.session.wake_ready() {
		return;
	}
	let Some(mut mount) = app.ui.take_state::<Mount>(body) else {
		return;
	};
	let rect = app.ui.rect(body).raw();
	if rect.w <= 0.0 || rect.h <= 0.0 {
		app.ui.set_state(body, mount);
		return;
	}
	let cell = stage::cell(app).unwrap_or(Size::new(8.0, 18.0));
	let cols = ((rect.w / cell.w) as u16).max(1);
	let rows = ((rect.h / cell.h) as u16).max(1);
	let result = match &mut mount.phase {
		Phase::Waiting => start(app, &mount, cols, rows),
		Phase::Loading(rx) => match rx.try_recv() {
			Ok(Ok((host, link))) => {
				let mut screen =
					Screen::with_config(cols, rows, Config { surfaces: true, ..Config::default() });
				screen.set_surface_env(app.session.surface_env());
				screen.set_block_surfaces(true);
				let inbox = Inbox::new();
				let term = Terminal::remote(screen, link, &inbox);
				app.ui.set_text(body, "");
				let view = View::mount(&mut app.ui, Hosts { main: body, dock: body, layer: body });
				Ok(Phase::Running(Box::new(Running { term, inbox, view, host, ack: None })))
			},
			Ok(Err(error)) => Err(error),
			Err(TryRecvError::Disconnected) => Err("Panel worker stopped".into()),
			Err(TryRecvError::Empty) => {
				app.ui.set_state(body, mount);
				return;
			},
		},
		Phase::Running(live) => {
			live.frame(app, body, &mount.name, cell, cols, rows);
			app.ui.set_state(body, mount);
			return;
		},
	};
	match result {
		Ok(mut phase) => {
			if let Phase::Running(live) = &mut phase {
				live.frame(app, body, &mount.name, cell, cols, rows);
			}
			mount.phase = phase;
			app.ui.set_state(body, mount);
		},
		Err(error) => app.ui.set_text(body, &error),
	}
}

impl Running {
	fn frame(&mut self, app: &mut Tern, body: NodeId, name: &str, cell: Size, cols: u16, rows: u16) {
		let term = &mut self.term;
		for output in self.host.drain() {
			match output {
				Out::PaneBytes { bytes, .. } => self.inbox.push_bytes(bytes.into()),
				Out::SurfaceFrame { frame, .. } => self.inbox.push_surface_frame(frame),
				Out::PaneState { state, .. } => {
					let root = app.ui.root();
					let mut saved = app
						.ui
						.take_state::<Saved>(root)
						.unwrap_or_else(|| Saved(Default::default()));
					saved.0.insert(name.into(), state);
					app.ui.set_state(root, saved);
				},
				_ => {},
			}
		}
		let now = app.ui.now;
		term.resize(cols, rows);
		term.pump();
		if term.backlogged() {
			app.ui.wake_at(now);
		}
		let surfaces = term.screen().surfaces();
		let Some(page) = surfaces.page() else { return };
		let cx = surface::Cx::of(app, true);
		let pane = surface::PaneCx {
			id:       0,
			scale:    1.0,
			dir:      Default::default(),
			focused:  app.ui.focused_within(body).is_some(),
			caption:  Default::default(),
			place:    None,
			run_code: false,
			profile:  "",
			pull:     None,
			git:      None,
			checkout: false,
			attach:   false,
		};
		let env = surface::env(surfaces, &cx, &pane, (cell, cell.w), now);
		let view = &mut self.view;
		let (key, seq) = (page.key(), page.seq());
		let synced = view.sync(&mut app.ui, page, &env);
		if view.fit(&mut app.ui, page, &env) || synced {
			app.ui.wake_at(now);
		}
		if let Some(due) = view.tick(&mut app.ui, now) {
			app.ui.wake_at(due);
		}
		for out in view.take() {
			if let Output::Event(event) = out {
				term.respond(|s| s.surface_event(&event));
			}
		}
		if self.ack != Some((key, seq)) {
			term.respond(|s| s.surface_rendered(key, seq));
			self.ack = Some((key, seq));
		}
	}
}
