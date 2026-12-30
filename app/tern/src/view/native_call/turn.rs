//! One spoken prompt and its completed answer, bound to one live OMP chat.
//! No composer edits, terminal input, queued submissions or retries.

use serde_json::Value;
use stencil_term::{
	SurfaceState,
	status::State,
	surface::{Document, EpochId, InstanceUid, Kind, Node, Surface, SurfaceId, part},
};

use crate::{
	plugins::ops::agents,
	session::{Pane, hosts, shell_events},
	view::Tern,
};

const CHANGED: &str = "The call's chat or connection changed. Start a new call in the live chat.";

/// Stable across turns, not across a reconnect, replacement or new OMP session.
/// Matching deliberately does not require an idle or focused composer.
pub(super) struct Target {
	chat:        Identity,
	incarnation: u64,
	generation:  u64,
}

impl Target {
	pub(super) fn capture(app: &Tern, pane: u64) -> Option<Self> {
		let incarnation = connection(app, pane)?;
		let pane = app.session.pane(pane)?;
		Some(Self {
			chat: Identity::capture(pane)?,
			incarnation,
			generation: pane.term.as_ref()?.input_generation(),
		})
	}

	pub(super) fn matches(&self, app: &Tern, pane: u64) -> bool {
		connection(app, pane) == Some(self.incarnation)
			&& app.session.pane(pane).is_some_and(|pane| {
				pane
					.term
					.as_ref()
					.is_some_and(|term| term.input_generation() == self.generation)
					&& self.chat.matches(pane)
			})
	}
}

fn connection(app: &Tern, pane: u64) -> Option<u64> {
	let host = app.session.host(hosts::host_of(pane))?;
	(matches!(host.link.state, hosts::HostState::Connected)
		&& host
			.link
			.client()
			.is_none_or(|client| !client.holds_input()))
	.then_some(host.link.incarnation)
}

struct Identity {
	pane:     u64,
	screen:   u64,
	command:  u64,
	surface:  SurfaceId,
	document: InstanceUid,
	session:  String,
}

impl Identity {
	fn capture(pane: &Pane) -> Option<Self> {
		let surface = live(pane)?;
		Some(Self {
			pane:     pane.id,
			screen:   pane.term.as_ref()?.screen_id(),
			command:  pane.commands.generation,
			surface:  surface.key(),
			document: surface.doc().epoch().instance(),
			session:  session(pane)?.to_owned(),
		})
	}

	fn matches(&self, pane: &Pane) -> bool {
		pane.id == self.pane
			&& pane.commands.generation == self.command
			&& pane
				.term
				.as_ref()
				.is_some_and(|term| term.screen_id() == self.screen)
			&& session(pane) == Some(self.session.as_str())
			&& live(pane).is_some_and(|surface| {
				surface.key() == self.surface && surface.doc().epoch().instance() == self.document
			})
	}
}

fn session(pane: &Pane) -> Option<&str> {
	let reported = pane
		.term
		.as_ref()?
		.screen()
		.user_vars()
		.iter()
		.find(|(key, _)| key == shell_events::OMP_SESSION_VAR);
	// An explicit cleared/invalid handle must not revive a stale listed session.
	match reported {
		Some((_, value)) => shell_events::parse_omp_session(value),
		None => pane
			.agent
			.listed_omp_session
			.as_deref()
			.and_then(shell_events::parse_omp_session),
	}
}

fn live(pane: &Pane) -> Option<&Surface> {
	if agents::exited(pane)
		|| pane.hibernated
		|| pane.waking
		|| pane.handing_over()
		|| pane.restart_id.is_some()
	{
		return None;
	}
	let surfaces = pane.term.as_ref()?.screen().surfaces();
	let surface = surfaces.live()?;
	(surface.state() == SurfaceState::Live
		&& surface.listens()
		&& surface.chat()
		&& surfaces.app() == Some("omp")
		&& surfaces.features().send)
		.then_some(surface)
}

/// A shell that is actually running OMP is eligible; a shell or an agent
/// command without its live, ready native chat is not.
pub(super) fn available(pane: &Pane) -> bool {
	session(pane).is_some() && ready(pane).is_ok()
}

