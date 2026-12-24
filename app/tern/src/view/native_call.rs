//! Style's call is the page below a pane's real chat. Keep its grid, input,
//! scroll anchor and agent alive; the worker owns media, never the interface.

pub(super) mod board;
mod controls;
mod glow;
#[cfg(all(target_os = "linux", hosts))]
mod transport;

#[cfg(target_os = "android")]
mod mobile;
#[cfg(any(target_os = "android", all(test, target_os = "linux")))]
mod turn;

use controls::Action;
use serde_json::{Value, json};
use stencil_canvas::view::CanvasView;
use stencil_termview::GridHandle;
use stencil_ui::{
	Document, EventKind, ImageKey, Key, NodeId, PaintCx, Painted, ScrollPhase, gfx, ui,
};
use tern_icons::Icon;

use super::{Tern, defer};

pub(super) const SHEET: stencil_ui::Sheet =
	stencil_ui::sheet!("../../styles/native-call.css", effects, image = "omp-intro");

pub(super) fn available(pane: u64) -> bool {
	#[cfg(all(target_os = "linux", hosts))]
	{
		use crate::session::hosts;
		hosts::on_this_machine(hosts::host_of(pane)) && transport::launcher().is_some()
	}
	#[cfg(not(all(target_os = "linux", hosts)))]
	{
		let _ = pane;
		cfg!(target_os = "android")
	}
}

pub(super) fn start(app: &mut Tern, pane: u64) {
	if let Some(call) = &app.call {
		if call.pane == pane {
			page(app, false);
		} else {
			failed(&mut app.ui, "End the other call before calling another agent.");
		}
		return;
	}
	#[cfg(target_os = "android")]
	if let Err(error) = mobile::start(app, pane) {
		end(app);
		failed(&mut app.ui, &error);
	}
	#[cfg(all(target_os = "linux", hosts))]
	if available(pane)
		&& let Some(launcher) = transport::launcher()
		&& let Err(error) = transport::start(app, pane, launcher)
	{
		end(app);
		failed(&mut app.ui, &error);
	}
}

fn failed(ui: &mut Document, error: &str) {
	tracing::warn!(%error, "Style call unavailable");
	stencil_kit::toast_level(ui, stencil_kit::ToastLevel::Error, "Style call", error);
}

enum Message {
	Event(Value),
	Frame(gfx::ImageData),
	Ended(Result<(), String>),
}

enum Backend {
	Worker(flume::Sender<Value>),
	#[cfg(target_os = "android")]
	Phone(Box<mobile::Phone>),
}

pub(super) struct Call {
	pane:       u64,
	grid:       GridHandle,
	nodes:      Nodes,
	backend:    Backend,
	state:      Value,
	started:    f64,
	chat:       bool,
	visible:    bool,
	options:    bool,
	presenting: bool,
	drawing:    bool,
	board_seen: bool,
	board:      Option<board::Board>,
	image:      Option<ImageKey>,
}

#[derive(Default)]
struct Nodes {
	root:     NodeId,
	head:     NodeId,
	activity: NodeId,
	person:   NodeId,
	face:     NodeId,
	phase:    NodeId,
	mic:      NodeId,
	error:    NodeId,
	board:    NodeId,
	preview:  NodeId,
	controls: NodeId,
	options:  NodeId,
	mini:     NodeId,
	task:     NodeId,
}

