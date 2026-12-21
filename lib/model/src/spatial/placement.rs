//! Where a spatial viewport's overlays go: point labels, link labels and
//! anchored components, each beside what it names, never over another
//! overlay or past the viewport's edge. What finds no room is not shown.
//!
//! The active points (hovered, then selected) come first: their labels,
//! their components and the labels of the links that touch them. Then the
//! components always shown, then the overview of labels by priority,
//! nearest first, once the zoom reaches their `min_zoom`. Overview labels
//! and components on points hidden behind a solid are left out; the
//! labels of active points are not, so the selection stays named.

use std::{cell::OnceCell, cmp::Ordering, collections::BTreeSet, f32::consts::FRAC_1_SQRT_2};

use stencil_math::Vec2;

use super::{
	Anchor, Information, Label, Material, Point, Reveal, Segment, Viewport,
	camera::{Camera, Mark},
};

/// Most text overlays (point and link labels) shown at once. Components are
/// bounded by the scene's anchors.
const TEXT_CAP: usize = 64;
/// Most overview labels tried per placement, so large scenes stay cheap.
const ATTEMPTS: usize = 512;
/// A label's padding, CSS px, across and down.
const PAD: Vec2 = Vec2::new(6.0, 2.0);
/// A title's font size and line height, CSS px.
const TITLE: (f32, f32) = (12.0, 18.0);
/// A detail line's font size and line height, CSS px.
const DETAIL: (f32, f32) = (11.0, 16.0);
/// Widest label, padding included, CSS px; longer text is truncated.
const MAX_TEXT_WIDTH: f32 = 240.0;
/// Room between a marker and its overlay, CSS px.
const GAP: f32 = 4.0;
/// Least room between two overlays, CSS px.
const SPACING: f32 = 2.0;
/// Overlays clear a marker at least this radius, CSS px.
const MIN_REACH: f32 = 3.0;
/// and at most this one: past it the marker fills the view and its overlay
/// sits over it rather than leaving the view.
const MAX_REACH: f32 = 96.0;
/// Least zoom at which overview labels show their detail; a label's own
/// `min_zoom` doubled when larger.
const DETAIL_ZOOM: f32 = 2.0;
/// Side of an occlusion grid cell, CSS px.
const CELL: f32 = 48.0;
/// A solid covering more cells than this is tested against every point.
const WIDE_CELLS: usize = 64;

/// One overlay to show.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Placed {
	pub kind: Kind,
	/// Top left, px from the viewport's top left.
	pub at:   Vec2,
	/// Width and height, px.
	pub size: Vec2,
}

/// What an overlay shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Kind {
	/// The label of a point, with its detail line when true.
	Label(usize, bool),
	/// The label of a segment, at its midpoint.
	Link(usize),
	/// An anchored component, by its index among the scene's anchors.
	Anchor(usize),
}

impl Viewport {
	/// The overlays to show over a viewport `size` px at `scale` px per CSS
	/// px, in priority order.
	pub(super) fn place(&self, size: Vec2, scale: f32, visible: &[bool]) -> Vec<Placed> {
		let view = size / scale;
		if !(scale > 0.0 && view.is_finite() && view.x > 0.0 && view.y > 0.0) {
			return Vec::new();
		}
		Frame {
			camera: &self.camera,
			points: &self.scene.points,
			constellation: self.scene.constellation.is_some(),
			visible,
			segments: &self.scene.segments,
			info: &self.scene.info,
			hover: self.hover,
			selected: &self.selected,
			view,
			scale,
			occluders: OnceCell::new(),
		}
		.place()
	}
}

/// One placement: the scene as seen, in CSS px.
struct Frame<'a> {
	visible:       &'a [bool],
	constellation: bool,
	camera:        &'a Camera,
	points:        &'a [Point],
	segments:      &'a [Segment],
	info:          &'a Information,
	hover:         Option<usize>,
	selected:      &'a BTreeSet<usize>,
	/// Viewport size, CSS px.
	view:          Vec2,
	/// Px per CSS px.
	scale:         f32,
	/// Built on the first occlusion test.
	occluders:     OnceCell<Occluders>,
}

