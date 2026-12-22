//! Camera-facing native text and component slots. A single refresh updates
//! world coordinates and screen positions before the same frame is painted.
use stencil_ui::{Tag, css::Property};

use super::{placement::Kind, *};

/// A marker's name and its second level of disclosure.
#[derive(Clone, Default)]
pub struct Label {
	/// Single-line name.
	pub text:     String,
	/// Extra line for a close or active point.
	pub detail:   Option<String>,
	/// Relative importance when space is scarce (0–100).
	pub priority: f32,
	/// Scale relative to the fitted camera.
	pub min_zoom: f32,
}

/// When to display a component at a marker.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Reveal {
	/// Keep the component visible while selected, including during interaction.
	Selected,
	/// Show while the pointer is over the marker.
	Hover,
	/// Show whenever there is space.
	Always,
}

/// Placement of a native component in the viewport.
#[derive(Clone, Copy)]
pub struct Anchor {
	/// Index in the scene's point list.
	pub point:    usize,
	/// Width in CSS pixels.
	pub width:    f32,
	/// Height in CSS pixels.
	pub height:   f32,
	/// Visibility condition.
	pub show:     Reveal,
	/// Minimum camera zoom.
	pub min_zoom: f32,
}

/// Optional information projected into the scene's screen space.
#[derive(Default)]
pub struct Information {
	/// Empty, or one optional label per point.
	pub labels:  Vec<Option<Label>>,
	/// Empty, or one optional caption per segment.
	pub links:   Vec<Option<String>>,
	/// One slot per anchored child, in order.
	pub anchors: Vec<Anchor>,
}

impl Information {
	pub(super) fn empty(&self) -> bool {
		self.labels.is_empty() && self.links.is_empty() && self.anchors.is_empty()
	}

	pub(super) fn valid(&self, scene: &Scene) -> bool {
		let named = |i: usize| scene.ids.get(i).is_some_and(Option::is_some);
		let text = |s: &str, max| s.len() <= max && !s.trim().is_empty();
		let level = |v: f32| (0.0..=100.0).contains(&v);
		(self.labels.is_empty()
			|| self.labels.len() == scene.points.len()
				&& self.labels.iter().enumerate().all(|(i, l)| {
					l.as_ref().is_none_or(|l| {
						named(i)
							&& text(&l.text, 128)
							&& l.detail.as_deref().is_none_or(|s| text(s, 512))
							&& level(l.priority)
							&& level(l.min_zoom)
					})
				}))
			&& (self.links.is_empty()
				|| self.links.len() == scene.segments.len()
					&& self.links.iter().enumerate().all(|(i, l)| {
						l.as_deref().is_none_or(|s| {
							text(s, 128) && scene.segments[i].ends.iter().any(|&j| named(j as usize))
						})
					}))
			&& self.anchors.len() <= 32
			&& self.anchors.iter().enumerate().all(|(i, a)| {
				named(a.point)
					&& !self.anchors[..i].iter().any(|b| b.point == a.point)
					&& (64.0..=512.0).contains(&a.width)
					&& (24.0..=512.0).contains(&a.height)
					&& level(a.min_zoom)
			})
	}
}

#[derive(Default)]
struct Overlay {
	visible: Vec<bool>,
	labels:  Vec<Row>,
	slots:   Vec<NodeId>,
	refresh: bool,
}

#[derive(Default)]
struct Row {
	focused: bool,
	nodes:   Option<[NodeId; 3]>,
	key:     Option<(bool, usize, bool)>,
	text:    String,
	detail:  String,
}

fn child(doc: &mut Document, parent: NodeId, class: &str) -> NodeId {
	let el = doc.create(Tag::Div);
	doc.add_class(el, class);
	doc.append(parent, el);
	el
}

impl Viewport {
	/// Native child hosts, in the order of the scene's anchors. The caller
	/// owns their contents; the viewport owns their placement and lifetime.
	pub fn anchor_slots(doc: &Document, el: NodeId) -> &[NodeId] {
		doc.state::<Overlay>(el).map_or(&[], |o| &o.slots)
	}

	pub(super) fn mount_info(doc: &mut Document, el: NodeId) {
		let count = doc
			.painted::<Self>(el)
			.and_then(|v| (!v.scene.info.empty()).then_some(v.scene.info.anchors.len()));
		let old = doc.take_state::<Overlay>(el);
		let Some(count) = count else {
			if let Some(old) = old {
				doc.unobserve_size(el);
				for row in old.labels {
					if let Some([root, ..]) = row.nodes {
						doc.remove(root);
					}
				}
				for slot in old.slots {
					doc.remove(slot);
				}
			}
			return;
		};
		let mut overlay = old.unwrap_or_default();
		overlay.visible.clear();
		for row in &mut overlay.labels {
			row.key = None;
		}
		while overlay.slots.len() < count {
			let slot = child(doc, el, "spatial-anchor");
			doc.add_class(slot, "spatial-hidden");
			overlay.slots.push(slot);
		}
		for slot in overlay.slots.drain(count.min(overlay.slots.len())..) {
			doc.remove(slot);
		}
		doc.set_state(el, overlay);
		doc.observe_size(el, |doc, el, _| Self::refresh_info(doc, el));
	}