fn ready(pane: &Pane) -> Result<&Surface, String> {
	let surface = live(pane).ok_or(CHANGED)?;
	if !matches!(pane.state(), Some(State::Idle | State::Done))
		|| pane.agent.pending
		|| pane.agent.prompt.is_some()
		|| pane.agent.error.is_some()
		|| pane.unsent.is_some()
	{
		return Err(String::from("Finish the current chat turn before speaking."));
	}
	uninterrupted(surface)?;
	let draft = surface
		.composer_draft()
		.ok_or("The chat's prompt composer is unavailable.")?;
	if !draft.focused || !draft.text.is_empty() || draft.has_attachments {
		return Err(String::from("Finish or clear the chat's draft before speaking."));
	}
	let field = surface.doc().get(&draft.node_id).ok_or(CHANGED)?;
	if field.prop("sendable").and_then(Value::as_bool) != Some(true)
		|| part::in_staying_composer(surface.doc(), field)
	{
		return Err(String::from("The chat cannot accept a spoken prompt right now."));
	}
	Ok(surface)
}

/// Approvals, side questions, another draft and queued prompts never become
/// spoken replies, and are never answered or interrupted by this call.
fn uninterrupted(surface: &Surface) -> Result<(), String> {
	let doc = surface.doc();
	if doc.has_blocking_overlay()
		|| doc
			.focus()
			.and_then(|id| doc.get(id))
			.is_some_and(|field| part::in_staying_composer(doc, field))
	{
		return Err(String::from("The chat needs your attention. Continue in the chat."));
	}
	if let Some(dock) = doc.get("dock") {
		if agents::find(doc, dock, &|node| {
			part::asks(node)
				|| (part::chat(node) == Some(part::Chat::Queue)
					&& (!node.children().is_empty() || !node.text().trim().is_empty()))
		})
		.is_some()
		{
			return Err(String::from("The chat has another question or queued prompt."));
		}
		if agents::find(doc, dock, &|node| {
			node.kind() == Kind::Attachment
				|| (matches!(node.kind(), Kind::Editor | Kind::Input)
					&& part::in_prompt_composer(doc, node)
					&& (!node.text().is_empty()
						|| node
							.prop("attachments")
							.and_then(Value::as_array)
							.is_some_and(|items| !items.is_empty())
						|| node
							.prop("decor")
							.and_then(Value::as_array)
							.is_some_and(|items| !items.is_empty())))
		})
		.is_some()
		{
			return Err(String::from("The chat has another draft. Continue in the chat."));
		}
	}
	Ok(())
}

pub(super) struct Turn {
	target:         Target,
	reply:          Reply,
	accepted_until: f64,
}

impl Turn {
	pub(super) fn submit(app: &mut Tern, pane: u64, text: &str) -> Result<Self, String> {
		let text = text.trim();
		if text.is_empty() {
			return Err(String::from("The spoken prompt is empty."));
		}
		let target = Target::capture(app, pane).ok_or(CHANGED)?;
		let source = app.session.pane(pane).ok_or(CHANGED)?;
		let surface = ready(source)?;
		let reply = Reply::new(surface, text, source.signals.turns)?;
		let event = agents::native_prompt(source, text)?;
		let source = app.session.pane_mut(pane).ok_or(CHANGED)?;
		let term = source.term.as_mut().ok_or(CHANGED)?;
		if !term.send_surface_now(&event, target.generation) {
			return Err(String::from(CHANGED));
		}
		Ok(Self { target, reply, accepted_until: app.ui.now + 15_000.0 })
	}

	pub(super) fn poll(&mut self, app: &Tern, pane: u64) -> Result<Option<String>, String> {
		if !self.target.matches(app, pane) {
			return Err(String::from(CHANGED));
		}
		let pane = app.session.pane(pane).ok_or(CHANGED)?;
		if pane.agent.prompt.is_some() || pane.agent.error.is_some() || pane.unsent.is_some() {
			return Err(String::from("The chat received another prompt or could not continue."));
		}
		let answer = self
			.reply
			.poll(live(pane).ok_or(CHANGED)?, pane.state(), pane.signals.turns)?;
		if self.reply.prompt.is_none() && app.ui.now >= self.accepted_until {
			return Err(String::from("The chat did not accept the spoken prompt."));
		}
		Ok(answer)
	}
}

struct Mark {
	id:   String,
	born: EpochId,
}

impl Mark {
	fn new(doc: &Document, node: &Node) -> Self {
		Self { id: node.id().to_owned(), born: doc.birth_epoch(node) }
	}

	fn matches(&self, doc: &Document, node: &Node) -> bool {
		self.id == node.id() && self.born == doc.birth_epoch(node)
	}
}