impl Frame<'_> {
	fn place(&self) -> Vec<Placed> {
		let mut board = Board {
			view:    self.view,
			scale:   self.scale,
			taken:   Vec::new(),
			markers: Vec::new(),
			placed:  Vec::new(),
			texts:   0,
		};
		let zoom = self.camera.zoom_ratio();
		// Prefer a clear patch of sky, even beside a star whose name is
		// not yet revealed. Keep candidate scoring bounded on large graphs.
		for (i, label) in self.info.labels.iter().enumerate() {
			if self.constellation {
				break;
			}
			if label.is_some()
				&& let Some(m) = self.shown(i)
			{
				let half = reach(&m);
				board
					.markers
					.push(Rect { min: m.at - half, max: m.at + half });
				if board.markers.len() == ATTEMPTS {
					break;
				}
			}
		}
		let active: Vec<usize> = self
			.hover
			.into_iter()
			.chain(
				self
					.selected
					.iter()
					.copied()
					.filter(|&i| Some(i) != self.hover),
			)
			.collect();
		let marks: Vec<Option<Mark>> = active.iter().map(|&i| self.shown(i)).collect();
		// Keep other overlays off the markers in focus.
		for m in marks.iter().flatten() {
			let half = reach(m) * FRAC_1_SQRT_2;
			board
				.taken
				.push(Rect { min: m.at - half, max: m.at + half });
		}
		let (now, later): (Vec<_>, Vec<_>) = self
			.info
			.anchors
			.iter()
			.enumerate()
			.filter(|(_, a)| self.revealed(a, zoom))
			.partition(|(_, a)| self.active(a.point));
		for (k, a) in now {
			self.anchor(&mut board, k, a);
		}
		for (&i, m) in active.iter().zip(&marks) {
			if board.texts >= TEXT_CAP {
				break;
			}
			if let (Some(m), Some(Some(label))) = (m, self.info.labels.get(i)) {
				if self.constellation {
					board.star(i, label, m, true, true);
				} else {
					board.label(i, label, m, true);
				}
			}
		}
		if !self.constellation {
			self.links(&mut board);
		}
		for (k, a) in later {
			self.anchor(&mut board, k, a);
		}
		if let Some(h) = self.hover.filter(|_| self.constellation) {
			let mut seen = BTreeSet::new();
			for segment in self.segments {
				let [a, b] = segment.ends.map(|e| e as usize);
				let i = if h == a {
					b
				} else if h == b {
					a
				} else {
					continue;
				};
				if !self.active(i)
					&& let Some(Some(label)) = self.info.labels.get(i)
					&& let Some(m) = self.shown(i)
					&& seen.insert(i)
				{
					board.star(i, label, &m, false, self.was_visible(i));
					if seen.len() == 24 {
						break;
					}
				}
			}
		} else {
			self.overview(&mut board, zoom);
		}
		board.placed
	}

	fn was_visible(&self, i: usize) -> bool {
		self.visible.get(i).copied().unwrap_or(true)
	}

	fn active(&self, i: usize) -> bool {
		self.hover == Some(i) || self.selected.contains(&i)
	}

	/// Anchors require both the requested zoom and visibility state.
	fn revealed(&self, a: &Anchor, zoom: f32) -> bool {
		zoom >= a.min_zoom
			&& match a.show {
				Reveal::Always => true,
				Reveal::Selected => self.selected.contains(&a.point),
				Reveal::Hover => self.hover == Some(a.point),
			}
	}

	/// How point `i` is drawn, when its center lies in the view.
	fn shown(&self, i: usize) -> Option<Mark> {
		let m = self.camera.mark(self.points.get(i)?, self.view)?;
		(m.at.cmpge(Vec2::ZERO).all() && m.at.cmple(self.view).all()).then_some(m)
	}

	/// Whether a solid in front hides the center of point `i`, drawn at `m`.
	fn hidden(&self, i: usize, m: &Mark) -> bool {
		self
			.occluders
			.get_or_init(|| Occluders::new(self.camera, self.points, self.view))
			.hide(i, m)
	}

	fn anchor(&self, board: &mut Board, k: usize, a: &Anchor) {
		let Some(m) = self.shown(a.point) else {
			return;
		};
		if self.hidden(a.point, &m) {
			return;
		}
		let size = Vec2::new(a.width, a.height);
		board.first(Kind::Anchor(k), beside(&m, size), size);
	}

	/// The labels of the links touching an active point, the hovered one's
	/// first, centered on their midpoints or just above or below.
	fn links(&self, board: &mut Board) {
		if self.info.links.is_empty() || (self.hover.is_none() && self.selected.is_empty()) {
			return;
		}
		let mut ranked: Vec<(bool, usize)> = self
			.segments
			.iter()
			.zip(&self.info.links)
			.enumerate()
			.filter(|(_, (_, link))| link.is_some())
			.filter_map(|(s, (seg, _))| {
				let [a, b] = seg.ends.map(|e| e as usize);
				let hovered = self.hover.is_some_and(|h| h == a || h == b);
				(hovered || self.selected.contains(&a) || self.selected.contains(&b))
					.then_some((!hovered, s))
			})
			.collect();
		ranked.sort_unstable();
		for (_, s) in ranked {
			if board.texts >= TEXT_CAP {
				return;
			}
			let Some(text) = &self.info.links[s] else {
				continue;
			};
			let [a, b] = self.segments[s]
				.ends
				.map(|e| self.points[e as usize].position);
			if self.camera.screen(a, self.view).is_none() || self.camera.screen(b, self.view).is_none()
			{
				continue;
			}
			let Some((mid, _)) = self.camera.screen((a + b) * 0.5, self.view) else {
				continue;
			};
			let size = text_box(text, None);
			let left = mid.x - size.x * 0.5;
			board.first(
				Kind::Link(s),
				[mid - size * 0.5, Vec2::new(left, mid.y - GAP - size.y), Vec2::new(left, mid.y + GAP)],
				size,
			);
		}
	}

	/// The labels of the other points in view that the zoom reaches, by
	/// priority, then nearest first.
	fn overview(&self, board: &mut Board, zoom: f32) {
		let mut ranked: Vec<(&Label, usize, Mark)> = self
			.info
			.labels
			.iter()
			.enumerate()
			.filter_map(|(i, label)| {
				let label = label.as_ref()?;
				let threshold = if self.constellation && !self.was_visible(i) {
					label.min_zoom * 1.04
				} else {
					label.min_zoom
				};
				if zoom < threshold || self.active(i) {
					return None;
				}
				Some((label, i, self.shown(i)?))
			})
			.collect();
		let order = |a: &(&Label, usize, Mark), b: &(&Label, usize, Mark)| -> Ordering {
			b.0.priority
				.total_cmp(&a.0.priority)
				.then_with(|| {
					if self.constellation {
						self.was_visible(b.1).cmp(&self.was_visible(a.1))
					} else {
						a.2.depth.total_cmp(&b.2.depth)
					}
				})
				.then(a.1.cmp(&b.1))
		};
		if ranked.len() > ATTEMPTS {
			ranked.select_nth_unstable_by(ATTEMPTS, order);
			ranked.truncate(ATTEMPTS);
		}
		ranked.sort_unstable_by(order);
		for (label, i, m) in ranked {
			if board.texts >= TEXT_CAP {
				return;
			}
			if !self.hidden(i, &m) {
				if self.constellation {
					board.star(i, label, &m, false, self.was_visible(i));
				} else {
					board.label(i, label, &m, zoom >= DETAIL_ZOOM.max(label.min_zoom * 2.0));
				}
			}
		}
	}
}