/// A wheel notch towards the live edge only pages down when the chat was
/// already following it before that gesture. Never intercept grid history,
/// nested scrollers, trackpad momentum, canvas pan or pane zoom.
pub(super) fn bind(ui: &mut Document, grid: GridHandle, pane: u64) {
	if !available(pane) && !cfg!(test) {
		return;
	}
	let node = grid.root();
	ui.on_capture_event(node, EventKind::Wheel, move |ui, ev| {
		if !ui.has_class(node, "call-chat")
			|| ev.mods.primary
			|| ev.mods.alt
			|| ev.mods.shift
			|| ev.momentum != ScrollPhase::None
			|| ev.delta.y <= 0.0
			|| ev.delta.y < ev.delta.x.abs()
			|| !grid.get(ui).is_some_and(stencil_termview::Grid::follows)
			|| ui
				.closest(ev.target, ".tv-dock, .sf-picker, .sf-overlay, pre")
				.is_some()
		{
			return;
		}
		ev.prevent();
		ev.stop();
		defer(ui, move |app| travel(app, pane, false));
	});
	ui.on_capture_event(node, EventKind::KeyDown, move |ui, ev| {
		if ev.mods.primary || ev.mods.alt || ev.mods.secondary {
			return;
		}
		let above = ui.has_class(node, "call-above");
		let down = ev.key == Some(Key::PageDown)
			&& ui.has_class(node, "call-chat")
			&& grid.get(ui).is_some_and(stencil_termview::Grid::follows);
		if down || (above && matches!(ev.key, Some(Key::PageUp | Key::Escape))) {
			ev.prevent();
			ev.stop();
			defer(ui, move |app| travel(app, pane, above));
		} else if above && matches!(ev.key, Some(Key::Char(_) | Key::Backspace)) {
			defer(ui, move |app| travel(app, pane, true));
		}
	});
}

fn mount(
	app: &mut Tern,
	pane: u64,
	commands: flume::Sender<Value>,
	rx: flume::Receiver<Message>,
) -> Result<(), String> {
	mount_page(app, pane, Backend::Worker(commands))?;
	let root = app.call.as_ref().unwrap().nodes.root;
	app.ui.receive(root, rx, move |ui, message| {
		defer(ui, move |app| {
			if app.call.as_ref().is_some_and(|c| c.nodes.root == root) {
				receive(app, message);
			}
		})
	});
	Ok(())
}

fn mount_page(app: &mut Tern, pane: u64, backend: Backend) -> Result<(), String> {
	let grid = app
		.stage
		.grid_handle(pane)
		.ok_or("The chat is no longer open.")?;
	let ui = &mut app.ui;
	let body = ui.parent(grid.root()).ok_or("The chat has closed.")?;
	let mut n = Nodes::default();
	let root = ui!(retain ui, body =>
		<div class="tn-call">
			<div class="tn-call-stage" role="region" aria-label="Voice call">
				<div class="tn-call-head">
					<span ref={&mut n.head} class="tn-call-time" role="timer"/>
					<span class="tn-call-status" hidden ref={&mut n.activity} role="status"/>
					<button class="tn-call-chat" on:click={Action::Chat}><i:chev-up/>"Chat"</button>
				</div>
				<div class="tn-call-content">
					<div ref={&mut n.person} class="tn-call-person">
						<div ref={&mut n.face} class="tn-call-face">
							<i:app-omp class="tn-call-mark"/>
							<span class="tn-call-wave" aria-hidden="true">
								<span/><span/><span/><span/><span/><span/><span/>
							</span>
							<span class="tn-call-pulse" role="status" aria-label="Sent"/>
						</div>
						<span class="tn-call-name">"OMP"</span>
						<span ref={&mut n.phase} role="status" class="tn-call-phase"/>
					</div>
					<div ref={&mut n.board} class="tn-call-canvas" hidden/>
					<button ref={&mut n.preview} class="tn-call-preview" title="Expand video" hidden on:click={Action::Expand}/>
				</div>
				<div ref={&mut n.mic} class="tn-call-mic" aria-hidden="true"/>
				<div ref={&mut n.error} class="tn-call-error" role="alert"/>
				<div ref={&mut n.controls} class="tn-call-controls"/>
				<div ref={&mut n.options} class="tn-call-options" hidden/>
			</div>
			<div ref={&mut n.mini} class="tn-call-mini"/>
		</div>
	);
	n.root = root;
	ui.set_painted(n.preview, Preview::default());
	ui.set_painted(n.mic, glow::Glow::default());
	ui.on_action::<Action>(root, move |ui, action| {
		let action = action.clone();
		defer(ui, move |app| {
			if app.call.as_ref().is_some_and(|c| c.nodes.root == root) {
				controls::act(app, action);
			}
		});
		true
	});
	ui.on_event(root, EventKind::Wheel, move |ui, ev| {
		if ev.mods.primary
			|| ev.momentum != ScrollPhase::None
			|| ev.delta.y >= 0.0
			|| -ev.delta.y < ev.delta.x.abs()
			|| ui
				.closest(ev.target, ".tn-call-canvas, .tn-call-options")
				.is_some()
		{
			return;
		}
		ev.stop();
		ev.prevent();
		defer(ui, move |app| travel(app, pane, true));
	});
	ui.on_event(root, EventKind::KeyDown, move |ui, ev| {
		if matches!(ev.key, Some(Key::Escape | Key::PageUp)) {
			ev.prevent();
			ev.stop();
			ui.emit(root, Action::Chat);
		}
	});
	let mut call = Call {
		pane,
		grid,
		backend,
		nodes: n,
		started: ui.now,
		state: json!({"phase":"connecting", "phone":cfg!(target_os = "android")}),
		chat: false,
		options: false,
		visible: true,
		drawing: false,
		board_seen: false,
		presenting: false,
		board: None,
		image: None,
	};
	call.paint(ui);
	ui.add_class(grid.root(), "call-grid");
	ui.add_class(grid.root(), "call-above");
	app.call = Some(call);
	theme_changed(app);
	clock(app);
	Ok(())
}

