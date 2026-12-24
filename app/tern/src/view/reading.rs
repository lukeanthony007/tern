//! Players live with their panes, not the scrolling transcript rows.
//! Only one voice plays at a time; the others keep their position.

mod audio;
mod player;
#[cfg(all(test, desktop))]
mod tests;

use std::sync::Arc;

pub(super) use audio::Audio;
use stencil_ui::{Document, NodeId};
use tern_plugins::replica::slots::{Slot, resolve};

use super::Tern;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Phase {
	Loading,
	Playing,
	Paused,
	Finished,
	Failed,
}

#[derive(Clone, Copy, Debug)]
enum Control {
	Toggle,
	Seek(f64),
	Skip(f64),
	Speed,
	Close,
	Expand,
}

#[derive(Default)]
pub(super) struct Reading {
	pane:     u64,
	root:     NodeId,
	audio:    Option<Audio>,
	text:     Option<Arc<str>>,
	title:    String,
	error:    String,
	phase:    Option<Phase>,
	expanded: bool,
	position: f64,
	duration: f64,
	speed:    f64,
	next:     f64,
}

pub(super) fn start(app: &mut Tern, pane: u64, text: String) {
	let Some(body) = app
		.stage
		.pane_root(pane)
		.and_then(|node| resolve(&app.ui, node, Slot::Body))
	else {
		return;
	};
	let phone = super::phone::on(app);
	if let Some(reading) = app
		.readings
		.iter_mut()
		.find(|r| r.pane == pane && r.text.as_deref() == Some(&text))
	{
		// A hold offers Read message, not a stop toggle. Bring the existing
		// player back without interrupting a reply already playing.
		if phone {
			reading.expanded = true;
			if matches!(reading.phase, Some(Phase::Loading | Phase::Playing)) {
				player::sync(&mut app.ui, reading);
				return;
			}
		}
		let root = reading.root;
		let action = match reading.phase {
			Some(Phase::Failed | Phase::Finished | Phase::Paused) => Control::Toggle,
			_ => Control::Close,
		};
		control(app, root, action);
		return;
	}
	pause_others(app, Some(pane));
	if let Some(i) = app.readings.iter().position(|r| r.pane == pane) {
		close(app, i);
	}
	let root = player::mount(&mut app.ui, body);
	let mut reading = Reading { pane, root, expanded: phone, ..Reading::default() };
	reading.title = text
		.lines()
		.next()
		.unwrap_or_default()
		.trim_start_matches(['#', ' ', '*', '`'])
		.chars()
		.take(100)
		.collect();
	reading.text = Some(text.into());
	reading.speed = 1.;
	begin(&mut app.ui, &mut reading, app.session.ephemeral());
	app.readings.push(reading);
}

fn close(app: &mut Tern, i: usize) {
	let reading = app.readings.swap_remove(i);
	app.ui.remove(reading.root);
}

pub(super) fn pause_others(app: &mut Tern, except: Option<u64>) {
	#[cfg(target_os = "android")]
	if except.is_some() {
		super::native_call::end(app);
	}
	for r in &mut app.readings {
		if Some(r.pane) != except && matches!(r.phase, Some(Phase::Playing | Phase::Loading)) {
			if let Some(audio) = &mut r.audio {
				audio.pause();
			}
			refresh(&mut app.ui, r);
		}
	}
}

fn begin(doc: &mut Document, reading: &mut Reading, silent: bool) {
	let Some(text) = &reading.text else { return };
	// Stop the previous output before asking the voice for the next reply.
	reading.audio = None;
	reading.phase = Some(Phase::Loading);
	reading.error.clear();
	reading.position = 0.;
	reading.duration = 0.;
	let mut audio = Audio::start(Arc::clone(text), silent);
	audio.set_speed(reading.speed);
	reading.audio = Some(audio);
	refresh(doc, reading);
}

fn control(app: &mut Tern, root: NodeId, action: Control) {
	let Some(i) = app.readings.iter().position(|r| r.root == root) else {
		return;
	};
	if matches!(action, Control::Close) {
		return close(app, i);
	}
	if matches!(
		(action, app.readings[i].phase),
		(Control::Toggle, Some(Phase::Finished | Phase::Failed | Phase::Paused))
			| (Control::Seek(_) | Control::Skip(_), Some(Phase::Finished))
	) {
		let pane = app.readings[i].pane;
		pause_others(app, Some(pane));
	}
	let reading = &mut app.readings[i];
	match (action, &mut reading.audio) {
		(Control::Close, _) => unreachable!(),
		(Control::Expand, _) => reading.expanded = !reading.expanded,
		(Control::Toggle, None) if reading.phase == Some(Phase::Failed) => {
			return begin(&mut app.ui, reading, app.session.ephemeral());
		},
		(_, None) => return,
		(Control::Toggle, Some(audio)) => audio.toggle(),
		(Control::Seek(seconds), Some(audio)) => audio.seek(seconds),
		(Control::Skip(delta), Some(audio)) => audio.seek(audio.position() + delta),
		(Control::Speed, Some(audio)) => {
			reading.speed = match reading.speed {
				1. => 1.25,
				1.25 => 1.5,
				1.5 => 2.,
				2. => 0.75,
				_ => 1.,
			};
			audio.set_speed(reading.speed);
		},
	}
	refresh(&mut app.ui, reading);
}

fn refresh(doc: &mut Document, r: &mut Reading) {
	if let Some(audio) = &mut r.audio {
		match audio.poll() {
			Ok(phase) => {
				r.phase = Some(phase);
				r.position = audio.position();
				r.duration = audio.duration();
			},
			Err(error) => {
				r.error = error;
				r.phase = Some(Phase::Failed);
				r.audio = None;
				r.expanded = true;
			},
		}
	}
	if matches!(r.phase, Some(Phase::Loading | Phase::Playing)) {
		r.next = doc.now + 80.;
		doc.wake_at(r.next);
	}
	player::sync(doc, r);
}

pub(super) fn tick(app: &mut Tern) {
	app.readings.retain_mut(|r| {
		if !app.ui.contains(r.root) {
			return false;
		}
		if matches!(r.phase, Some(Phase::Loading | Phase::Playing)) && app.ui.now >= r.next {
			refresh(&mut app.ui, r);
		}
		true
	});
}