/// The overlays placed so far and the room they take.
struct Board {
	/// Viewport size, CSS px.
	view:    Vec2,
	scale:   f32,
	/// Overlays and markers in focus, CSS px.
	taken:   Vec<Rect>,
	/// Marker silhouettes. Avoid them when possible, but never lose
	/// access to a selected control just because the graph is crowded.
	markers: Vec<Rect>,
	placed:  Vec<Placed>,
	texts:   usize,
}

impl Board {
	/// Keep a name attached to the right of its star, not the emptiest
	/// patch of sky on this frame. A hidden name needs extra clearance
	/// to return, so grazing a neighbour doesn't flicker at the boundary.
	fn star(&mut self, i: usize, label: &Label, m: &Mark, active: bool, visible: bool) {
		if self.texts >= TEXT_CAP {
			return;
		}
		let size = text_box(&label.text, None);
		let offset = if active { (reach(m) + GAP).max(8.) } else { 8. };
		let at = m.at + Vec2::new(offset, -size.y * 0.5);
		if active {
			self.first(Kind::Label(i, false), [at, Vec2::new(m.at.x - offset - size.x, at.y)], size);
			return;
		}
		if !visible {
			let margin = Vec2::splat(5.);
			if !self.fits(Rect { min: at - margin, max: at + size + margin }) {
				return;
			}
		}
		self.first(Kind::Label(i, false), [at], size);
	}

