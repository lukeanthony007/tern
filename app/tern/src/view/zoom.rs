//! The interface's font size beyond the grid, and pinching both sizes.
//!
//! The whole window follows the interface's font size
//! ([`crate::settings::Settings::ui_size`]: the terminal's unless set apart
//! in Settings › Appearance): the frame (tab bar, tab column, status line;
//! the traffic lights are re-centered in the zoomed bar,
//! `tabbar::titlebar_height`), every block's views and bars (SQLite's own
//! point sizes too: they are sizes at the default font), the settings
//! sheet, and what pops up over them (the palette and pickers, menus, find,
//! completions, quick look, peek labels, toasts, tooltips). The sheets give
//! those roots `zoom:var(--tn-zoom)`, that size over [`DEFAULT_FONT`]
//! ([`factor`]), so a sheet's px read as drawn at the default size. Surfaces
//! (`tern_surface::View`) zoom their regions by the same ratio (their
//! sheets are drawn for the same default), so equal px read equal in a
//! surface and in a block beside it; their text in the terminal's face
//! keeps the terminal's size. File editors have their own zoom. Browser blocks'
//! pages take the same ratio as a page zoom (`browser::sync`), times the
//! block's own: a pinch over a page zooms that page alone ([`magnify_page`]). A
//! notebook's cells follow the notebook's text size instead (`--nb-zoom`:
//! the terminal's font size until ⌘+ ⌘− change it in that block). Dims and
//! backdrops, dragged widths (the Files pane) and live thumbnails stay
//! window px.
//!
//! Under a zoom, measured lengths (rects, box sizes, scroll offsets) are
//! window px, while a px length written into a zoomed element's style is
//! multiplied by its zoom: writers read an element's rect in its own px
//! (`Document::local_rect`) or convert window px with its zoom
//! (`Document::zoom_of`: `Zoom::local`, or [`factor`] where a root is known to
//! carry `--tn-zoom`), and a sheet's px constant mirrored in code is multiplied
//! by it (`Zoom::window`; uniform virtual rows take their stride in the sheet's
//! px: `Document::set_uniform_items_css`). A frame length the stage must clear
//! is a window-px variable (`--tn-bar`, layouts.css) rather than a mirror in
//! code.
//!
//! Two fingers on a touch screen (a trackpad pinch too) scale the grid's font
//! from its size when the pinch began, in whole pixels within `FONT_RANGE`,
//! the interface's by as many pixels (as ⌘+ ⌘− do), saved as the settings.
//! Over a browser block's page they scale its page zoom instead, in
//! [`PAGE_STEPS`] within [`PAGE_RANGE`], kept with the block's page.
//! Phaseless steps (Ctrl+wheel) are left to the page outside a composed
//! desktop. On a desktop Ctrl+wheel and Ctrl+Shift+wheel zoom the selected
//! block, even over a sidebar. A visible whiteboard zooms its camera instead.
//! Only interface size commands resize the frame.

use std::convert::Infallible;

use stencil_code::Mode;
use stencil_ui::{Document, Event, EventKind, NodeId, RetainedComponent, ScrollPhase};

use super::Tern;
use crate::{session::Pane, settings::DEFAULT_FONT};

/// A browser block's page zoom range, on top of the font size's (Safari's
/// 50–300%).
pub const PAGE_RANGE: (f32, f32) = (0.5, 3.0);
/// Page zoom steps per 100%: a pinch moves it in 5% steps, each reflowing
/// the page, rather than every finger move.
pub const PAGE_STEPS: f32 = 20.0;

// Surfaces zoom by `ui_font / DESIGN_FONT` as the pane sheets do by
// `--tn-zoom`: one design size, or a surface outsizes the block beside it.
const _: () = assert!(tern_surface::view::DESIGN_FONT == DEFAULT_FONT as f32);

/// A pinch in progress: the font or page zoom it started from and the scale so
/// far.
#[derive(Clone, Copy, Debug, Default)]
pub struct Zoom {
	/// `(font px at the start, cumulative scale)` while fingers pinch.
	pinch: Option<(u16, f32)>,
	/// `(browser block, its page zoom at the start, cumulative scale)`
	/// while fingers pinch its page.
	page:  Option<(u64, f32, f32)>,
}

/// Interface zoom scale provided on the document root for [`Zoom`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct UiZoom(pub f32);

/// `--tn-zoom`: the interface's font size over [`DEFAULT_FONT`].
pub fn factor(app: &Tern) -> f32 {
	f32::from(app.session.settings.ui_size()) / f32::from(DEFAULT_FONT)
}