struct Reply {
	text:           String,
	baseline:       EpochId,
	anchor:         Option<Mark>,
	prompt:         Option<Mark>,
	prompt_checked: Option<EpochId>,
	turns:          u32,
	seen:           Option<(EpochId, Option<State>, u32)>,
	working:        bool,
	finished:       bool,
}

impl Reply {
	fn new(surface: &Surface, text: &str, turns: u32) -> Result<Self, String> {
		let doc = surface.doc();
		let main = main(doc)?;
		Ok(Self {
			text: text.to_owned(),
			baseline: doc.epoch(),
			anchor: main
				.children()
				.iter()
				.rev()
				.filter_map(|id| doc.get(id))
				.find(|node| {
					matches!(part::chat(node), Some(part::Chat::Prompt | part::Chat::Reply))
						|| part::reply_shaped(node)
				})
				.map(|node| Mark::new(doc, node)),
			prompt: None,
			prompt_checked: None,
			turns,
			seen: None,
			working: false,
			finished: false,
		})
	}

	fn poll(
		&mut self,
		surface: &Surface,
		state: Option<State>,
		turns: u32,
	) -> Result<Option<String>, String> {
		if self.finished {
			return Err(String::from("This spoken turn has already finished."));
		}
		match state {
			Some(State::Blocked | State::Error) | None => {
				return Err(String::from(
					"The chat stopped or needs your attention. Continue in the chat.",
				));
			},
			Some(State::Working) => self.working = true,
			Some(State::Idle | State::Done) => {},
		}
		let completed = turns.wrapping_sub(self.turns);
		if completed > 1 {
			return Err(String::from("Another chat turn interrupted the spoken turn."));
		}
		if self.working && state == Some(State::Idle) && completed == 0 {
			return Err(String::from("The spoken turn was interrupted."));
		}
		let doc = surface.doc();
		let stamp = (doc.epoch(), state, turns);
		if self.seen == Some(stamp) {
			return Ok(None);
		}
		self.seen = Some(stamp);
		uninterrupted(surface)?;
		let main = main(doc)?;
		let start = match &self.anchor {
			Some(anchor) => {
				let at = main
					.children()
					.iter()
					.rposition(|id| id.as_ref() == anchor.id)
					.ok_or(CHANGED)?;
				if !doc
					.get(&anchor.id)
					.is_some_and(|node| anchor.matches(doc, node))
				{
					return Err(String::from(CHANGED));
				}
				at + 1
			},
			None => 0,
		};
		let mut answer = None;
		let mut found_prompt = false;
		for id in &main.children()[start..] {
			let node = doc.get(id).ok_or(CHANGED)?;
			let part = part::chat(node);
			if part::reply_shaped(node) && part != Some(part::Chat::Reply) {
				return Err(String::from("The spoken reply was interrupted or replaced."));
			}
			if !matches!(part, Some(part::Chat::Prompt | part::Chat::Reply)) {
				continue;
			}
			if !doc.birth_epoch(node).newer_than(Some(self.baseline)) {
				return Err(String::from(CHANGED));
			}
			if part == Some(part::Chat::Prompt) {
				found_prompt = true;
				if let Some(prompt) = &self.prompt {
					if !prompt.matches(doc, node) {
						return Err(String::from("Another prompt interrupted the spoken turn."));
					}
				} else {
					self.prompt = Some(Mark::new(doc, node));
				}
				let epoch = doc.subtree_epoch(node);
				if self.prompt_checked != Some(epoch) {
					if node.prop("hidden").and_then(Value::as_bool) == Some(true)
						|| agents::content(doc, node).trim() != self.text
					{
						return Err(String::from("The chat received a different prompt."));
					}
					self.prompt_checked = Some(epoch);
				}
			} else {
				if !found_prompt {
					return Err(String::from("Another reply arrived before the spoken prompt."));
				}
				answer = Some(node);
			}
		}
		if self.prompt.is_some() && !found_prompt {
			return Err(String::from("The spoken prompt was removed or replaced."));
		}
		if completed == 0 || state == Some(State::Working) {
			return Ok(None);
		}
		if self.prompt.is_none() {
			return Err(String::from("The chat finished without accepting the spoken prompt."));
		}
		let answer = answer.ok_or("The chat finished without an assistant reply.")?;
		if agents::find(doc, answer, &|node| {
			part::live(node) || node.prop("stream").and_then(Value::as_bool) == Some(true)
		})
		.is_some()
		{
			return Ok(None);
		}
		self.finished = true;
		// A visual-only answer finishes the turn and returns the call to
		// listening. Missing assistant content is still an error.
		let text = tern_surface::view::spoken_reply(doc, answer)
			.ok_or("The chat finished without a spoken reply.")?;
		Ok(Some(text))
	}
}