	/// Places the label of point `i` beside `m`, with its detail line when
	/// `detail` and there is room, else without.
	fn label(&mut self, i: usize, label: &Label, m: &Mark, detail: bool) {
		if self.texts >= TEXT_CAP {
			return;
		}
		if let Some(line) = label.detail.as_deref().filter(|_| detail) {
			let size = text_box(&label.text, Some(line));
			if self.first(Kind::Label(i, true), beside(m, size), size) {
				return;
			}
		}
		let size = text_box(&label.text, None);
		self.first(Kind::Label(i, false), beside(m, size), size);
	}

	/// Claims the first of the top lefts `at` where a box `size` CSS px
	/// fits the view and clears every overlay, if any.
	fn first(&mut self, kind: Kind, at: impl IntoIterator<Item = Vec2>, size: Vec2) -> bool {
		let mut best = None;
		let mut score = usize::MAX;
		for min in at {
			let r = Rect { min, max: min + size };
			if !self.fits(r) {
				continue;
			}
			// Controls must not jump across the star as background markers drift
			// past. Keep the first legal berth; only passive labels compete for
			// clear sky.
			if matches!(kind, Kind::Anchor(_)) {
				best = Some(r);
				break;
			}
			let covered = self
				.markers
				.iter()
				.filter(|m| !r.clear(**m))
				.take(score)
				.count();
			if covered < score {
				best = Some(r);
				score = covered;
				if score == 0 {
					break;
				}
			}
		}
		let Some(rect) = best else { return false };
		self.taken.push(rect);
		self
			.placed
			.push(Placed { kind, at: rect.min * self.scale, size: size * self.scale });
		if !matches!(kind, Kind::Anchor(_)) {
			self.texts += 1;
		}
		true
	}

	fn fits(&self, r: Rect) -> bool {
		r.min.cmpge(Vec2::ZERO).all()
			&& r.max.cmple(self.view).all()
			&& self.taken.iter().all(|t| r.clear(*t))
	}
}

/// A box, CSS px.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Rect {
	min: Vec2,
	max: Vec2,
}

impl Rect {
	/// Whether at least [`SPACING`] separates the two.
	fn clear(self, other: Self) -> bool {
		self.max.x + SPACING <= other.min.x
			|| other.max.x + SPACING <= self.min.x
			|| self.max.y + SPACING <= other.min.y
			|| other.max.y + SPACING <= self.min.y
	}
}

/// How far an overlay keeps from the center of a marker drawn at `m`.
fn reach(m: &Mark) -> f32 {
	let halo = if m.body == 0.0 { 1.35 } else { 1.0 };
	(m.radius * halo).clamp(MIN_REACH, MAX_REACH)
}

/// Top lefts for a box `size` beside a marker drawn at `m`, in order of
/// preference: right, left, above, below, then the corners.
fn beside(m: &Mark, size: Vec2) -> [Vec2; 8] {
	let c = m.at;
	let r = reach(m);
	let side = r + GAP;
	let corner = r * 0.75 + GAP;
	let middle = c.y - size.y * 0.5;
	let center = c.x - size.x * 0.5;
	[
		Vec2::new(c.x + side, middle),
		Vec2::new(c.x - side - size.x, middle),
		Vec2::new(center, c.y - side - size.y),
		Vec2::new(center, c.y + side),
		Vec2::new(c.x + corner, c.y - corner - size.y),
		Vec2::new(c.x + corner, c.y + corner),
		Vec2::new(c.x - corner - size.x, c.y - corner - size.y),
		Vec2::new(c.x - corner - size.x, c.y + corner),
	]
}

