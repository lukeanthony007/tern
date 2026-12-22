//! The reading session's single, movable glass surface.

use stencil_kit::{ContinuousSlider, ContinuousSliderAction, Slider};
use stencil_ui::{
	Document, EventKind, Key, NodeId, PointerButton, Tag,
	css::{Keyword, Property},
	top_layer::{InputTrap, LayerTier},
	ui,
};
use tern_icons::Icon;

use super::{Control, Phase};
use crate::view::Tern;

const READING: stencil_ui::Sheet = stencil_ui::sheet!("../../../styles/reading.css", effects);
const CARLY: stencil_ui::Sheet = stencil_ui::sheet!("../../../styles/carly.css", effects);
const INSET: f32 = 12.0;

#[derive(Default)]
pub(super) struct Player {
	root:    NodeId,
	visible: bool,
}

#[derive(Clone, Copy)]
struct Grab {
	pointer: (f32, f32),
	origin:  (f32, f32),
	moved:   bool,
}

struct Placement {
	// Fractions of the available travel preserve the same corner through
	// expansion, font zoom and window resizing, without accumulating clamps.
	anchor:         (f32, f32),
	size:           (f32, f32),
	zoom:           f32,
	expanded:       bool,
	grab:           Option<Grab>,
	suppress_click: bool,
}

impl Default for Placement {
	fn default() -> Self {
		Self {
			anchor:         (1.0, 1.0),
			size:           (208.0, 48.0),
			zoom:           1.0,
			expanded:       false,
			grab:           None,
			suppress_click: false,
		}
	}
}

pub(super) fn mount(app: &mut Tern) {
	let doc = &mut app.ui;
	let root = doc.create(Tag::Div);
	doc.set_attr(root, "id", "reading-player");
	doc.add_class(root, "rd-glass");
	doc.set_attr(root, "role", "region");
	doc.set_attr(root, "aria-label", "Read aloud player");
	doc.set_attr(root, "hidden", true);
	doc.append(doc.body(), root);
	doc.attach_component_sheets(root, "reading-player", [&READING, &CARLY]);
	doc.set_native_hole(root, true);
	doc.set_state(root, Placement::default());
	app.reading.player.root = root;

	doc.on_action::<Control>(root, |doc, action| {
		let action = *action;
		crate::view::defer(doc, move |app| super::control(app, action));
		true
	});
	doc.on_capture(root, EventKind::Click, move |doc, ev| {
		if doc
			.state_mut::<Placement>(root)
			.is_some_and(|p| std::mem::take(&mut p.suppress_click))
		{
			ev.prevent();
			ev.stop();
		}
	});
	doc.on(root, EventKind::PointerDown, move |doc, ev| {
		if ev.button != PointerButton::Primary {
			return;
		}
		let draggable = doc.closest(ev.target, ".rd-drag").is_some();
		let rect = doc.rect_now(root).raw();
		if let Some(p) = doc.state_mut::<Placement>(root) {
			p.suppress_click = false;
			if draggable {
				p.grab =
					Some(Grab { pointer: (ev.x, ev.y), origin: (rect.x, rect.y), moved: false });
			}
		}
		if draggable {
			doc.set_pointer_capture(root);
			ev.stop();
		}
	});
	doc.on(root, EventKind::PointerMove, move |doc, ev| {
		let Some(p) = doc.state::<Placement>(root) else {
			return;
		};
		let Some(grab) = p.grab else { return };
		let (dx, dy) = (ev.x - grab.pointer.0, ev.y - grab.pointer.1);
		if !grab.moved && dx * dx + dy * dy < 25.0 {
			return;
		}
		let (travel_x, travel_y) = travel(doc, p);
		let anchor = (
			((grab.origin.0 + dx - INSET) / travel_x.max(1.0)).clamp(0.0, 1.0),
			((grab.origin.1 + dy - INSET) / travel_y.max(1.0)).clamp(0.0, 1.0),
		);
		if let Some(p) = doc.state_mut::<Placement>(root) {
			p.anchor = anchor;
			p.suppress_click = true;
			if let Some(grab) = &mut p.grab {
				grab.moved = true;
			}
		}
		doc.add_class(root, "dragging");
		place(doc, root);
		ev.prevent();
		ev.stop();
	});
	for kind in [EventKind::PointerUp, EventKind::PointerCancel, EventKind::LostPointerCapture] {
		doc.on(root, kind, move |doc, ev| {
			let grab = doc.state_mut::<Placement>(root).and_then(|p| p.grab.take());
			if let Some(grab) = grab {
				doc.remove_class(root, "dragging");
				doc.release_pointer_capture();
				if grab.moved {
					ev.prevent();
					ev.stop();
				}
			}
		});
	}
	doc.on(root, EventKind::Click, move |doc, ev| {
		// Pointer capture may retarget a stationary press to the surface.
		if ev.target == root {
			doc.emit(root, Control::Expand);
		}
	});
	doc.on(root, EventKind::KeyDown, move |doc, ev| {
		if let Some(p) = doc.state_mut::<Placement>(root) {
			p.suppress_click = false;
		}
		if ev.key == Some(Key::Escape) {
			ev.prevent();
			ev.stop();
			let expanded = doc.state::<Placement>(root).is_some_and(|p| p.expanded);
			doc.emit(
				root,
				if expanded {
					Control::Expand
				} else {
					Control::Close
				},
			);
		}
	});
}