fn main(doc: &Document) -> Result<&Node, String> {
	doc.get("main")
		.filter(|node| node.parent() == Some(doc.root().id()))
		.ok_or_else(|| String::from("The live chat transcript is unavailable."))
}

#[cfg(test)]
mod tests {
	use std::{path::PathBuf, sync::Arc};

	use parking_lot::Mutex;
	use serde_json::{Value, json};
	use stencil_term::{Config, Inbox, Link, Screen, Terminal};

	use super::*;

	struct Written(Arc<Mutex<Vec<u8>>>);

	impl Link for Written {
		fn write(&mut self, bytes: &[u8]) {
			self.0.lock().extend_from_slice(bytes);
		}

		fn paste(&mut self, _: &str, _: Vec<(String, Vec<u8>)>) {
			panic!("voice must not paste");
		}

		fn clear(&mut self) {}

		fn resize(&mut self, _: u16, _: u16, _: u16, _: u16) {}

		fn exit_status(&mut self) -> Option<i32> {
			None
		}
	}

	struct Chat {
		screen: Screen,
		seq:    u64,
	}

	impl Chat {
		fn new() -> Self {
			let mut chat = Self {
				screen: Screen::with_config(80, 24, Config { surfaces: true, ..Config::default() }),
				seq:    0,
			};
			chat.say("q", json!({"q":"hello","v":[1],"app":"omp","features":["send"]}));
			chat.say("o", json!({"id":"s1","mode":"inline","role":"omp.session"}));
			chat.frame(json!([
				["add","main","s1",null,{"id":"main","k":"col","c":[message("old-user","omp.user","Old question"), message("old","omp.assistant","Old reply")]}],
				["add","dock","s1",null,{"id":"dock","k":"col","c":[{"id":"composer","k":"col","p":{"role":"omp.editor"},"c":[{"id":"input","k":"editor","p":{"text":"","sendable":true}}]}]}],
				["focus","input"]
			]));
			chat
		}

		fn say(&mut self, verb: &str, value: Value) {
			self
				.screen
				.feed(format!("\x1b_tsp;{verb};{value}\x1b\\").as_bytes());
		}

		fn frame(&mut self, ops: Value) {
			self.seq += 1;
			self.say("f", json!({"sf":"s1","s":self.seq,"ops":ops}));
		}

		fn add(&mut self, node: Value) {
			self.frame(json!([["add", node["id"], "main", null, node]]));
		}

		fn surface(&self) -> &Surface {
			self.screen.surfaces().live().unwrap()
		}

		fn reply(&self) -> Reply {
			Reply::new(self.surface(), "Spoken question", 4).unwrap()
		}
	}

	fn message(id: &str, role: &str, text: &str) -> Value {
		json!({"id":id,"k":"col","p":{"role":role},"c":[{"id":format!("{id}.md"),"k":"md","p":{"text":text}}]})
	}

	#[test]
	fn completed_answer_is_bound_to_prompt_and_excludes_work_and_previous_messages() {
		let mut chat = Chat::new();
		let mut reply = chat.reply();
		assert_eq!(reply.poll(chat.surface(), Some(State::Done), 4).unwrap(), None);
		chat.add(message("user", "omp.user", "Spoken question"));
		chat.add(message("commentary", "omp.assistant", "Working on it."));
		chat.add(json!({"id":"tool","k":"tool","p":{"name":"bash"},"c":[{"id":"output","k":"md","p":{"text":"Tool output"}}]}));
		assert_eq!(reply.poll(chat.surface(), Some(State::Working), 4).unwrap(), None);
		chat.add(json!({"id":"answer","k":"col","p":{"role":"omp.assistant"},"c":[
			{"id":"reason","k":"md","p":{"role":"omp.thinking","text":"Private reasoning"}},
			{"id":"hidden","k":"md","p":{"hidden":true,"text":"Hidden content"}},
			{"id":"nested","k":"col","c":[{"id":"nested-md","k":"md","p":{"text":"Nested tool material"}}]},
			{"id":"prose","k":"md","p":{"text":"**The answer.**"}}
		]}));
		assert_eq!(reply.poll(chat.surface(), Some(State::Working), 4).unwrap(), None);
		assert_eq!(
			reply.poll(chat.surface(), Some(State::Done), 5).unwrap(),
			Some(String::from("The answer."))
		);
		assert!(reply.poll(chat.surface(), Some(State::Done), 5).is_err(), "never play twice");
	}