/// The size of a label showing `title` and an optional `detail` line, CSS
/// px, at most [`MAX_TEXT_WIDTH`] wide.
fn text_box(title: &str, detail: Option<&str>) -> Vec2 {
	let mut width = text_width(title, TITLE.0);
	let mut height = TITLE.1;
	if let Some(detail) = detail {
		width = width.max(text_width(detail, DETAIL.0));
		height += DETAIL.1;
	}
	Vec2::new((width + 2.0 * PAD.x).ceil().min(MAX_TEXT_WIDTH), height + 2.0 * PAD.y)
}

/// A generous estimate of the width of `text` set at `font` CSS px: wide
/// enough for most sans-serif faces, so a label rarely spills its box.
fn text_width(text: &str, font: f32) -> f32 {
	let mut ems = 0.0;
	for c in text.chars() {
		ems += em(c);
		if ems * font >= MAX_TEXT_WIDTH {
			break;
		}
	}
	ems * font
}

/// The advance of `c`, in ems, rounded up.
fn em(c: char) -> f32 {
	match c {
		// Combining marks, zero-width spaces and joiners, variation selectors.
		'\u{0300}'..='\u{036F}'
		| '\u{200B}'..='\u{200F}'
		| '\u{20D0}'..='\u{20FF}'
		| '\u{FE00}'..='\u{FE0F}' => 0.0,
		' ' | '!' | '\'' | ',' | '.' | ':' | ';' | '|' | 'I' | 'i' | 'j' | 'l' => 0.35,
		'@' | '%' | 'M' | 'W' | 'm' | 'w' => 0.95,
		'A'..='Z' => 0.72,
		'\0'..='\u{7F}' => 0.6,
		// Emoji and symbols, drawn square and often wider.
		'\u{2600}'..='\u{27BF}' | '\u{1F000}'..='\u{1FAFF}' => 1.25,
		// East Asian wide and fullwidth.
		'\u{1100}'..='\u{115F}'
		| '\u{2E80}'..='\u{A4CF}'
		| '\u{AC00}'..='\u{D7A3}'
		| '\u{F900}'..='\u{FAFF}'
		| '\u{FE30}'..='\u{FE4F}'
		| '\u{FF00}'..='\u{FF60}'
		| '\u{FFE0}'..='\u{FFE6}'
		| '\u{20000}'..='\u{3FFFD}' => 1.05,
		_ => 0.75,
	}
}

/// The solids in view, bucketed by the grid cells their discs cover.
struct Occluders {
	cols:  usize,
	rows:  usize,
	/// Per cell, indices into `marks`.
	cells: Vec<Vec<u32>>,
	/// Solids covering too many cells to bucket.
	wide:  Vec<u32>,
	marks: Vec<(usize, Mark)>,
}

impl Occluders {
	fn new(camera: &Camera, points: &[Point], view: Vec2) -> Self {
		let cols = (view.x / CELL).ceil().max(1.0) as usize;
		let rows = (view.y / CELL).ceil().max(1.0) as usize;
		let mut grid = Self {
			cols,
			rows,
			cells: vec![Vec::new(); cols * rows],
			wide: Vec::new(),
			marks: Vec::new(),
		};
		let last = Vec2::new((cols - 1) as f32, (rows - 1) as f32);
		for (i, p) in points.iter().enumerate() {
			if p.material != Material::Solid {
				continue;
			}
			let Some(m) = camera.mark(p, view) else {
				continue;
			};
			let lo = ((m.at - m.radius) / CELL).floor();
			let hi = ((m.at + m.radius) / CELL).floor();
			if hi.x < 0.0 || hi.y < 0.0 || lo.x > last.x || lo.y > last.y {
				continue;
			}
			let lo = lo.max(Vec2::ZERO);
			let hi = hi.min(last);
			let k = grid.marks.len() as u32;
			grid.marks.push((i, m));
			let (x0, y0, x1, y1) = (lo.x as usize, lo.y as usize, hi.x as usize, hi.y as usize);
			if (x1 - x0 + 1) * (y1 - y0 + 1) > WIDE_CELLS {
				grid.wide.push(k);
				continue;
			}
			for y in y0..=y1 {
				for x in x0..=x1 {
					grid.cells[y * cols + x].push(k);
				}
			}
		}
		grid
	}