fn clock(app: &mut Tern) {
	let Some(c) = app.call.as_ref() else {
		return;
	};
	let root = c.nodes.root;
	let elapsed = (app.ui.now - c.started).max(0.0) as u64;
	let time = super::record::clock(std::time::Duration::from_millis(elapsed));
	app.ui
		.set_text(c.nodes.head, &format!("Voice call   {time}"));
	app.ui
		.after_for(root, (1000 - elapsed % 1000) as f64, move |doc| {
			defer(doc, move |app| {
				if app.call.as_ref().is_some_and(|c| c.nodes.root == root) {
					clock(app);
				}
			})
		});
}

fn travel(app: &mut Tern, pane: u64, chat: bool) {
	if app
		.call
		.as_ref()
		.is_some_and(|c| c.pane == pane && c.chat != chat)
	{
		page(app, chat);
	}
}

/// Android Back returns to the chat, where the compact call controls remain.
pub(super) fn back(app: &mut Tern) -> bool {
	if !app.call.as_ref().is_some_and(|c| c.visible && !c.chat) {
		return false;
	}
	controls::act(app, Action::Chat);
	true
}

fn page(app: &mut Tern, chat: bool) {
	let Some(c) = &mut app.call else {
		return;
	};
	c.chat = chat;
	c.options = false;
	let ui = &mut app.ui;
	ui.toggle_class(c.grid.root(), "call-above", !chat);
	ui.toggle_class(c.grid.root(), "call-chat", chat);
	ui.toggle_class(c.nodes.root, "reading", chat);
	ui.set_attr(c.nodes.options, "hidden", true);
	if !chat && c.drawing {
		if let Some(board) = &c.board {
			board.refresh(ui);
		}
	} else if c.state["phone"] != true
		&& let Some(grid) = c.grid.get(ui)
	{
		ui.focus(grid.input());
	}
	if !chat && c.state["phone"] == true {
		super::softkeys::resume(app, false);
	}
}

pub(super) fn sync(app: &mut Tern) {
	#[cfg(target_os = "android")]
	if app.call.is_some() && !mobile::current(app) {
		end(app);
		return;
	}
	let Some(c) = &mut app.call else {
		return;
	};
	if !app.ui.contains(c.nodes.root) || app.stage.grid_handle(c.pane) != Some(c.grid) {
		end(app);
		return;
	}
	let visible = app
		.stage
		.pane_root(c.pane)
		.is_some_and(|root| !app.ui.has_class(root, "off"));
	if c.visible != visible {
		c.visible = visible;
		c.send(json!({"type":"visible", "visible":visible}));
	}
}