	#[test]
	fn finished_diagrams_return_to_listening_without_speaking_the_source() {
		let mut chat = Chat::new();
		let mut reply = chat.reply();
		chat.add(message("user", "omp.user", "Spoken question"));
		chat.add(message("answer", "omp.assistant", "```mermaid\ngraph LR\nA --> B\n```"));
		assert_eq!(reply.poll(chat.surface(), Some(State::Done), 5).unwrap(), Some(String::new()));
		assert!(reply.poll(chat.surface(), Some(State::Done), 5).is_err());
	}

	#[test]
	fn a_fast_completed_turn_does_not_require_observing_working() {
		let mut chat = Chat::new();
		let mut reply = chat.reply();
		chat.add(message("user", "omp.user", "Spoken question"));
		chat.add(message("answer", "omp.assistant", "Fast answer"));
		assert_eq!(
			reply.poll(chat.surface(), Some(State::Done), 5).unwrap(),
			Some(String::from("Fast answer"))
		);
	}

	#[test]
	fn other_prompts_even_identical_ones_and_interrupted_replies_are_not_spoken() {
		for interruption in [
			"other-prompt",
			"same-prompt",
			"aborted",
			"blocked",
			"idle",
			"replaced",
			"removed",
			"draft",
			"edited",
		] {
			let mut chat = Chat::new();
			let mut reply = chat.reply();
			chat.add(message("user", "omp.user", "Spoken question"));
			chat.add(message("answer", "omp.assistant", "Incomplete answer"));
			assert_eq!(reply.poll(chat.surface(), Some(State::Working), 4).unwrap(), None);
			let (state, turns) = match interruption {
				"other-prompt" | "same-prompt" => {
					chat.add(message(
						"other",
						"omp.user",
						if interruption == "same-prompt" {
							"Spoken question"
						} else {
							"Another question"
						},
					));
					(Some(State::Done), 5)
				},
				"aborted" => {
					chat.frame(json!([["set","answer",{"role":"omp.assistant.aborted"}]]));
					(Some(State::Done), 5)
				},
				"blocked" => (Some(State::Blocked), 4),
				"idle" => (Some(State::Idle), 4),
				"replaced" => {
					chat.frame(json!([["del", "old"]]));
					(Some(State::Done), 5)
				},
				"removed" => {
					chat.frame(json!([["del", "user"]]));
					(Some(State::Done), 5)
				},
				"draft" => {
					chat.frame(json!([["set","input",{"text":"Another draft"}]]));
					(Some(State::Done), 5)
				},
				"edited" => {
					chat.frame(json!([["set","user.md",{"text":"Replaced question"}]]));
					(Some(State::Done), 5)
				},
				_ => unreachable!(),
			};
			assert!(reply.poll(chat.surface(), state, turns).is_err(), "{interruption}");
		}
	}

	#[test]
	fn a_different_first_prompt_and_a_permission_overlay_stop_playback() {
		for permission in [false, true] {
			let mut chat = Chat::new();
			let mut reply = chat.reply();
			chat.add(message(
				"user",
				"omp.user",
				if permission {
					"Spoken question"
				} else {
					"Not our prompt"
				},
			));
			chat.add(message("answer", "omp.assistant", "Never play this"));
			if permission {
				chat.frame(json!([["add","permission","s1",null,{"id":"permission","k":"col","p":{"role":"omp.overlay.permission"}}]]));
			}
			assert!(reply.poll(chat.surface(), Some(State::Done), 5).is_err());
		}
	}