	/// Whether another solid's surface lies in front of the near side of
	/// point `i`, drawn at `m`, at its center.
	fn hide(&self, i: usize, m: &Mark) -> bool {
		let x = ((m.at.x / CELL).max(0.0) as usize).min(self.cols - 1);
		let y = ((m.at.y / CELL).max(0.0) as usize).min(self.rows - 1);
		let front = m.depth - m.body;
		self.cells[y * self.cols + x]
			.iter()
			.chain(&self.wide)
			.any(|&k| {
				let (j, q) = &self.marks[k as usize];
				let off = m.at.distance(q.at) / q.radius;
				*j != i && off < 1.0 && q.depth - q.body * (1.0 - off * off).sqrt() < front
			})
	}
}

#[cfg(test)]
mod tests {
	use stencil_color::Rgba8;
	use stencil_math::Vec3;

	use super::*;

	const VIEW: Vec2 = Vec2::new(800.0, 600.0);

	fn point(x: f32, y: f32, z: f32, radius: f32) -> Point {
		Point {
			position: Vec3::new(x, y, z),
			color: Rgba8::new(255, 255, 255, 255),
			radius,
			material: Material::Solid,
		}
	}

	/// Unlabeled corners that set the framing.
	fn corners() -> Vec<Point> {
		vec![point(-10.0, -10.0, 0.0, 0.1), point(10.0, 10.0, 0.0, 0.1)]
	}

	fn label(text: &str, priority: f32, min_zoom: f32) -> Option<Label> {
		Some(Label { text: text.into(), detail: None, priority, min_zoom })
	}

	struct Case {
		camera:   Camera,
		points:   Vec<Point>,
		segments: Vec<Segment>,
		info:     Information,
		hover:    Option<usize>,
		selected: BTreeSet<usize>,
	}

	impl Case {
		fn new(points: Vec<Point>) -> Self {
			Self {
				camera: Camera::fit(&points),
				points,
				segments: Vec::new(),
				info: Information { labels: Vec::new(), links: Vec::new(), anchors: Vec::new() },
				hover: None,
				selected: BTreeSet::new(),
			}
		}

		fn place(&self, scale: f32) -> Vec<Placed> {
			Frame {
				camera: &self.camera,
				points: &self.points,
				segments: &self.segments,
				info: &self.info,
				hover: self.hover,
				selected: &self.selected,
				view: VIEW,
				constellation: false,
				visible: &[],
				scale,
				occluders: OnceCell::new(),
			}
			.place()
		}

		fn kinds(&self) -> Vec<Kind> {
			self.place(1.0).iter().map(|p| p.kind).collect()
		}
	}