	pub(super) fn refresh_info(doc: &mut Document, el: NodeId) {
		if doc.state::<Overlay>(el).is_none() {
			return;
		}
		if Self::project(doc, el)
			&& let Some(o) = doc.state_mut::<Overlay>(el)
			&& !o.refresh
		{
			o.refresh = true;
			doc.on_refresh(move |doc| {
				if !doc.contains(el) || doc.state::<Overlay>(el).is_none() {
					return true;
				}
				let done = !Self::project(doc, el);
				if done && let Some(o) = doc.state_mut::<Overlay>(el) {
					o.refresh = false;
				}
				done
			});
		}
	}

	fn project(doc: &mut Document, el: NodeId) -> bool {
		let scale = doc.current_zoom(el).max(f32::EPSILON);
		let size = doc.box_size(el);
		if size.w <= 0.0 || size.h <= 0.0 {
			return false;
		}
		let Some(mut overlay) = doc.take_state::<Overlay>(el) else {
			return false;
		};
		let Some(mut v) = doc.painted_mut::<Self>(el) else {
			return false;
		};
		if !doc.window_focused() {
			v.pilot = Default::default();
		}
		let moving = v.advance(doc.now, doc.reduced_motion);
		let placed = v.place(Vec2::new(size.w, size.h), scale, &overlay.visible);
		if v.scene.constellation.is_some() {
			overlay.visible.resize(v.scene.points.len(), false);
			overlay.visible.fill(false);
		}
		let info = &v.scene.info;
		let mut used = 0;
		let mut shown = 0u32;
		for item in &placed {
			let (link, i, detail) = match item.kind {
				Kind::Label(i, detail) => (false, i, detail),
				Kind::Link(i) => (true, i, false),
				Kind::Anchor(i) => {
					shown |= 1 << i;
					continue;
				},
			};
			if !link && !overlay.visible.is_empty() {
				overlay.visible[i] = true;
			}
			if used == overlay.labels.len() {
				overlay.labels.push(Row::default());
			}
			let row = &mut overlay.labels[used];
			row.focused = !link && (v.hover == Some(i) || v.selected.contains(&i));
			used += 1;
			if row.key != Some((link, i, detail)) {
				row.key = Some((link, i, detail));
				row.detail.clear();
				if link {
					row.text.clone_from(info.links[i].as_ref().unwrap());
				} else {
					let label = info.labels[i].as_ref().unwrap();
					row.text.clone_from(&label.text);
					if detail && let Some(s) = &label.detail {
						row.detail.clone_from(s);
					}
				}
			}
		}
		let mut rows = overlay.labels.iter_mut();
		drop(v);
		for item in placed {
			let root = if let Kind::Anchor(i) = item.kind {
				overlay.slots[i]
			} else {
				let row = rows.next().unwrap();
				let [root, title, detail] = *row.nodes.get_or_insert_with(|| {
					let root = child(doc, el, "spatial-label");
					[root, child(doc, root, "spatial-name"), child(doc, root, "spatial-detail")]
				});
				doc.set_frame_text(title, &row.text);
				doc.set_frame_text(detail, &row.detail);
				doc.toggle_class(detail, "spatial-hidden", row.detail.is_empty());
				doc.toggle_class(root, "spatial-link", matches!(item.kind, Kind::Link(_)));
				doc.toggle_class(root, "spatial-focus", row.focused);
				root
			};
			doc.remove_class(root, "spatial-hidden");
			let at = item.at / scale;
			let size = item.size / scale;
			doc.style(root)
				.set(Property::Left, at.x)
				.set(Property::Top, at.y)
				.set(Property::Width, size.x)
				.set(Property::Height, size.y);
		}
		for row in rows {
			if let Some([root, ..]) = row.nodes {
				doc.add_class(root, "spatial-hidden");
			}
		}
		for (i, &slot) in overlay.slots.iter().enumerate() {
			if shown & (1 << i) == 0 {
				doc.add_class(slot, "spatial-hidden");
			}
		}
		doc.set_state(el, overlay);
		doc.mark_paint(el);
		moving
	}
}