pub(super) fn end(app: &mut Tern) {
	if app.call.as_ref().is_some_and(|c| c.board.is_some()) {
		board::closing(app);
	}
	let Some(c) = app.call.take() else {
		return;
	};
	c.send(json!({"type":"end"}));
	let ui = &mut app.ui;
	if ui.contains(c.nodes.root) {
		ui.discard(c.nodes.root);
	}
	if ui.contains(c.grid.root()) {
		for class in ["call-above", "call-chat", "call-grid"] {
			ui.remove_class(c.grid.root(), class);
		}
		if c.state["phone"] != true
			&& app.session.focus_id() == Some(c.pane)
			&& let Some(g) = c.grid.get(ui)
		{
			ui.focus(g.input());
		}
	}
}

/// Send the displayed appearance before the first prompt, even if the
/// whiteboard hasn't been opened. The media worker has no visible window.
pub(super) fn theme_changed(app: &mut Tern) {
	if let Some(call) = &app.call {
		call.send(json!({"type":"canvas.theme","dark":app.theme == stencil_kit::Theme::Dark}));
		if let Some(board) = &call.board {
			board.theme_changed(&mut app.ui);
		}
	}
}

pub(super) fn canvas(app: &Tern) -> Option<&CanvasView> {
	app.call.as_ref()?.board.as_ref().map(board::Board::view)
}

/// The board stays mounted while reading chat or showing the caller.
pub(super) fn showing_canvas(app: &Tern, pane: u64) -> bool {
	app.call
		.as_ref()
		.is_some_and(|call| call.pane == pane && call.visible && call.drawing && !call.chat)
}

/// Scripts use the chat's real pane id, never the internal canvas shortcut key.
pub(super) fn owns(app: &Tern, id: u64) -> bool {
	app.call.as_ref().is_some_and(|call| call.pane == id)
}

/// A read must not raise the board, but it needs the area a first edit will
/// occupy.
pub(super) fn prepare_board(app: &mut Tern) {
	let Some(call) = &app.call else { return };
	if call.board.is_some() {
		return;
	}
	let node = call.nodes.board;
	let size = app.ui.box_size(call.nodes.person);
	let mounted = board::Board::mount(app, node);
	if size.w > 0.0 && size.h > 0.0 {
		mounted
			.view()
			.edit(&mut app.ui, |editor, _| editor.set_view(size.as_dsize().into()));
	}
	app.call.as_mut().unwrap().board = Some(mounted);
}

/// Reveal the first accepted drawing, never a failed batch or an edit to a
/// board the user has already put away. Leave the chat scroll position alone.
pub(super) fn edited(app: &mut Tern, id: u64) {
	if let Some(call) = &app.call
		&& call.pane == id
		&& !call.board_seen
	{
		call.send(json!({"type":"canvas","open":true}));
		board(app, true, None);
	}
}

pub(super) fn board_changed(app: &mut Tern, context: Value) {
	if let Some(c) = &app.call {
		c.send(json!({"type":"board","context":context}));
	}
}

fn board(app: &mut Tern, open: bool, scene: Option<&Value>) {
	let Some(c) = app.call.as_ref() else {
		return;
	};
	if c.board.is_none()
		&& (open || scene.is_some_and(|v| v["items"].as_array().is_some_and(|a| !a.is_empty())))
	{
		prepare_board(app);
	}
	let c = app.call.as_mut().unwrap();
	c.drawing = open;
	c.board_seen |= open;
	c.presenting = false;
	c.paint(&mut app.ui);
	if let Some(board) = &c.board {
		if let Some(scene) = scene {
			board.scene(&mut app.ui, scene);
		}
		if open {
			board.refresh(&mut app.ui);
		}
	}
}