/// Content remains at its own base scale when only the frame changes.
pub(super) fn block_factor(app: &Tern) -> f32 {
	f32::from(app.session.settings.block_ui_size()) / f32::from(DEFAULT_FONT)
}

pub(in crate::view) fn install(app: &mut Tern) {
	let html = app.ui.root();
	app.ui.mount_component::<Zoom>(html, ());
}

impl RetainedComponent for Zoom {
	type Action = Infallible;
	type Props<'a> = ();
	type State = ();

	fn mount(_doc: &mut Document, html: NodeId, (): ()) -> (NodeId, ()) {
		(html, ())
	}

	fn patch(_doc: &mut Document, _html: NodeId, _state: &mut (), (): ()) {}

	fn render(doc: &mut Document, html: NodeId, _state: &mut ()) {
		// Blocks fitting their chrome to their width measure in zoomed CSS px.
		// A new scale changes that measurement even at the same window width.
		let zoom = doc.use_context::<UiZoom>(html).map_or(1.0, |z| z.0);
		doc.memo::<Self, _>(html, zoom, |doc, root| {
			doc.style(root).var("--tn-zoom", zoom);
			doc.renotify_sizes();
		});
	}
}

/// The size keys target the topmost active editor, not the pane underneath it.
fn editor_active(app: &Tern) -> bool {
	let mode = super::quicklook::focused(app)
		.map(|view| view.mode())
		.or_else(|| super::draft::focused(app))
		.or_else(|| {
			let pane = app.session.focused()?;
			if let Some(file) = pane.file() {
				return Some(file.mode);
			}
			let view = super::explorer::editor(app, pane.id)?;
			view.contains_focus(&app.ui).then(|| view.mode())
		});
	matches!(mode, Some(Mode::Text | Mode::Source | Mode::Hex))
}

/// Size shown by the phone's text stepper for the active view.
pub fn font_size(app: &Tern) -> u16 {
	let settings = &app.session.settings;
	if editor_active(app) {
		settings.files.font_size
	} else {
		settings.font_size
	}
}

// Workspace's discrete mouse and keyboard stops. Trackpads can land between
// them.
const STEPS: [u16; 11] = [50, 67, 75, 80, 90, 100, 110, 125, 150, 175, 200];

fn step_block(app: &mut Tern, id: u64, by: Option<i16>) -> bool {
	let Some(pane) = app.session.pane(id) else {
		return false;
	};
	let current = pane.content_percent();
	let next = match by {
		None => 100,
		Some(n) if n > 0 => STEPS.into_iter().find(|&x| x > current).unwrap_or(current),
		Some(_) => STEPS
			.into_iter()
			.rev()
			.find(|&x| x < current)
			.unwrap_or(current),
	};
	set_block(app, id, next)
}

/// A real two-finger pinch stays with the block where it began.
pub(super) fn mount_block(doc: &mut Document, body: NodeId, id: u64) {
	doc.on_event(body, EventKind::Magnify, move |doc, ev| {
		if ev.is_prevented()
			|| ev.phase == ScrollPhase::None
			|| !doc.has_class(doc.root(), "tn-desktop")
		{
			return;
		}
		ev.stop();
		ev.prevent();
		let scale = ev.scale;
		super::defer_tracked(doc, move |app| {
			if app.session.settings.pinch_zoom && scale_block(app, id, scale) {
				app.render();
			}
		});
	});
}

/// Capture before a tab strip, sidebar or different split can take the wheel.
/// Linux and Windows deliver Ctrl+wheel notches as phaseless magnification;
/// a touchpad can send precise wheel deltas instead.
fn wheel(doc: &mut Document, ev: &mut Event) {
	if !doc.has_class(doc.root(), "tn-desktop") {
		return;
	}
	let dy = match ev.kind {
		EventKind::Magnify if ev.phase == ScrollPhase::None => 1.0 - ev.scale,
		EventKind::Wheel if ev.mods.primary => {
			if ev.mods.shift && ev.delta.y == 0.0 {
				ev.delta.x
			} else {
				ev.delta.y
			}
		},
		_ => return,
	};
	if dy == 0.0 {
		return;
	}
	// Leave the canvas its own pointer anchor, glide and zoom limits. Some
	// hosts turn Shift+wheel sideways even when Ctrl is held.
	if ev.kind == EventKind::Wheel && ev.delta.y == 0.0 {
		ev.delta.y = dy;
		ev.delta.x = 0.0;
	}
	if doc.has_class(ev.target, "cv-surface") {
		return;
	}
	ev.stop();
	ev.prevent();
	let notch = (ev.kind == EventKind::Magnify).then_some(ev.scale);
	let (delta, mods, precise, time) = (ev.delta, ev.mods, ev.precise, ev.time);
	super::defer_tracked(doc, move |app| {
		let Some(id) = app.session.focus_id() else {
			return;
		};
		// Over controls or a sidebar the selected pane still owns zoom. A
		// mounted board behind chat must not take it until the user returns.
		if (super::native_call::showing_canvas(app, id) || super::canvas::focused(app).is_some())
			&& let Some(view) = super::canvas::view_cloned(app, id)
		{
			view.edit(&mut app.ui, |editor, _| {
				let center = editor.view() * 0.5;
				if let Some(scale) = notch {
					editor.magnify(center, f64::from(scale), stencil_canvas::editor::Phase::Step, time);
				} else {
					editor.wheel(center, delta.as_dvec2(), precise, mods, time);
				}
			});
			return;
		}
		let changed = if notch.is_none() && precise && dy.abs() < 50.0 {
			scale_block(app, id, (-dy / 100.0).exp())
		} else {
			step_block(app, id, Some(if dy < 0.0 { 1 } else { -1 }))
		};
		if changed {
			app.render();
		}
	});
}