	#[test]
	fn native_ready_rejects_drafts_and_pins_a_shell_running_omp() {
		let chat = Chat::new();
		let mut session = crate::session::Session::new(
			crate::settings::Settings::default(),
			PathBuf::from("/tmp"),
			true,
		);
		let mut pane = session.panes.remove(0);
		let written = Arc::new(Mutex::new(Vec::new()));
		pane.term = Some(Terminal::remote(chat.screen, Written(Arc::clone(&written)), &Inbox::new()));
		pane.agent.command = None;
		pane.agent.listed_omp_session = Some(String::from("/tmp/call.jsonl"));
		pane
			.term
			.as_mut()
			.unwrap()
			.screen_mut()
			.feed(b"\x1b]7501;state=idle:app=omp\x07");
		assert!(available(&pane), "native OMP in a shell needs no agent launch command");
		let identity = Identity::capture(&pane).unwrap();
		let event = agents::native_prompt(&pane, "Spoken question").unwrap();
		assert_eq!(event, json!({"ev":"send","sf":"s1","id":"input","text":"Spoken question"}));
		assert!(written.lock().is_empty(), "preparing a native event never types or queues it");
		let term = pane.term.as_mut().unwrap();
		let generation = term.input_generation();
		assert!(term.send_surface_now(&event, generation));
		let bytes = String::from_utf8(std::mem::take(&mut *written.lock())).unwrap();
		let events: Vec<Value> = bytes
			.split("\x1b_tsp;e;")
			.skip(1)
			.map(|packet| serde_json::from_str(packet.split("\x1b\\").next().unwrap()).unwrap())
			.collect();
		assert_eq!(events, vec![event], "one atomic native prompt reaches the live program");
		pane.term.as_mut().unwrap().screen_mut().feed(b"\x1b_tsp;f;{\"sf\":\"s1\",\"s\":2,\"ops\":[[\"set\",\"input\",{\"text\":\"My draft\"}]]}\x1b\\");
		assert!(!available(&pane));
		assert!(identity.matches(&pane), "draft changes are not chat replacement");
		pane.agent.listed_omp_session = Some(String::from("/tmp/new-chat.jsonl"));
		assert!(!identity.matches(&pane));
		pane.agent.listed_omp_session = Some(String::from("/tmp/call.jsonl"));
		pane.commands.generation += 1;
		assert!(!identity.matches(&pane), "restarting the same command is a replacement");
		pane.commands.generation -= 1;
		pane
			.term
			.as_mut()
			.unwrap()
			.screen_mut()
			.feed(b"\x1b_tsp;q;{\"q\":\"hello\",\"v\":[1],\"app\":\"omp\",\"features\":[]}\x1b\\");
		assert!(!available(&pane));
		assert!(agents::native_prompt(&pane, "Do not type this").is_err());
		assert!(written.lock().is_empty(), "missing native send must never fall back to typing");
	}

	#[test]
	fn done_before_the_final_markdown_frame_does_not_speak_a_partial() {
		let mut chat = Chat::new();
		let mut reply = chat.reply();
		chat.add(message("user", "omp.user", "Spoken question"));
		chat.add(json!({"id":"answer","k":"col","p":{"role":"omp.assistant"},"c":[
			{"id":"answer.md","k":"md","p":{"text":"Partial","stream":true}}
		]}));
		assert_eq!(reply.poll(chat.surface(), Some(State::Done), 5).unwrap(), None);
		chat.frame(json!([["set","answer.md",{"text":"The complete answer.","stream":null}]]));
		assert_eq!(
			reply.poll(chat.surface(), Some(State::Done), 5).unwrap(),
			Some(String::from("The complete answer."))
		);
	}

	#[test]
	fn transient_welcome_or_notice_removal_does_not_replace_the_chat() {
		let mut chat = Chat::new();
		chat.add(
			json!({"id":"notice","k":"text","p":{"role":"omp.notice.info","text":"Transient notice"}}),
		);
		let mut reply = chat.reply();
		chat.frame(json!([["del", "notice"]]));
		chat.add(message("user", "omp.user", "Spoken question"));
		chat.add(message("answer", "omp.assistant", "The answer"));
		assert_eq!(
			reply.poll(chat.surface(), Some(State::Done), 5).unwrap(),
			Some(String::from("The answer"))
		);
	}

	#[test]
	fn completion_without_a_reply_stops_instead_of_waiting_forever() {
		let mut chat = Chat::new();
		let mut reply = chat.reply();
		chat.add(message("user", "omp.user", "Spoken question"));
		assert!(reply.poll(chat.surface(), Some(State::Done), 5).is_err());
	}

	#[test]
	fn live_reasoning_and_a_tool_only_completion_are_never_spoken() {
		let mut chat = Chat::new();
		let mut reply = chat.reply();
		chat.add(message("user", "omp.user", "Spoken question"));
		chat.add(json!({"id":"answer","k":"col","p":{"role":"omp.assistant"},"c":[
			{"id":"thought","k":"md","p":{"role":"omp.thinking.live","text":"Private reasoning"}}
		]}));
		assert_eq!(reply.poll(chat.surface(), Some(State::Done), 5).unwrap(), None);
		chat.frame(json!([["set","thought",{"role":"omp.thinking","live":false}]]));
		assert!(reply.poll(chat.surface(), Some(State::Done), 5).is_err());
	}
}