fn receive(app: &mut Tern, message: Message) {
	let Some(c) = &mut app.call else {
		return;
	};
	match message {
		Message::Ended(result) => {
			end(app);
			if let Err(error) = result {
				failed(&mut app.ui, &error);
			}
		},
		Message::Frame(frame) => {
			if !c.state["video"].is_string() {
				return;
			}
			let (width, height) = (frame.width, frame.height);
			let node = c.nodes.preview;
			let key = match c.image.take() {
				Some(old) => app.ui.replace_image_for(node, old, frame),
				None => app.ui.add_image_for(node, frame),
			};
			c.image = Some(key);
			app.ui.update_painted(node, |p: &mut Preview| {
				p.0 = Some((key, width as f32 / height as f32))
			});
		},
		Message::Event(mut event) => match event["type"].as_str() {
			Some("state") => {
				if c.state["video"] != event["video"] {
					c.presenting = false;
					if let Some(key) = c.image.take() {
						app.ui.release_image_for(c.nodes.preview, key);
						app.ui
							.update_painted(c.nodes.preview, |p: &mut Preview| p.0 = None);
					}
				}
				let level = event["level"]
					.take()
					.as_f64()
					.unwrap_or_default()
					.clamp(0.0, 1.0);
				let phase = event["phase"].as_str();
				let listening = matches!(phase, Some("listening" | "hearing"));
				let face = c.nodes.face;
				if listening && matches!(c.state["phase"].as_str(), Some("connecting" | "reconnecting"))
				{
					app.ui.add_class(face, "connected");
					app.ui.debounce(face, 1050.0, move |doc| {
						doc.remove_class(face, "connected");
					});
				}
				if matches!(
					phase,
					Some("connecting" | "reconnecting" | "error" | "muted" | "deafened" | "asleep")
				) {
					app.ui.remove_class(face, "connected");
					app.ui.remove_class(c.nodes.root, "sent");
				}
				// The microphone meter also runs during room noise and playback.
				// Only light the stage while the caller has the floor.
				if phase == Some("hearing") {
					let mic = c.nodes.mic;
					let now = app.ui.now;
					let level = level as f32;
					app.ui.style(mic).var("--mic-level", level);
					app.ui
						.update_painted(mic, |wave: &mut glow::Glow| wave.hear(now, level));
				} else if c.state["phase"] == "hearing" {
					let now = app.ui.now;
					app.ui
						.update_painted(c.nodes.mic, |wave: &mut glow::Glow| wave.stop(now));
				}
				if phase != Some("speaking") || event["paused"] == true {
					app.ui.style(face).var("--voice", 0.0);
				} else {
					// A fast answer takes the stage as soon as it starts.
					app.ui.remove_class(c.nodes.root, "sent");
				}
				if event != c.state {
					c.state = event;
					c.paint(&mut app.ui);
				}
			},
			Some("sent") => {
				let root = c.nodes.root;
				app.ui.add_class(root, "sent");
				app.ui.debounce(root, 850.0, move |doc| {
					doc.remove_class(root, "sent");
				});
			},
			Some("speaker")
				if !app.ui.reduced_motion
					&& c.state["phase"] == "speaking"
					&& c.state["paused"] != true =>
			{
				if let Some(level) = event["level"].as_f64() {
					app.ui
						.style(c.nodes.face)
						.var("--voice", level.clamp(0.0, 1.0) as f32);
				}
			},
			Some("scene") => board(app, event["open"] == true, event.get("scene")),
			Some("error") => {
				end(app);
				failed(&mut app.ui, event["message"].as_str().unwrap_or("Call unavailable"));
			},
			_ => {},
		},
	}
}

#[cfg(all(test, target_os = "linux"))]
mod tests;
#[derive(Default)]
struct Preview(Option<(ImageKey, f32)>);
impl Painted for Preview {
	fn paint(&mut self, cx: &mut PaintCx<'_>) {
		let Some((key, aspect)) = self.0 else {
			return;
		};
		let Some(image) = cx.image(key) else {
			return;
		};
		let r = cx.content.raw();
		let w = r.w.min(r.h * aspect);
		let h = w / aspect;
		let rect = gfx::Rect::new(r.x + (r.w - w) / 2.0, r.y + (r.h - h) / 2.0, w, h);
		cx.scene
			.image(rect, gfx::Radii::ZERO, image, 1.0, gfx::Sampling::Linear);
	}
}