/// Call on playback ticks and after resize/font zoom, including while paused.
/// Geometry is anchored independently of the animated presentation bounds.
pub(super) fn sync(app: &mut Tern) {
	let root = app.reading.player.root;
	let visible = app.reading.phase.is_some();
	if app.reading.player.visible != visible {
		app.reading.player.visible = visible;
		if visible {
			app.ui
				.show_top_layer(root, LayerTier::Popover, InputTrap::None);
			app.ui.set_layer_light_dismiss(root, None);
		} else {
			app.ui.hide_top_layer(root);
			app.ui.set_attr(root, "hidden", true);
			if app
				.ui
				.state_mut::<Placement>(root)
				.is_some_and(|p| p.grab.take().is_some())
			{
				app.ui.release_pointer_capture();
			}
			app.ui.remove_class(root, "dragging");
		}
	}
	let Some(phase) = app.reading.phase else {
		return;
	};
	let zoom = crate::view::zoom::factor(app);
	let reading = &app.reading;
	let expanded = reading.expanded;
	let loading = phase == Phase::Loading;
	let failed = phase == Phase::Failed;
	let playing = phase == Phase::Playing;
	let finished = phase == Phase::Finished;
	let ready = !loading && !failed && reading.duration > 0.0;
	let status = match phase {
		Phase::Loading => "Preparing audio…",
		Phase::Playing => "Reading aloud",
		Phase::Paused => "Paused",
		Phase::Finished => "Finished",
		Phase::Failed => "Audio unavailable",
	};
	let toggle_label = if loading {
		"Preparing audio"
	} else if failed {
		"Retry reading aloud"
	} else if finished {
		"Read again"
	} else if playing {
		"Pause reading"
	} else {
		"Resume reading"
	};
	let position = clock(reading.position);
	let duration = clock(reading.duration);
	let mut seek = None;
	let doc = &mut app.ui;
	doc.remove_attr(root, "hidden");
	doc.toggle_class(root, "expanded", expanded);
	doc.toggle_class(root, "playing", playing);
	doc.toggle_class(root, "loading", loading);
	doc.toggle_class(root, "failed", failed);
	doc.set_attr(root, "aria-busy", loading);
	doc.set_attr(root, "data-phase", match phase {
		Phase::Loading => "loading",
		Phase::Playing => "playing",
		Phase::Paused => "paused",
		Phase::Finished => "finished",
		Phase::Failed => "failed",
	});
	ui!(patch doc, root =>
		<div>
		<div class="rd-head">
			<button class="rd-summary rd-drag" aria-label={if expanded { "Collapse read aloud player" } else { "Expand read aloud player" }}
				aria-expanded={expanded} on:click={Control::Expand}>
				<span class="rd-wave" aria-hidden="true">
					<span/><span/><span/><span/><span/>
				</span>
				<span class="rd-summary-text" hidden={!expanded}>
					<span class="rd-title">{reading.title.as_str()}</span>
					<span class="rd-status">{status}</span>
				</span>
				<span class="rd-compact-time" hidden={expanded || loading || failed}>{position.as_str()}</span>
				<span class="rd-compact-status" hidden={expanded || (!loading && !failed)}>{if failed { "Retry" } else { "Preparing…" }}</span>
			</button>
			<button class="rd-button rd-compact-toggle" hidden={expanded} disabled={loading}
				title={toggle_label} aria-label={toggle_label} on:click={Control::Toggle}>
				if failed || finished { <i:undo/> } else if playing { <i:pause/> } else { <i:play/> }
			</button>
			<button class="rd-button rd-collapse" hidden={!expanded} title="Collapse player"
				aria-label="Collapse read aloud player" on:click={Control::Expand}><i:chev/></button>
			<button class="rd-button" title="Close player"
				aria-label="Stop reading and close player" on:click={Control::Close}><i:x/></button>
		</div>
		<div class="rd-details" hidden={!expanded}>
			<div class="rd-message" role="status" aria-live="polite" hidden={!failed}>{reading.error.as_str()}</div>
			<div class="rd-seek" class:unavailable={!ready}>
				<ContinuousSlider ref={&mut seek} props={Slider::continuous("Reading position in seconds", 0.0, reading.duration.max(0.0), reading.position)}
					on:action={|doc, _, action: &ContinuousSliderAction| {
						let action = *action;
						crate::view::defer(doc, move |app| {
							match action {
								ContinuousSliderAction::Input(seconds) => super::control(app, Control::Seek(seconds)),
								ContinuousSliderAction::Commit(_) => {},
							}
						});
						true
					}}/>
			</div>
			<div class="rd-times"><span>{position.as_str()}</span><span>{duration.as_str()}</span></div>
			<div class="rd-controls">
				<button class="rd-button rd-speed" aria-label={format!("Playback speed {} times; change speed", reading.speed)}
					disabled={loading || failed} on:click={Control::Speed}>{format!("{}×", reading.speed)}</button>
				<button class="rd-button rd-skip" aria-label="Skip back 10 seconds"
					disabled={!ready} on:click={Control::Skip(-10.0)}>{"−10s"}</button>
				<button class="rd-button rd-main" title={toggle_label} aria-label={toggle_label}
					disabled={loading} on:click={Control::Toggle}>
					if failed || finished { <i:undo/> } else if playing { <i:pause/> } else { <i:play/> }
				</button>
				<button class="rd-button rd-skip" aria-label="Skip forward 10 seconds"
					disabled={!ready} on:click={Control::Skip(10.0)}>{"+10s"}</button>
				<span class="rd-balance" aria-hidden="true"/>
			</div>
		</div>
		</div>
	);
	if let Some(seek) = seek
		&& let &[track, value] = doc.children(seek)
	{
		// The slider's own sheet lives in a separate scope. Its unformatted
		// decimal would protrude past the card; we show both clocks below.
		doc.style(value).set(Property::Display, Keyword::None);
		doc.set_attr(track, "aria-valuetext", format!("{position} of {duration}"));
		doc.set_attr(track, "aria-disabled", !ready);
		doc.set_attr(track, "tabindex", if ready { "0" } else { "-1" });
	}
	if let Some(p) = doc.state_mut::<Placement>(root) {
		p.expanded = expanded;
		p.zoom = zoom;
		p.size = if expanded {
			(336.0, if failed { 224.0 } else { 184.0 })
		} else {
			(208.0, 48.0)
		};
	}
	place(doc, root);
	doc.add_class(root, "moored");
}

