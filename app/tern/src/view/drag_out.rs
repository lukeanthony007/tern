//! The press before a system drag. Explorer rows, pane handles and Agents
//! share one threshold. Only the source knows what to put on the drag.

use stencil_kit::drag::{Arm, Axis};
use stencil_math::Vec2;
use stencil_ui::{Document, EventKind};

use super::{files::drag as files, panedrag};

pub(super) enum Source {
	Files(files::DragSession, Option<files::Restore>),
	Stage(panedrag::Dragged),
}

struct Pending(Option<(Arm, Source)>);

pub(super) fn arm(doc: &mut Document, at: Vec2, source: Source) {
	let arm = Arm::new(at, panedrag::THRESHOLD, Axis::Both);
	doc.set_state(doc.body(), Pending(Some((arm, source))));
}

pub(super) fn disarm(doc: &mut Document) -> bool {
	doc.state_mut::<Pending>(doc.body())
		.is_some_and(|press| press.0.take().is_some())
}

pub(super) fn install(doc: &mut Document) {
	let body = doc.body();
	doc.on_event(body, EventKind::PointerMove, move |doc, ev| {
		let Some(press) = doc.state_mut::<Pending>(body) else {
			return;
		};
		let Some((_, source)) = press
			.0
			.take_if(|(arm, _)| arm.advance(Vec2::new(ev.x, ev.y)))
		else {
			return;
		};
		super::defer_tracked(doc, move |app| match source {
			Source::Files(session, restore) => files::start(app, session, restore),
			Source::Stage(dragged) => {
				app.edited();
				panedrag::start(app, dragged);
			},
		});
	});
	for kind in [EventKind::PointerUp, EventKind::PointerCancel] {
		doc.on_capture_event(body, kind, |doc, _| {
			disarm(doc);
		});
	}
}
