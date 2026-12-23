//! The turn rail's scrubber: a finger that rests [`HOLD_MS`] on the
//! scrollbar's track of a chat (its marks, [`Grid::set_marks`]) grabs it,
//! and its drag scrubs through the turns. The track widens (`.tv-bar.scrub`),
//! a knob follows the finger 1:1 with a bubble naming the turn under it
//! (its label, "turn N of M"), and the view jumps to each turn the knob
//! reaches; lifting narrows the track again. The host feels the grab and
//! every turn crossed ([`crate::TermAction::Scrubbed`]).
//!
//! Before the hold the finger is a plain one: a drag pans the transcript
//! as one anywhere on the grid does, and a tap on a tick glides to its
//! mark as a press does, on the lift instead of the touch-down
//! ([`stencil_kit::rail::tap`]). Desktop chats use bounded, evenly spaced
//! dashes: hovering previews a prompt, a press or drag selects it, and the
//! wheel steps the preview precisely between turns sharing a device pixel.
//! Other grids keep the rail's press, thumb drag and paging.

use stencil_kit::rail::{self as overview, Hit};
use stencil_math::Vec2;
use stencil_term::Terminal;
use stencil_ui::{
	Document, Event, NodeId, TimerId,
	css::{Property as P, Transform},
};

use crate::{Grid, GridNode, TermAction, Tick, lend};

/// How long a finger rests on the rail before it grabs it (ms).
const HOLD_MS: f64 = 300.0;

/// What a scrub of the turn rail tells its host
/// ([`crate::TermAction::Scrubbed`]), which may pair it with a haptic.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scrub {
	/// The finger held long enough: the rail is grabbed.
	Grab,
	/// The knob reached another turn and the view jumped to it.
	Turn,
}

/// The scrubber's elements in the track (`.tv-grip`): the knob and the
/// bubble beside it.
#[derive(Clone, Copy, Debug, Default)]
pub struct Grip {
	/// `.tv-grip`, moved to the finger by a `transform`.
	pub el:    NodeId,
	/// The bubble's first line: the turn's label.
	pub title: NodeId,
	/// The bubble's second line: "turn N of M".
	pub sub:   NodeId,
}

/// A finger on the rail.
#[derive(Clone, Copy, Debug)]
pub struct Finger {
	/// Where it touched down (viewport px).
	start:  Vec2,
	/// Its last y (viewport px).
	y:      f32,
	/// It moved past the touch slop before the hold: a pan.
	panned: bool,
	/// It held: the rail is grabbed and its drag scrubs.
	held:   bool,
	/// The hold's timer, until it fires or the finger pans or lifts.
	timer:  Option<TimerId>,
	/// The tick the knob is on while scrubbing.
	turn:   Option<usize>,
}

/// Ten pixels per painted slot, capped at a third of the viewport.
pub(super) fn slots(turns: usize, view: f64) -> usize {
	turns.min((view / 30.0).floor().max(1.0) as usize)
}

/// Maps the full prompt range, not just the bounded painted slots.
pub(super) fn turn_at(turns: usize, y: f32, height: f32) -> Option<usize> {
	if turns == 0 || height <= 0.0 {
		return None;
	}
	Some((((y / height).clamp(0.0, 1.0) * turns as f32) as usize).min(turns - 1))
}

/// A desktop press grabs the prompt rail immediately, without waiting for
/// the touch hold. Capturing the rail keeps a drag working outside its edge.
pub(super) fn pointer_down(doc: &mut Document, root: NodeId, ev: &Event) -> bool {
	if doc.direct(ev.pointer) || ev.button != stencil_ui::PointerButton::Primary {
		return false;
	}
	let mut handled = false;
	lend(doc, root, |grid, ui, term| {
		if !grid.track.compact || grid.track.tick_at.is_empty() {
			return;
		}
		let Some(term) = term else {
			return;
		};
		handled = true;
		ui.set_pointer_capture(grid.track.bar);
		ui.add_class(grid.track.bar, "drag");
		if let Some((n, key, index)) = preview(ui, grid, ev.y) {
			grid.track.pointer = Some(n);
			grid.glide_to(ui, term, key, index, false);
		}
	});
	handled
}