	#[test]
	fn overlays_stay_apart_inside_the_view_and_within_the_cap() {
		let mut points = corners();
		// A dense grid, a crowd on one spot and a component among them.
		for y in 0..15 {
			for x in 0..15 {
				points.push(point(x as f32 - 7.0, y as f32 - 7.0, 0.0, 0.1));
			}
		}
		points.extend((0..12).map(|_| point(0.5, 0.5, 0.0, 0.1)));
		let mut case = Case::new(points);
		case.info.labels = case
			.points
			.iter()
			.enumerate()
			.map(|(i, _)| label(&format!("node {i}"), (i % 7) as f32, 0.0))
			.collect();
		case.info.anchors = vec![Anchor {
			point:    100,
			width:    220.0,
			height:   96.0,
			show:     Reveal::Always,
			min_zoom: 0.0,
		}];
		let placed = case.place(1.0);
		let texts = placed
			.iter()
			.filter(|p| !matches!(p.kind, Kind::Anchor(_)))
			.count();
		assert!(texts > 8 && texts <= TEXT_CAP, "{texts}");
		assert!(placed.iter().any(|p| p.kind == Kind::Anchor(0)));
		for (n, a) in placed.iter().enumerate() {
			assert!(a.at.cmpge(Vec2::ZERO).all() && (a.at + a.size).cmple(VIEW).all(), "{a:?}");
			let r = Rect { min: a.at, max: a.at + a.size };
			for b in &placed[n + 1..] {
				assert!(r.clear(Rect { min: b.at, max: b.at + b.size }), "{a:?} over {b:?}");
			}
		}
		// Twice the px per CSS px: the same overlays at twice the size.
		let doubled = case.place(2.0);
		assert_eq!(doubled.len(), placed.len());
		for (a, b) in placed.iter().zip(&doubled) {
			assert_eq!((a.kind, a.at * 2.0, a.size * 2.0), (b.kind, b.at, b.size));
		}
	}

	#[test]
	fn constellation_names_stay_attached_through_pan_orbit_and_depth_crossings() {
		let mut points = corners();
		points.extend([point(0., 0., 0., 0.1), point(0., 0., 0.2, 0.1)]);
		for point in &mut points[2..] {
			point.material = Material::Star { glow: 1., core: 1., falloff: 5. };
		}
		let mut scene = Case::new(points);
		scene.info.labels = vec![None, None, label("Atlas", 1., 0.), label("Dev", 1., 0.)];
		let mut visible = [true; 4];
		for step in 0..20 {
			scene.camera.orbit(Vec2::new(1., 0.5));
			scene.camera.pan(Vec2::new(1., -0.5), VIEW);
			scene.points[3].position.z = if step % 2 == 0 { 0.2 } else { -0.2 };
			let placed = Frame {
				camera:        &scene.camera,
				points:        &scene.points,
				segments:      &[],
				info:          &scene.info,
				hover:         None,
				selected:      &scene.selected,
				view:          VIEW,
				constellation: true,
				visible:       &visible,
				scale:         1.,
				occluders:     OnceCell::new(),
			}
			.place();
			assert_eq!(placed.len(), 1);
			assert_eq!(placed[0].kind, Kind::Label(2, false));
			let mark = scene
				.camera
				.screen(scene.points[2].position, VIEW)
				.unwrap()
				.0;
			assert_eq!(placed[0].at.x, mark.x + 8.);
			visible[3] = false;
		}
	}

	#[test]
	fn active_points_then_priority_win_a_crowded_spot() {
		let mut points = corners();
		points.extend((0..12).map(|_| point(0.0, 0.0, 0.0, 0.1)));
		let mut case = Case::new(points);
		case.info.labels = vec![None, None];
		case.info.labels.extend((2..14).map(|i| match i {
			7 => Some(Label {
				detail: Some("the quiet one".into()),
				..label("label", 0.0, 1.0).unwrap()
			}),
			13 => label("label", 50.0, 1.0),
			_ => label("label", 10.0, 1.0),
		}));
		let kinds = case.kinds();
		assert_eq!(kinds[0], Kind::Label(13, false));
		assert!(kinds.len() < 12, "{kinds:?}");
		assert!(!kinds.contains(&Kind::Label(7, false)), "{kinds:?}");
		case.hover = Some(7);
		let kinds = case.kinds();
		assert_eq!(kinds[0], Kind::Label(7, true));
		assert_eq!(kinds[1], Kind::Label(13, false));
	}

	#[test]
	fn a_hidden_name_still_keeps_its_star_clear() {
		let mut points = corners();
		points.extend([point(0.0, 0.0, 0.0, 0.2), point(1.0, 0.0, 0.0, 0.2)]);
		let mut case = Case::new(points);
		case.info.labels =
			vec![None, None, label("a long label", 90.0, 0.0), label("neighbor", 0.0, 4.0)];
		let labels = case.place(1.0);
		let neighbor = case.camera.mark(&case.points[3], VIEW).unwrap();
		assert_eq!(labels.len(), 1);
		let item = labels[0];
		assert!(
			(Rect { min: item.at, max: item.at + item.size })
				.clear(Rect { min: neighbor.at - neighbor.radius, max: neighbor.at + neighbor.radius })
		);
	}