fn scale_block(app: &mut Tern, id: u64, scale: f32) -> bool {
	let Some(pane) = app.session.pane(id) else {
		return false;
	};
	let percent = (f32::from(pane.content_percent()) * scale).round() as u16;
	set_block(app, id, percent)
}

fn set_block(app: &mut Tern, id: u64, percent: u16) -> bool {
	if !app.session.set_content_zoom(id, percent) {
		return false;
	}
	// Explorer computes its column count in local px even when the split hasn't
	// moved.
	if app.session.pane(id).is_some_and(Pane::is_explorer) {
		app.ui.renotify_sizes();
	}
	true
}

/// Steps the focused view's font, or resets it when `by` is absent.
pub fn step_font(app: &mut Tern, by: Option<i16>) {
	if app.ui.has_class(app.ui.root(), "tn-desktop")
		&& super::quicklook::focused(app).is_none()
		&& super::draft::focused(app).is_none()
		&& let Some(id) = app.session.focus_id()
	{
		step_block(app, id, by);
		return;
	}
	let s = &app.session.settings;
	if editor_active(app) {
		let px = by.map_or(DEFAULT_FONT, |step| s.files.font_size.saturating_add_signed(step));
		app.session.set_editor_font(px);
	} else if let Some(step) = by {
		app.session
			.zoom_font(s.font_size.saturating_add_signed(step));
	} else {
		app.session.reset_font();
	}
}

/// Resize the desktop frame without changing any terminal or block size.
pub(super) fn step_ui(app: &mut Tern, by: Option<i16>) {
	let current = app.session.settings.ui_size();
	set_ui(app, by.map_or(DEFAULT_FONT, |step| current.saturating_add_signed(step)));
}

fn set_ui(app: &mut Tern, px: u16) {
	let (min, max) = stencil_termview::FONT_RANGE;
	let px = px.clamp(min, max);
	if px != app.session.settings.ui_size() {
		app.session.settings.set_ui_size(px);
		app.session.save_settings();
		app.render();
	}
}

/// Listens for pinches anywhere in the window.
pub fn mount(app: &mut Tern) {
	let body = app.ui.body();
	let root = app.ui.root();
	app.ui.on_capture_event(root, EventKind::Wheel, wheel);
	app.ui.on_capture_event(root, EventKind::Magnify, wheel);
	app.ui.on_event(body, EventKind::Magnify, |doc, ev| {
		// A desktop pinch is handled by its block, never by the frame.
		if ev.is_prevented() || doc.has_class(doc.root(), "tn-desktop") {
			return;
		}
		let (phase, scale) = (ev.phase, ev.scale);
		if matches!(phase, ScrollPhase::Began | ScrollPhase::Changed) {
			ev.prevent();
		}
		super::defer(doc, move |app| magnify(app, phase, scale));
	});
}

/// One pinch step: the font follows the pinch's total scale, the
/// interface's by as much.
fn magnify(app: &mut Tern, phase: ScrollPhase, ev_scale: f32) {
	if !app.session.settings.pinch_zoom {
		app.zoom.pinch = None;
		return;
	}
	let (font, scale) = match phase {
		ScrollPhase::Began => (app.session.settings.font_size, ev_scale),
		ScrollPhase::Changed => match app.zoom.pinch {
			Some((font, scale)) => (font, scale * ev_scale),
			None => return,
		},
		ScrollPhase::Ended | ScrollPhase::Canceled => {
			app.zoom.pinch = None;
			return;
		},
		ScrollPhase::None => return,
	};
	app.zoom.pinch = Some((font, scale));
	let px = sized(font, scale);
	if px != app.session.settings.font_size {
		app.session.zoom_font(px);
		app.render();
	}
}

