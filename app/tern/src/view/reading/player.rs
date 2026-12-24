//! The reading session's single, movable glass surface.

use stencil_kit::{ContinuousSlider, ContinuousSliderAction, Slider};
use stencil_ui::{
	Document, EventKind, Key, NodeId, PointerButton, Tag,
	css::{Keyword, Property},
	ui,
};
use tern_icons::Icon;

use super::{Control, Phase, Reading};

const READING: stencil_ui::Sheet = stencil_ui::sheet!("../../../styles/reading.css", effects);
const CARLY: stencil_ui::Sheet = stencil_ui::sheet!("../../../styles/carly.css", effects);
const INSET: f32 = 12.0;

#[derive(Clone, Copy)]
struct Grab {
	pointer: (f32, f32),
	origin:  (f32, f32),
	inset:   f32,
	delta:   Option<(f32, f32)>,
}

#[derive(Default)]
struct Placement {
	grab:           Option<Grab>,
	suppress_click: bool,
}

/// Fractions of available travel keep the same edge through resize and
/// expansion.
fn anchor(
	doc: &Document,
	body: NodeId,
	root: NodeId,
	grab: Grab,
	dx: f32,
	dy: f32,
	snap: bool,
) -> (f32, f32) {
	let pane = doc.rect_now(body).raw();
	let card = doc.rect_now(root).raw();
	let width = (pane.w - card.w - 2.0 * grab.inset).max(0.);
	let height = (pane.h - card.h - 2.0 * grab.inset).max(0.);
	let x = (grab.origin.0 + dx - pane.x - grab.inset).clamp(0., width);
	let y = (grab.origin.1 + dy - pane.y - grab.inset).clamp(0., height);
	let mut ax = if width > 0. { x / width } else { 1. };
	let mut ay = if height > 0. { y / height } else { 0. };
	if snap {
		let horizontal = x.min(width - x);
		let vertical = y.min(height - y);
		if horizontal <= vertical {
			ax = ax.round();
		} else {
			ay = ay.round();
		}
	}
	(ax, ay)
}

pub(super) fn mount(doc: &mut Document, body: NodeId) -> NodeId {
	let root = doc.create(Tag::Div);
	doc.add_class(root, "reading-player");
	doc.toggle_class(root, "phone", doc.has_class(doc.root(), "tn-phone"));
	doc.add_class(root, "rd-glass");
	doc.set_attr(root, "role", "region");
	doc.set_attr(root, "aria-label", "Read aloud player");
	doc.append(body, root);
	doc.attach_component_sheets(root, "reading-player", [&READING, &CARLY]);
	doc.set_native_hole(root, true);
	doc.set_state(root, Placement::default());

	doc.on_action::<Control>(root, move |doc, action| {
		let action = *action;
		crate::view::defer(doc, move |app| super::control(app, root, action));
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
		let inset = INSET * doc.current_zoom(root);
		if let Some(p) = doc.state_mut::<Placement>(root) {
			p.suppress_click = false;
			if draggable {
				p.grab =
					Some(Grab { pointer: (ev.x, ev.y), origin: (rect.x, rect.y), inset, delta: None });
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
		if grab.delta.is_none() && dx * dx + dy * dy < 25.0 {
			return;
		}
		let (x, y) = anchor(doc, body, root, grab, dx, dy, false);
		if let Some(p) = doc.state_mut::<Placement>(root) {
			p.suppress_click = true;
			if let Some(grab) = &mut p.grab {
				grab.delta = Some((dx, dy));
			}
		}
		doc.add_class(root, "dragging");
		doc.style(root).var("--rd-x", x).var("--rd-y", y);
		ev.prevent();
		ev.stop();
	});
	for kind in [EventKind::PointerUp, EventKind::PointerCancel, EventKind::LostPointerCapture] {
		doc.on(root, kind, move |doc, ev| {
			let grab = doc.state_mut::<Placement>(root).and_then(|p| p.grab.take());
			if let Some(grab) = grab {
				doc.remove_class(root, "dragging");
				doc.release_pointer_capture();
				if let Some((dx, dy)) = grab.delta {
					let (x, y) = anchor(doc, body, root, grab, dx, dy, true);
					doc.style(root).var("--rd-x", x).var("--rd-y", y);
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
			let expanded = doc.has_class(root, "expanded");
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
	root
}

pub(super) fn sync(doc: &mut Document, reading: &Reading) {
	let root = reading.root;
	let Some(phase) = reading.phase else { return };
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
					on:action={move |doc, _, action: &ContinuousSliderAction| {
						if let ContinuousSliderAction::Input(seconds) = *action {
							crate::view::defer(doc, move |app| super::control(app, root, Control::Seek(seconds)));
						}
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
}

fn clock(seconds: f64) -> String {
	let seconds = std::time::Duration::from_secs_f64(seconds.max(0.0)).as_secs();
	if seconds >= 3600 {
		format!("{}:{:02}:{:02}", seconds / 3600, seconds / 60 % 60, seconds % 60)
	} else {
		format!("{}:{:02}", seconds / 60, seconds % 60)
	}
}