fn travel(doc: &Document, p: &Placement) -> (f32, f32) {
	let width = (p.size.0 * p.zoom).min((doc.viewport.w - INSET * 2.0).max(0.0));
	let height = (p.size.1 * p.zoom).min((doc.viewport.h - INSET * 2.0).max(0.0));
	(
		(doc.viewport.w - width - INSET * 2.0).max(0.0),
		(doc.viewport.h - height - INSET * 2.0).max(0.0),
	)
}

fn place(doc: &mut Document, root: NodeId) {
	let Some(p) = doc.state::<Placement>(root) else {
		return;
	};
	let (tx, ty) = travel(doc, p);
	let (x, y) = ((INSET + p.anchor.0 * tx) / p.zoom, (INSET + p.anchor.1 * ty) / p.zoom);
	let width = p
		.size
		.0
		.min((doc.viewport.w - INSET * 2.0).max(0.0) / p.zoom);
	let height = p
		.size
		.1
		.min((doc.viewport.h - INSET * 2.0).max(0.0) / p.zoom);
	doc.style(root)
		.set(Property::Left, x)
		.set(Property::Top, y)
		.set(Property::Width, width)
		.set(Property::Height, height);
}

fn clock(seconds: f64) -> String {
	let seconds = std::time::Duration::from_secs_f64(seconds.max(0.0)).as_secs();
	if seconds >= 3600 {
		format!("{}:{:02}:{:02}", seconds / 3600, seconds / 60 % 60, seconds % 60)
	} else {
		format!("{}:{:02}", seconds / 60, seconds % 60)
	}
}