/// One pinch step over browser block `id`'s page.
///
/// Its page zoom follows the pinch's total scale and the rest of the window
/// stays. A floating block
/// that is not expanded resizes under the pinch instead (`pip`).
pub fn magnify_page(app: &mut Tern, id: u64, ev: &mut Event) {
	if ev.is_prevented() || (app.session.is_pip(id) && !app.pip.expanded_is(id)) {
		return;
	}
	let (from, scale) = match ev.phase {
		ScrollPhase::Began => {
			let Some(page) = app.session.pane(id).and_then(Pane::page) else {
				return;
			};
			(page.zoom, ev.scale)
		},
		ScrollPhase::Changed => match app.zoom.page {
			Some((page, from, scale)) if page == id => (from, scale * ev.scale),
			_ => return,
		},
		ScrollPhase::Ended | ScrollPhase::Canceled => {
			if app.zoom.page.take().is_some() {
				ev.prevent();
			}
			return;
		},
		ScrollPhase::None => return,
	};
	ev.prevent();
	app.zoom.page = Some((id, from, scale));
	if app.session.set_page_zoom(id, page_sized(from, scale)) {
		app.render();
	}
}

/// The page zoom `zoom` scaled by `scale`, in [`PAGE_STEPS`] within
/// [`PAGE_RANGE`].
fn page_sized(zoom: f32, scale: f32) -> f32 {
	let (min, max) = PAGE_RANGE;
	((zoom * scale * PAGE_STEPS).round() / PAGE_STEPS).clamp(min, max)
}

/// The font `font` scaled by `scale`, in whole pixels within the grid's
/// range.
fn sized(font: u16, scale: f32) -> u16 {
	let (min, max) = stencil_termview::FONT_RANGE;
	let px = (f32::from(font) * scale)
		.round()
		.clamp(f32::from(min), f32::from(max));
	px as u16
}

#[cfg(test)]
mod tests {
	use super::*;

	#[cfg(native)]
	#[test]
	fn zooming_an_unfocused_split_leaves_its_neighbor_and_window_alone() {
		use crate::{layout::Axis, session::Session, settings::Settings};
		let settings = Settings { shell: String::from("/bin/sh"), ..Default::default() };
		let mut app = Tern::new(Session::new(settings, std::env::temp_dir(), true));
		let left = app.session.focus_id().unwrap();
		app.session.split(Axis::Row);
		let right = app.session.focus_id().unwrap();
		let font = app.session.settings.font_size;
		let chrome = factor(&app);
		let scale = |app: &Tern, id| app.session.pane(id).unwrap().content_scale();
		step_block(&mut app, left, Some(1));
		assert_eq!(scale(&app, left), 1.1);
		assert_eq!(scale(&app, right), 1.0);
		assert_eq!(app.session.focus_id(), Some(right));
		scale_block(&mut app, left, 3.0);
		assert_eq!(scale(&app, left), 2.0);
		assert!(!step_block(&mut app, left, Some(1)));
		scale_block(&mut app, right, 0.1);
		assert_eq!(scale(&app, right), 0.5);
		assert!(!step_block(&mut app, right, Some(-1)));
		step_block(&mut app, left, None);
		assert_eq!(scale(&app, left), 1.0);
		assert_eq!(scale(&app, right), 0.5);
		assert_eq!(app.session.settings.font_size, font);
		assert_eq!(factor(&app), chrome);
	}

	#[test]
	fn the_font_follows_the_pinch_within_its_range() {
		let (min, max) = stencil_termview::FONT_RANGE;
		assert_eq!(sized(14, 1.0), 14);
		assert_eq!(sized(14, 1.5), 21.min(max));
		assert_eq!(sized(14, 1.02), 14);
		assert_eq!(sized(14, 0.01), min);
		assert_eq!(sized(14, 100.0), max);
	}

	#[test]
	fn the_page_zoom_follows_the_pinch_in_steps_within_its_range() {
		let (min, max) = PAGE_RANGE;
		assert_eq!(page_sized(1.0, 1.0), 1.0);
		assert_eq!(page_sized(1.0, 1.02), 1.0, "under half a step stays");
		assert_eq!(page_sized(1.0, 1.04), 1.05);
		assert_eq!(page_sized(1.5, 2.0), max);
		assert_eq!(page_sized(1.0, 0.01), min);
	}
}