/// Hover previews a prompt; a held pointer scrubs only when its turn
/// changes, jumping directly rather than rendering intermediate turns.
pub(super) fn pointer_move(doc: &mut Document, root: NodeId, ev: &Event) -> bool {
	if doc.direct(ev.pointer) {
		return false;
	}
	let mut handled = false;
	lend(doc, root, |grid, ui, term| {
		if !grid.track.compact {
			return;
		}
		handled = true;
		let Some((n, key, index)) = preview(ui, grid, ev.y) else {
			return;
		};
		if let Some(previous) = grid.track.pointer
			&& previous != n
			&& let Some(term) = term
		{
			grid.track.pointer = Some(n);
			grid.scrolling.glide = None;
			grid.scrolling.motion.clear();
			if let Some(to) = grid.mark_scroll(key, index, false) {
				grid.scroll_to(ui, term, to);
			}
		}
	});
	handled
}

pub(super) fn pointer_up(doc: &mut Document, root: NodeId, ev: &Event) -> bool {
	if doc.direct(ev.pointer) {
		return false;
	}
	let mut handled = false;
	lend(doc, root, |grid, ui, _| {
		handled = grid.track.pointer.take().is_some();
		if handled {
			ui.release_pointer_capture();
			ui.remove_class(grid.track.bar, "drag");
			leave(ui, grid);
		}
	});
	handled
}

/// The shared grip is a read-only hover preview on desktop and the held
/// finger's readout on phones. It never mounts transcript content.
fn preview(
	ui: &mut Document,
	grid: &mut Grid,
	y: f32,
) -> Option<(usize, stencil_term::SurfaceId, usize)> {
	let track = overview::track_rect(ui, grid.track.bar);
	if grid.track.wheel_y == Some(y)
		&& let Some(n) = grid.track.hovered
	{
		let tick = grid.track.tick_at.get(n)?;
		return Some((n, tick.key, tick.index));
	}
	grid.track.wheel_y = None;
	let n = turn_at(grid.track.tick_at.len(), y - track.y, track.h)?;
	preview_turn(ui, grid, n)
}

fn preview_turn(
	ui: &mut Document,
	grid: &mut Grid,
	n: usize,
) -> Option<(usize, stencil_term::SurfaceId, usize)> {
	let tick = grid.track.tick_at.get(n)?;
	let track = overview::track_rect(ui, grid.track.bar);
	grid.track.hovered = Some(n);
	let top = ui.rect(grid.track.bar).raw().y;
	let slot = n * slots(grid.track.tick_at.len(), grid.view.view_h) / grid.track.tick_at.len();
	let at =
		(slot as f32 + 0.5) * track.h / slots(grid.track.tick_at.len(), grid.view.view_h) as f32;
	ui.style(grid.track.grip.el)
		.set(P::Transform, Transform::translate_y(track.y - top + at));
	ui.set_text(grid.track.grip.title, &tick.label);
	ui.set_text(
		grid.track.grip.sub,
		&stencil_i18n::tr!("grid.turn_of", turn = n + 1, total = grid.track.tick_at.len()),
	);
	overview::hover(ui, grid.track.bar, Some(track.y + at));
	ui.add_class(grid.track.bar, "preview");
	Some((n, tick.key, tick.index))
}

pub(super) fn leave(ui: &mut Document, grid: &mut Grid) {
	if grid.track.pointer.is_none() {
		grid.track.hovered = None;
		grid.track.wheel_y = None;
		ui.remove_class(grid.track.bar, "preview");
	}
}

