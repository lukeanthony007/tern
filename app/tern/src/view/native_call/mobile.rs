//! Android owns the microphone and speaker. Only a final transcript crosses
//! the paired connection, as an atomic send to the chat that took the call.

use std::{sync::Arc, time::Duration};

use serde_json::json;
use stencil_platform::android::{SpeechEvent, recognize_speech};
use stencil_thread::{Builder, Qos};

use super::{
	Backend, Call, Message, Tern, defer, end, mount_page, receive,
	turn::{self, Target, Turn},
};
use crate::view::{
	reading::{self, Audio, Phase},
	softkeys,
};

pub(super) struct Phone {
	target:    Target,
	// Only the UI holds a strong reference. Mute, hangup and a new turn
	// invalidate both the recognizer and callbacks already waiting to run.
	capture:   Option<Arc<()>>,
	connected: bool,
	output:    Option<Audio>,
}

impl Call {
	fn phone(&mut self) -> &mut Phone {
		let Backend::Phone(phone) = &mut self.backend else {
			unreachable!()
		};
		phone
	}
}

pub(super) fn start(app: &mut Tern, pane: u64) -> Result<(), String> {
	let target = Target::capture(app, pane)
		.filter(|_| {
			app.session
				.focused()
				.is_some_and(|p| p.id == pane && turn::available(p))
		})
		.ok_or("Open a connected, idle OMP chat with an empty prompt to call.")?;
	let phone = Phone { target, capture: None, output: None, connected: false };
	mount_page(app, pane, Backend::Phone(Box::new(phone)))?;
	softkeys::resume(app, false);
	reading::pause_others(app, None);
	listen(app);
	Ok(())
}

pub(super) fn current(app: &Tern) -> bool {
	app.call.as_ref().is_some_and(|c| {
		app.session.focus_id() == Some(c.pane)
			&& matches!(&c.backend, Backend::Phone(phone) if phone.target.matches(app, c.pane))
	})
}

fn state(app: &mut Tern, phase: &str, level: f32, error: Option<String>) {
	let muted = app.call.as_ref().unwrap().state["muted"] == true;
	receive(
		app,
		Message::Event(json!({
			"type":"state", "phone":true, "phase":phase, "level":level, "muted":muted, "error":error
		})),
	);
}

pub(super) fn control(app: &mut Tern, kind: &str) {
	let Some(call) = &mut app.call else { return };
	match kind {
		"mute" => {
			let muted = call.state["muted"] != true;
			call.state["muted"] = json!(muted);
			if matches!(call.state["phase"].as_str(), Some("working" | "speaking" | "error")) {
				call.paint(&mut app.ui);
			} else {
				listen(app);
			}
		},
		"retry" if call.state["phase"] == "error" => {
			call.state["muted"] = json!(false);
			listen(app);
		},
		"hush" if call.phone().output.is_some() => listen(app),
		_ => {},
	}
}

enum Input {
	Meter(SpeechEvent),
	Finished(Result<String, String>),
}

fn listen(app: &mut Tern) {
	if !current(app) {
		return end(app);
	}
	let call = app.call.as_mut().unwrap();
	call.phone().output = None;
	call.phone().capture = None;
	if call.state["muted"] == true {
		return state(app, "muted", 0., None);
	}
	let root = call.nodes.root;
	let opening = if call.phone().connected {
		"opening"
	} else {
		"connecting"
	};
	let token = Arc::downgrade(call.phone().capture.insert(Arc::new(())));
	let active = token.clone();
	let (tx, rx) = flume::bounded(8);
	let wake = app.ui.receive(root, rx, move |ui, input| {
		let active = active.clone();
		defer(ui, move |app| {
			if active.strong_count() != 0 {
				heard(app, input);
			}
		});
	});
	state(app, opening, 0., None);
	let result = Builder::new("call-microphone", Qos::User).spawn(move || {
		let cancelled = || token.strong_count() == 0 || tx.is_disconnected();
		while !cancelled() {
			let result = recognize_speech(cancelled, |event| {
				if tx.try_send(Input::Meter(event)).is_ok() {
					wake.wake();
				}
			});
			if cancelled() {
				break;
			}
			let result = match result {
				Ok(None) => {
					// Android closes a recognition session on silence. Give the
					// service time to release its mic before requesting another.
					std::thread::sleep(Duration::from_millis(250));
					continue;
				},
				Ok(Some(text)) => Ok(text),
				Err(error) => Err(error),
			};
			let _ = tx.send(Input::Finished(result));
			wake.wake();
			break;
		}
	});
	if let Err(error) = result {
		heard(app, Input::Finished(Err(format!("Could not start microphone: {error}"))));
	}
}

fn heard(app: &mut Tern, input: Input) {
	if !current(app) {
		return end(app);
	}
	match input {
		Input::Meter(SpeechEvent::Ready) => {
			app.call.as_mut().unwrap().phone().connected = true;
			state(app, "listening", 0., None);
		},
		Input::Meter(SpeechEvent::Hearing(level)) => state(app, "hearing", level, None),
		Input::Meter(SpeechEvent::Processing) => state(app, "writing", 0., None),
		Input::Finished(result) => {
			let call = app.call.as_mut().unwrap();
			call.phone().capture = None;
			let pane = call.pane;
			match result.and_then(|text| Turn::submit(app, pane, &text)) {
				Err(error) => state(app, "error", 0., Some(error)),
				Ok(turn) => {
					state(app, "working", 0., None);
					receive(app, Message::Event(json!({"type":"sent"})));
					wait_for_reply(app, turn);
				},
			}
		},
	}
}

fn later(app: &mut Tern, delay: f64, f: impl FnOnce(&mut Tern) + 'static) {
	let root = app.call.as_ref().unwrap().nodes.root;
	app.ui.after_for(root, delay, move |ui| {
		defer(ui, move |app| {
			if app.call.as_ref().is_some_and(|c| c.nodes.root == root) {
				if current(app) {
					f(app);
				} else {
					end(app);
				}
			}
		});
	});
}

fn wait_for_reply(app: &mut Tern, mut turn: Turn) {
	later(app, 180., move |app| {
		let pane = app.call.as_ref().unwrap().pane;
		match turn.poll(app, pane) {
			Ok(None) => wait_for_reply(app, turn),
			Ok(Some(text)) if text.trim().is_empty() => listen(app),
			Ok(Some(text)) => {
				app.call.as_mut().unwrap().phone().output = Some(Audio::start(text.into(), false));
				playback(app);
			},
			Err(error) => state(app, "error", 0., Some(error)),
		}
	});
}

fn playback(app: &mut Tern) {
	let call = app.call.as_mut().unwrap();
	let speaking = call.state["phase"] == "speaking";
	let Some(output) = &mut call.phone().output else {
		return;
	};
	match output.poll() {
		Ok(Phase::Finished) => return listen(app),
		Ok(Phase::Playing) => {
			let level = output.level();
			if !speaking {
				state(app, "speaking", 0., None);
			}
			receive(app, Message::Event(json!({"type":"speaker", "level":level})));
		},
		Err(error) => {
			call.phone().output = None;
			return state(app, "error", 0., Some(error));
		},
		_ => {},
	}
	later(app, 75., playback);
}
