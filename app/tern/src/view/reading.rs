//! One local reading per window. The transcript may scroll away, recycle
//! its rows or close without taking the player or its controls with it.

mod audio;
mod player;

use std::sync::Arc;

use audio::Audio;

use super::Tern;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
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
	player:   player::Player,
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
	frame:    (f32, f32, f32),
}

pub(super) fn mount(app: &mut Tern) {
	player::mount(app);
}

pub(super) fn start(app: &mut Tern, text: String) {
	let reading = &mut app.reading;
	if reading.text.as_deref() == Some(text.as_str()) {
		let action = match reading.phase {
			Some(Phase::Failed | Phase::Finished | Phase::Paused) => Control::Toggle,
			_ => Control::Close,
		};
		control(app, action);
		return;
	}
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
	reading.expanded = false;
	begin(app);
}

fn begin(app: &mut Tern) {
	let reading = &mut app.reading;
	let Some(text) = &reading.text else { return };
	// Stop the previous output before asking the voice for the next reply.
	reading.audio = None;
	reading.phase = Some(Phase::Loading);
	reading.error.clear();
	reading.position = 0.;
	reading.duration = 0.;
	let mut audio = Audio::start(Arc::clone(text), app.session.ephemeral());
	audio.set_speed(reading.speed);
	reading.audio = Some(audio);
	refresh(app);
}

fn control(app: &mut Tern, action: Control) {
	let reading = &mut app.reading;
	match (action, &mut reading.audio) {
		(Control::Close, _) => {
			reading.audio = None;
			reading.text = None;
			reading.title.clear();
			reading.error.clear();
			reading.phase = None;
			reading.expanded = false;
		},
		(Control::Expand, _) => reading.expanded = !reading.expanded,
		(Control::Toggle, None) if reading.phase == Some(Phase::Failed) => return begin(app),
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
	refresh(app);
}

fn refresh(app: &mut Tern) {
	let r = &mut app.reading;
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
		r.next = app.ui.now + 80.;
		app.ui.wake_at(r.next);
	}
	app.reading.frame = frame(app);
	player::sync(app);
}

fn frame(app: &Tern) -> (f32, f32, f32) {
	(app.ui.viewport.w, app.ui.viewport.h, super::zoom::factor(app))
}

pub(super) fn tick(app: &mut Tern) {
	let Some(phase) = app.reading.phase else {
		return;
	};
	if matches!(phase, Phase::Loading | Phase::Playing) && app.ui.now >= app.reading.next {
		refresh(app);
	} else if app.reading.frame != frame(app) {
		app.reading.frame = frame(app);
		player::sync(app);
	}
}
