use serde_json::{Value, json};
use stencil_ui::{Document, ui};
use tern_icons::Icon;

use super::{Call, Tern};

#[derive(Clone)]
pub(super) enum Action {
	Chat,
	Return,
	End,
	Expand,
	Options,
	Canvas,
	Watch,
	Command(&'static str),
	Playback(&'static str),
	Volume(f64),
	Device(String),
	Patience(&'static str),
}

pub(super) fn act(app: &mut Tern, action: Action) {
	let Some(c) = &mut app.call else {
		return;
	};
	match action {
		Action::Chat if c.options => {
			c.options = false;
			c.paint(&mut app.ui);
		},
		Action::Chat => super::page(app, true),
		Action::Return => super::page(app, false),
		Action::End => super::end(app),
		Action::Expand => {
			c.presenting = !c.presenting;
			c.paint(&mut app.ui);
		},
		Action::Options => {
			c.options = !c.options;
			if c.options {
				c.send(json!({"type":"devices"}));
			}
			c.paint(&mut app.ui);
		},
		Action::Canvas => {
			let open = !c.drawing;
			c.options = false;
			c.send(json!({"type":"canvas","open":open}));
			super::board(app, open, None);
		},
		Action::Watch => {
			let task = app.ui.input_value(c.nodes.task).trim();
			if task.is_empty() {
				app.ui.focus(c.nodes.task);
				return;
			}
			c.send(json!({"type":"watch","task":task}));
		},
		#[cfg(target_os = "android")]
		Action::Command(kind) => super::mobile::control(app, kind),
		#[cfg(not(target_os = "android"))]
		Action::Command(kind) => c.send(json!({"type":kind})),
		Action::Playback(key) => c.send(json!({"type":"playback","action":key})),
		Action::Volume(change) => {
			let next = c.state["volume"].as_f64().unwrap_or(1.0) + change;
			c.send(json!({"type":"volume","value":next.clamp(0.0,1.0)}));
		},
		Action::Device(value) => c.send(json!({"type":"device","value":value})),
		Action::Patience(value) => c.send(json!({"type":"patience","value":value})),
	}
}

impl Call {
	pub(super) fn send(&self, command: Value) {
		let commands = match &self.backend {
			super::Backend::Worker(commands) => commands,
			#[cfg(target_os = "android")]
			super::Backend::Phone(_) => return,
		};
		if let Err(flume::TrySendError::Full(_)) = commands.try_send(command) {
			tracing::warn!("Style call worker is not accepting controls");
		}
	}

	pub(super) fn paint(&mut self, doc: &mut Document) {
		use Action::Command;
		let s = &self.state;
		let n = &mut self.nodes;
		let muted = s["muted"] == true;
		let deaf = s["deafened"] == true;
		let mute = if deaf {
			"Undeafen"
		} else if muted {
			"Unmute"
		} else {
			"Mute"
		};
		let phase = s["phase"].as_str().unwrap_or_default();
		let status = match phase {
			"listening" | "hearing" => "Listening",
			"writing" => "Transcribing",
			"opening" => "Starting microphone",
			"working" => "Thinking",
			"speaking" if s["paused"] == true => "Paused",
			"speaking" => "Speaking",
			"muted" => "Muted",
			"deafened" => "Deafened",
			"error" => "Call error",
			"asleep" => "Paused",
			"reconnecting" => "Reconnecting",
			_ => "Connecting",
		};
		let video = s["video"].as_str();
		let camera = video == Some("camera");
		let screen = video == Some("screen");
		let phone = s["phone"] == true;
		let share = !phone && s["canShare"] != false;
		let draw = if self.drawing {
			"Hide canvas"
		} else {
			"Show canvas"
		};
		let error = s["error"].as_str().unwrap_or_default();
		doc.toggle_class(n.root, "tn-call-phone", phone);
		doc.set_text(n.phase, status);
		doc.set_attr(n.activity, "hidden", !self.presenting && !self.drawing);
		doc.set_text(n.summary, status);
		doc.toggle_class(n.mic, "hearing", phase == "hearing");
		doc.set_text(n.error, error);
		doc.set_attr(n.error, "hidden", error.is_empty());
		doc.set_attr(n.person, "hidden", self.presenting || self.drawing);
		doc.set_attr(n.board, "hidden", self.presenting || !self.drawing);
		doc.set_attr(n.preview, "hidden", video.is_none());
		doc.set_attr(
			n.preview,
			"title",
			if self.presenting {
				"Shrink video"
			} else {
				"Expand video"
			},
		);
		doc.toggle_class(n.preview, "expanded", self.presenting);
		doc.toggle_class(n.face, "thinking", phase == "working");
		doc.toggle_class(n.face, "speaking", phase == "speaking" && s["paused"] != true);
		doc.toggle_class(n.face, "muted", muted);
		ui!(patch doc, n.controls =>
			<div class="tn-call-controls" role="group" aria-label="Call controls">
				if matches!(phase, "error" | "asleep") {
					<button title="Retry microphone" on:click={Command("retry")}><i:refresh/></button>
				}
				<button class:muted={muted} title={mute} aria-label={mute} on:click={Command("mute")}><i:mic/></button>
				if share || camera {
					<button class:on={camera} title={if camera { "Turn camera off" } else { "Turn camera on" }} on:click={Command("camera")}><i:video/></button>
				}
				if share || screen {
					<button class:on={screen} title={if screen { "Stop sharing screen" } else { "Share screen" }} on:click={Command("screen")}><i:monitor/></button>
				}
				if !phone {
					<button class:on={self.drawing} title={draw} on:click={Action::Canvas}><i:brush-pen/></button>
					<button class="tn-call-to-chat" title="Open chat" on:click={Action::Chat}><i:message/></button>
					<button title="More options" class:on={self.options} on:click={Action::Options}><i:more/></button>
				} else if phase == "speaking" {
					<button title="Stop speaking" aria-label="Stop speaking" on:click={Command("hush")}><i:stop/></button>
				}
				<button title="End call" class="tn-call-end" on:click={Action::End}><i:phone/></button>
			</div>
		);
		ui!(patch doc, n.mini =>
			<div class="tn-call-mini" role="group" aria-label="Active call">
				<button class="tn-call-return" aria-label="Return to call" on:click={Action::Return}>
					<i:phone/><span class="tn-call-status">{status}</span>
					<span class="tn-call-receipt"><i:check/>"Sent"</span>
					if video.is_some() { <i:{if camera { Icon::Video } else { Icon::Monitor }}/> }
				</button>
				<button title={mute} class:muted={muted} on:click={Command("mute")}><i:mic/></button>
				<button title="End call" class="tn-call-end" on:click={Action::End}><i:phone/></button>
			</div>
		);
		doc.set_attr(n.options, "hidden", !self.options);
		if !self.options {
			return;
		}
		let volume = s["volume"].as_f64().unwrap_or(1.0);
		let paused = s["paused"] == true;
		let patience =
			[("patient", "Patient"), ("balanced", "Balanced"), ("responsive", "Responsive")];
		let devices = s["devices"]
			.as_array()
			.into_iter()
			.flatten()
			.filter_map(|d| Some((d["id"].as_str()?, d["label"].as_str()?)));
		ui!(patch doc, n.options =>
			<div class="tn-call-options" role="group" aria-label="Call settings">
				<div class="tn-call-row">
					<button title="Back a phrase" on:click={Action::Playback("back")}><i:undo/></button>
					<button title={if paused { "Resume" } else { "Pause" }} on:click={Action::Playback(if paused { "resume" } else { "pause" })}>
						<i:{if paused { Icon::Play } else { Icon::Pause }}/>
					</button>
					<button title="Forward a phrase" on:click={Action::Playback("forward")}><i:redo/></button>
					<button title="Volume down" on:click={Action::Volume(-0.1)}><i:minus/></button>
					<span>{format!("{:.0}%",volume * 100.0)}</span>
					<button title="Volume up" on:click={Action::Volume(0.1)}><i:plus/></button>
				</div>
				if phase == "speaking" { <button on:click={Command("hush")}>"Stop speaking"</button> }
				<button on:click={Command("replay")}>"Replay last reply"</button>
				<button on:click={Command("deafen")}>"Deafen" if deaf { <i:check/> }</button>
				<button on:click={Command("thinking")}>"Thinking sound" if s["thinking"] == true { <i:check/> }</button>
				if let Some(watch) = s["watch"].as_str() {
					<span>{watch}</span><button on:click={Command("unwatch")}>"Stop watching"</button>
				} else if video.is_some() && s["canWatch"] == true {
					<input ref={&mut n.task} placeholder="What should I watch for?" aria-label="Watch condition"/>
					<button on:click={Action::Watch}>"Start watching"</button>
				}
				<span>"When I pause"</span>
				for (id, label) in patience, key = id {
					<button on:click={Action::Patience(id)}>{label} if s["patience"] == id { <i:check/> }</button>
				}
				<span>"Microphone"</span>
				<button on:click={Action::Device(String::new())}>"System default" if s["device"].as_str().unwrap_or_default().is_empty() { <i:check/> }</button>
				for (id, label) in devices, key = id.to_owned() {
					<button on:click={Action::Device(id.to_owned())}><span>{label}</span> if s["device"] == id { <i:check/> }</button>
				}
			</div>
		);
	}
}