/// A wheel over the desktop rail steps the preview one prompt at a time.
/// Unlike absolute scrubbing, this reaches adjacent turns even when hundreds
/// share a device pixel. A click selects the preview without moving focus.
pub(super) fn wheel(doc: &mut Document, root: NodeId, ev: &mut Event) {
	if ev.delta[1] == 0.0 || ev.delta[0].abs() > ev.delta[1].abs() {
		return;
	}
	lend(doc, root, |grid, ui, term| {
		if !grid.track.compact || grid.track.tick_at.is_empty() {
			return;
		}
		ev.prevent();
		ev.stop();
		let n = match grid.track.hovered {
			Some(n) => n,
			None => match preview(ui, grid, ev.y) {
				Some((n, ..)) => n,
				None => return,
			},
		};
		let n = if ev.delta[1] > 0.0 {
			n.saturating_add(1).min(grid.track.tick_at.len() - 1)
		} else {
			n.saturating_sub(1)
		};
		grid.track.wheel_y = Some(ev.y);
		if let Some((n, key, index)) = preview_turn(ui, grid, n)
			&& grid.track.pointer.is_some()
			&& let Some(term) = term
		{
			grid.track.pointer = Some(n);
			grid.scrolling.glide = None;
			grid.scrolling.motion.clear();
			if let Some(to) = grid.mark_scroll(key, index, false) {
				grid.scroll_to(ui, term, to);
			}
		}
	});
}

/// A press on the track: a finger on a chat's rail starts waiting for the
/// hold and is taken here (true); anything else is the track's own press.
pub fn down(doc: &mut Document, root: NodeId, ev: &Event) -> bool {
	if !doc.direct(ev.pointer) {
		return false;
	}
	let Some(mut node) = doc.take_state::<GridNode>(root) else {
		return false;
	};
	if node.grid.track.tick_at.is_empty() {
		doc.set_state(root, node);
		return false;
	}
	let grid = &mut node.grid;
	grid.scrolling.glide = None;
	grid.scrolling.motion.clear();
	grid.fingers.coast = None;
	if let Some(timer) = grid.track.finger.and_then(|f| f.timer) {
		doc.cancel_timer_for(root, timer);
	}
	let timer = doc.after_for(root, HOLD_MS, move |doc| hold(doc, root));
	grid.track.finger = Some(Finger {
		start:  Vec2::new(ev.x, ev.y),
		y:      ev.y,
		panned: false,
		held:   false,
		timer:  Some(timer),
		turn:   None,
	});
	grid.show_bar(doc);
	doc.set_state(root, node);
	true
}

/// The finger rested: the rail widens, the knob lands under it and the
/// view goes to the turn there.
fn hold(doc: &mut Document, root: NodeId) {
	let mut grabbed = false;
	lend(doc, root, |grid, doc, term| {
		let Some(term) = term else {
			return;
		};
		let Some(finger) = &mut grid.track.finger else {
			return;
		};
		finger.timer = None;
		if finger.panned {
			return;
		}
		finger.held = true;
		let y = finger.y;
		doc.add_class(grid.track.bar, "scrub");
		grid.show_bar(doc);
		seek(doc, grid, term, y);
		grabbed = true;
	});
	if grabbed {
		doc.emit(root, TermAction::Scrubbed(Scrub::Grab));
	}
}

/// A move of the finger on the rail (true: it was one): scrubs once held,
/// else pans the transcript past the slop (and gives up the hold).
pub fn moved(doc: &mut Document, root: NodeId, ev: &Event) -> bool {
	let mut handled = false;
	let mut turned = false;
	lend(doc, root, |grid, doc, term| {
		let Some(term) = term else {
			return;
		};
		let Some(finger) = &mut grid.track.finger else {
			return;
		};
		handled = true;
		let dy = finger.y - ev.y;
		finger.y = ev.y;
		if finger.held {
			turned = seek(doc, grid, term, ev.y);
			grid.show_bar(doc);
		} else {
			let start = finger.start;
			let slop = doc.host_config().tuning.touch_slop;
			if !finger.panned && Vec2::new(ev.x, ev.y).distance(start) > slop {
				finger.panned = true;
				if let Some(timer) = finger.timer.take() {
					doc.cancel_timer_for(root, timer);
				}
			}
			if finger.panned {
				super::wheel::scroll_by(doc, grid, term, ev, dy, true);
			}
		}
	});
	if turned {
		doc.emit(root, TermAction::Scrubbed(Scrub::Turn));
	}
	handled
}