	#[test]
	fn zoom_reveals_labels_then_their_detail() {
		let mut points = corners();
		points.push(point(0.0, 0.0, 0.0, 0.1));
		let mut case = Case::new(points);
		case.info.labels = vec![
			None,
			None,
			Some(Label {
				text:     "core".into(),
				detail:   Some("holds the rest together".into()),
				priority: 0.0,
				min_zoom: 3.0,
			}),
		];
		assert!(case.kinds().is_empty());
		// Selection reveals the label and its detail at any zoom.
		case.selected.insert(2);
		assert_eq!(case.kinds(), [Kind::Label(2, true)]);
		case.selected.clear();
		case.camera.zoom(4.0, VIEW * 0.5, VIEW);
		assert_eq!(case.kinds(), [Kind::Label(2, false)]);
		case.camera.zoom(2.0, VIEW * 0.5, VIEW);
		assert_eq!(case.kinds(), [Kind::Label(2, true)]);
	}

	#[test]
	fn links_show_at_midpoints_of_active_points() {
		let mut points = corners();
		points.extend([point(-8.0, 0.0, 0.0, 0.1), point(8.0, 0.0, 0.0, 0.1)]);
		let mut case = Case::new(points);
		case.segments = vec![Segment { ends: [2, 3], color: Rgba8::new(255, 255, 255, 255) }];
		case.info.links = vec![Some("edge".into())];
		assert!(case.kinds().is_empty());
		case.selected.insert(3);
		let placed = case.place(1.0);
		assert_eq!(placed.len(), 1);
		let mid = placed[0].at + placed[0].size * 0.5;
		assert_eq!(placed[0].kind, Kind::Link(0));
		assert!(mid.distance(VIEW * 0.5) < 0.5, "{mid}");
	}

	#[test]
	fn anchors_follow_their_reveal_and_hide_when_hidden_or_clipped() {
		let mut points = corners();
		// A large solid in front of a small one, and one in the open.
		points.extend([
			point(0.0, 0.0, 5.0, 2.0),
			point(0.0, 0.0, 0.0, 0.2),
			point(6.0, 0.0, 0.0, 0.2),
		]);
		let mut case = Case::new(points);
		let anchor = |point, show| Anchor { point, width: 220.0, height: 96.0, show, min_zoom: 0.0 };
		case.info.anchors = vec![anchor(3, Reveal::Always), anchor(4, Reveal::Always)];
		assert_eq!(case.kinds(), [Kind::Anchor(1)]);
		case.info.anchors[1].show = Reveal::Selected;
		assert!(case.kinds().is_empty());
		case.selected.insert(4);
		assert_eq!(case.kinds(), [Kind::Anchor(1)]);
		case.info.anchors[1].min_zoom = 2.0;
		assert!(case.kinds().is_empty());
		case.info.anchors[1] = anchor(4, Reveal::Hover);
		assert!(case.kinds().is_empty());
		case.hover = Some(4);
		assert_eq!(case.kinds(), [Kind::Anchor(1)]);
		// The open point leaves the view while its hover is still active.
		case.camera.zoom(4.0, Vec2::new(100.0, 300.0), VIEW);
		assert!(case.kinds().is_empty());
	}

	#[test]
	fn text_width_counts_wide_text_and_caps_long_text() {
		let latin = text_box("abcdefghij", None);
		let wide = text_box("漢字漢字漢字漢字漢字", None);
		assert!(wide.x > latin.x * 1.5, "{wide} {latin}");
		assert_eq!(text_box("e\u{301}", None), text_box("e", None));
		assert_eq!(text_box(&"m".repeat(128), Some("detail")).x, MAX_TEXT_WIDTH);
		assert_eq!(text_box("a", Some("b")).y, 38.0);
	}
}
