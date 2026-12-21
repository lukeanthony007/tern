//! A rail owns a width for the lifetime of its frame. Geometry and the stage
//! both read the same variable; a drag never rebuilds a surface or a pane.

use std::rc::Rc;

use stencil_ui::{Document, EventKind, Key, NodeId, PointerButton, css::Length, ui};

#[derive(Clone, Copy)]
pub(super) struct Resized(pub u16);

#[derive(Clone, Copy)]
struct Drag {
	x:       f32,
	width:   f32,
	resized: Option<u16>,
}

fn set(doc: &mut Document, grip: NodeId, name: &str, px: f32) -> u16 {
	let width = px.round().clamp(128.0, 480.0);
	let html = doc.root();
	doc.style(html).var(name, Length::Px(width));
	doc.set_attr(grip, "aria-valuenow", width.to_string());
	width as u16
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
	doc.on_event(grip, EventKind::PointerDown, move |doc, ev| {
		if ev.button != PointerButton::Primary {
			return;
		}
		ev.stop();
		ev.prevent();
		stencil_kit::focus::focus_doc(doc, grip);
		let zoom = doc.zoom_of(rail);
		let width = zoom.local(doc.rect(rail).raw().w);
		doc.set_state(grip, Drag { x: ev.x, width, resized: None });
		doc.set_pointer_capture(grip);
		doc.add_class(grip, "dragging");
	});
	let var = name.clone();
	doc.on_event(grip, EventKind::PointerMove, move |doc, ev| {
		let Some(drag) = doc.state::<Drag>(grip).copied() else {
			return;
		};
		let delta = doc.zoom_of(rail).local(ev.x - drag.x);
		let width = set(doc, grip, &var, drag.width + direction * delta);
		doc.set_state(grip, Drag { resized: Some(width), ..drag });
	});
	for event in [EventKind::PointerUp, EventKind::LostPointerCapture, EventKind::PointerCancel] {
		let var = name.clone();
		doc.on_event(grip, event, move |doc, _| {
			if let Some(drag) = doc.take_state::<Drag>(grip) {
				doc.remove_class(grip, "dragging");
				if event == EventKind::PointerCancel {
					set(doc, grip, &var, drag.width);
				} else if let Some(width) = drag.resized {
					doc.emit(rail, Resized(width));
				}
			}
		});
	}
	let reset = name.clone();
	doc.on_event(grip, EventKind::DblClick, move |doc, ev| {
		ev.stop();
		set(doc, grip, &reset, f32::from(default));
		doc.emit(rail, Resized(default));
	});
	doc.on_event(grip, EventKind::KeyDown, move |doc, ev| {
		let zoom = doc.zoom_of(rail);
		let width = zoom.local(doc.rect(rail).raw().w);
		let next = match ev.key.as_ref() {
			Some(Key::Left) => width - direction * 12.0,
			Some(Key::Right) => width + direction * 12.0,
			Some(Key::Home) => f32::from(default),
			_ => return,
		};
		ev.stop();
		ev.prevent();
		let width = set(doc, grip, &name, next);
		doc.emit(rail, Resized(width));
	});
}