/// The finger lifted (true: it was one on the rail): a scrub lets the rail
/// narrow, a tap on a tick glides to its mark.
pub fn up(doc: &mut Document, root: NodeId, ev: &Event) -> bool {
	let mut handled = false;
	lend(doc, root, |grid, doc, term| {
		let Some(finger) = grid.track.finger.take() else {
			return;
		};
		handled = true;
		if let Some(timer) = finger.timer {
			doc.cancel_timer_for(root, timer);
		}
		if finger.held {
			doc.remove_class(grid.track.bar, "scrub");
		} else if !finger.panned
			&& let Some(term) = term
		{
			let turn = if grid.track.compact {
				let track = overview::track_rect(doc, grid.track.bar);
				turn_at(grid.track.tick_at.len(), ev.y - track.y, track.h)
			} else {
				match overview::tap(doc, grid.track.bar, ev.y) {
					Some(Hit::Mark(i)) => Some(i),
					_ => None,
				}
			};
			if let Some(&Tick { key, index, .. }) = turn.and_then(|i| grid.track.tick_at.get(i)) {
				grid.glide_to(doc, term, key, index, false);
			}
		}
		grid.show_bar(doc);
	});
	handled
}

/// The system took the finger away: the rail lets go where it is.
pub fn cancel(ui: &mut Document, grid: &mut Grid) {
	if grid.track.pointer.take().is_some() {
		ui.release_pointer_capture();
	}
	grid.track.hovered = None;
	grid.track.wheel_y = None;
	ui.remove_class(grid.track.bar, "preview");
	ui.remove_class(grid.track.bar, "drag");
	let Some(finger) = grid.track.finger.take() else {
		return;
	};
	if let Some(timer) = finger.timer {
		ui.cancel_timer_for(grid.root, timer);
	}
	ui.remove_class(grid.track.bar, "scrub");
}

/// Puts the knob at viewport y `y` on the track and, when the tick nearest
/// it is another than before, names its turn in the bubble and jumps the
/// view there (true).
fn seek(ui: &mut Document, grid: &mut Grid, term: &mut Terminal, y: f32) -> bool {
	// The grip hangs from the bar's top, the track its padding further in.
	let top = ui.rect(grid.track.bar).raw().y;
	let track = overview::track_rect(ui, grid.track.bar);
	let y = (y - track.y).clamp(0.0, track.h.max(0.0));
	ui.style(grid.track.grip.el)
		.set(P::Transform, Transform::translate_y(track.y - top + y));
	let nearest = if grid.track.compact {
		turn_at(grid.track.tick_at.len(), y, track.h)
	} else {
		grid
			.track
			.tick_at
			.iter()
			.enumerate()
			.min_by(|(_, a), (_, b)| (a.y - y).abs().total_cmp(&(b.y - y).abs()))
			.map(|(i, _)| i)
	};
	let Some(finger) = &mut grid.track.finger else {
		return false;
	};
	let (Some(n), true) = (nearest, nearest != finger.turn) else {
		return false;
	};
	finger.turn = Some(n);
	let tick = &grid.track.tick_at[n];
	let (key, index) = (tick.key, tick.index);
	ui.set_text(grid.track.grip.title, &tick.label);
	let of = grid.track.tick_at.len();
	ui.set_text(grid.track.grip.sub, &stencil_i18n::tr!("grid.turn_of", turn = n + 1, total = of));
	if let Some(to) = grid.mark_scroll(key, index, false) {
		grid.scroll_to(ui, term, to);
	}
	true
}
