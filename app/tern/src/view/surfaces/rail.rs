//! A rail owns a width for the lifetime of its frame. Geometry and the stage
//! both read the same variable; a drag never rebuilds a surface or a pane.
//!
//! A drag lays nothing out between frames: the press reads the rail's box
//! and zoom once, moves note the width the pointer asks for, and the frame
//! ([`tick`]) writes the last one. The release lands its own position at
//! once.

use std::rc::Rc;

use stencil_ui::{Document, EventKind, Key, NodeId, PointerButton, Zoom, css::Length, ui};

#[derive(Clone, Copy)]
pub(super) struct Resized(pub u16);

/// A workspace tile can have a different reset width from its dock.
pub(super) struct ResetWidth(pub u16);

/// The one grip the pointer holds, on the document root.
struct Drag {
	grip:      NodeId,
	rail:      NodeId,
	var:       Rc<str>,
	zoom:      Zoom,
	direction: f32,
	x:         f32,
	width:     f32,
	/// The width the pointer last asked for, unwritten.
	to:        Option<u16>,
	/// The width last written, once the drag changed it.
	shown:     Option<u16>,
}

impl Drag {
	fn at(&self, x: f32) -> u16 {
		clamp(
			self
				.direction
				.mul_add(self.zoom.local(x - self.x), self.width),
		)
	}

	/// Notes the width at `x`; whether it differs from the one on screen.
	fn aim(&mut self, x: f32) -> bool {
		let width = self.at(x);
		self.to = (width != self.current()).then_some(width);
		self.to.is_some()
	}

	fn current(&self) -> u16 {
		self.shown.unwrap_or_else(|| clamp(self.width))
	}

	fn apply(&mut self, doc: &mut Document) {
		if let Some(width) = self.to.take() {
			show(doc, self.grip, &self.var, width);
			self.shown = Some(width);
		}
	}
}

fn clamp(px: f32) -> u16 {
	px.round().clamp(128.0, 480.0) as u16
}

fn show(doc: &mut Document, grip: NodeId, name: &str, width: u16) {
	let html = doc.root();
	doc.style(html).var(name, Length::Px(f32::from(width)));
	doc.set_attr(grip, "aria-valuenow", width.to_string());
}

fn set(doc: &mut Document, grip: NodeId, name: &str, px: f32) -> u16 {
	let width = clamp(px);
	show(doc, grip, name, width);
	width
}

/// The held grip's drag, unless its rail was unmounted since.
fn held(doc: &Document) -> Option<&Drag> {
	doc.state::<Drag>(doc.root())
		.filter(|d| doc.contains(d.grip))
}

/// Whether a pointer is resizing a rail.
pub(super) fn active(doc: &Document) -> bool {
	held(doc).is_some()
}

/// Writes the width the held grip's pointer last asked for: at most one per
/// frame.
pub(super) fn tick(doc: &mut Document) {
	let html = doc.root();
	if doc.state::<Drag>(html).is_some() && !active(doc) {
		doc.take_state::<Drag>(html);
		return;
	}
	doc.with_node_state::<Drag, _>(html, |doc, drag| drag.apply(doc));
}

pub(super) fn mount(
	doc: &mut Document,
	rail: NodeId,
	name: Rc<str>,
	initial: u16,
	default: u16,
	right: bool,
) {
	let description =
		stencil_i18n::tr!("files_carly.files_mod.drag_to_resize_double_click_for_the_default_width");
	let grip = ui!(retain doc, rail =>
		<div class="su-grip" class:right={right} role="separator" tabindex="0" aria-orientation="vertical"
			aria-description={description} aria-valuemin="128" aria-valuemax="480" aria-valuenow={initial.to_string()}/>
	);
	let direction = if right { -1.0 } else { 1.0 };
	let var = name.clone();
	doc.on_event(grip, EventKind::PointerDown, move |doc, ev| {
		if ev.button != PointerButton::Primary {
			return;
		}
		ev.stop();
		ev.prevent();
		stencil_kit::focus::focus_doc(doc, grip);
		let zoom = doc.zoom_of(rail);
		let width = zoom.local(doc.rect(rail).raw().w);
		let html = doc.root();
		let drag = Drag {
			grip,
			rail,
			var: var.clone(),
			zoom,
			direction,
			x: ev.x,
			width,
			to: None,
			shown: None,
		};
		doc.set_state(html, drag);
		doc.set_pointer_capture(grip);
		doc.add_class(grip, "dragging");
	});
	doc.on_event(grip, EventKind::PointerMove, move |doc, ev| {
		let html = doc.root();
		let Some(drag) = doc.state_mut::<Drag>(html).filter(|d| d.grip == grip) else {
			return;
		};
		let idle = drag.to.is_none();
		if drag.aim(ev.x) && idle {
			let now = doc.now;
			doc.wake_at(now);
		}
	});
	for event in [EventKind::PointerUp, EventKind::LostPointerCapture, EventKind::PointerCancel] {
		doc.on_event(grip, event, move |doc, ev| {
			if event == EventKind::PointerUp && ev.button != PointerButton::Primary {
				return;
			}
			let html = doc.root();
			if doc.state::<Drag>(html).is_none_or(|d| d.grip != grip) {
				return;
			}
			let Some(mut drag) = doc.take_state::<Drag>(html) else {
				return;
			};
			doc.remove_class(grip, "dragging");
			match event {
				EventKind::PointerCancel => {
					if drag.shown.is_some() {
						set(doc, grip, &drag.var, drag.width);
					}
				},
				_ => {
					// The release's own position lands before the frame does;
					// a lost capture keeps the last move.
					if event == EventKind::PointerUp {
						drag.aim(ev.x);
					}
					drag.apply(doc);
					if let Some(width) = drag.shown {
						doc.emit(drag.rail, Resized(width));
					}
				},
			}
			// The stage fits its panes to the final width on the next frame.
			let now = doc.now;
			doc.wake_at(now);
		});
	}
	let reset = name.clone();
	doc.on_event(grip, EventKind::DblClick, move |doc, ev| {
		ev.stop();
		let default = doc.state::<ResetWidth>(rail).map_or(default, |w| w.0);
		set(doc, grip, &reset, f32::from(default));
		doc.emit(rail, Resized(default));
	});
	doc.on_event(grip, EventKind::KeyDown, move |doc, ev| {
		let zoom = doc.zoom_of(rail);
		let width = zoom.local(doc.rect(rail).raw().w);
		let next = match ev.key.as_ref() {
			Some(Key::Left) => width - direction * 12.0,
			Some(Key::Right) => width + direction * 12.0,
			Some(Key::Home) => f32::from(doc.state::<ResetWidth>(rail).map_or(default, |w| w.0)),
			_ => return,
		};
		ev.stop();
		ev.prevent();
		let width = set(doc, grip, &name, next);
		doc.emit(rail, Resized(width));
	});
}
