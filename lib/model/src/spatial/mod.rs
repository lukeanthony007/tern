//! A retained, transparent perspective viewport for points and connecting
//! segments. The host supplies geometry, not frames. Moving the camera only
//! changes the view.

mod camera;
mod geometry;

use std::sync::Arc;

use stencil_color::Rgba8;
use stencil_gfx::Radii;
use stencil_math::{Vec2, Vec3};
use stencil_ui::{
	Document, Event, EventKind, Key, NodeId, PaintCx, Painted, PointerButton, ScrollPhase,
};

use self::camera::Camera;
use crate::{Model, ModelNode, ModelState};

/// Shading of a marker. Solid surfaces occlude light; stars add light
/// without obscuring one another.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Material {
	/// Studio-lit sphere.
	#[default]
	Solid,
	/// A camera-facing particle with a world-space body and a soft halo.
	Star {
		/// Halo intensity (0 to 4).
		glow:    f32,
		/// White center intensity (0 to 2).
		core:    f32,
		/// Exponential falloff with squared radial distance (1 to 16).
		falloff: f32,
	},
}

impl Material {
	/// Whether all intensities and the radial falloff are in range.
	#[must_use]
	pub fn valid(self) -> bool {
		match self {
			Self::Solid => true,
			Self::Star { glow, core, falloff } => {
				(0.0..=4.0).contains(&glow)
					&& (0.0..=2.0).contains(&core)
					&& (1.0..=16.0).contains(&falloff)
			},
		}
	}
}

/// A marker in world coordinates.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Point {
	/// Center in the scene.
	pub position: Vec3,
	/// Straight sRGB.
	pub color:    Rgba8,
	/// Radius in the same units as position.
	pub radius:   f32,
	/// How the marker interacts with light.
	pub material: Material,
}

/// A line between two markers.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Segment {
	/// Indices into the points of this scene.
	pub ends:  [u32; 2],
	/// Straight sRGB.
	pub color: Rgba8,
}

/// A scene mounted on one element. Its camera, drag and GPU resources have the
/// lifetime of that element, not of the document that published its data.
pub struct Viewport {
	model:  Arc<Model>,
	node:   Arc<ModelNode>,
	look:   Arc<ModelState>,
	home:   Camera,
	camera: Camera,
	moved:  bool,
	drag:   Option<(PointerButton, Vec2)>,
}

impl Painted for Viewport {
	fn paint(&mut self, cx: &mut PaintCx<'_>) {
		let rect = cx.content.raw();
		if rect.w > 0.0 && rect.h > 0.0 {
			let view = self.camera.view(Vec2::new(rect.w, rect.h));
			self
				.node
				.draw(cx.scene, rect, Radii::default(), &self.model, &view, &self.look);
		}
	}
}

impl Viewport {
	/// Mount on an empty element, or replace the geometry in place. An untouched
	/// camera fits the new bounds; after navigation, reset fits the latest data.
	/// Invalid geometry leaves the element alone.
	pub fn show(doc: &mut Document, el: NodeId, points: &[Point], segments: &[Segment]) -> bool {
		if points.is_empty()
			|| points.iter().any(|p| {
				!p.position.is_finite()
					|| p.position.abs().max_element() > 1.0e6
					|| !(0.0001..=1.0e6).contains(&p.radius)
					|| !p.material.valid()
			})
			|| segments
				.iter()
				.any(|s| s.ends.iter().any(|&i| i as usize >= points.len()))
		{
			return false;
		}
		let home = Camera::fit(points);
		let model = geometry::build(points, segments);
		if doc.painted::<Self>(el).is_some() {
			doc.update_painted::<Self, _>(el, |v| {
				v.model = model;
				v.home = home;
				if v.moved {
					v.camera.update_bounds(home);
				} else {
					v.reset();
				}
			});
			return true;
		}
		doc.set_painted(el, Self {
			model,
			node: ModelNode::new(),
			look: Arc::default(),
			camera: home,
			home,
			moved: false,
			drag: None,
		});
		doc.set_attr(el, "tabindex", "0");
		use EventKind as E;
		for kind in [
			E::PointerDown,
			E::PointerMove,
			E::PointerUp,
			E::LostPointerCapture,
			E::PointerCancel,
			E::DblClick,
			E::SmartMagnify,
			E::Wheel,
			E::Magnify,
			E::KeyDown,
		] {
			doc.on_event(el, kind, Self::input);
		}
		true
	}

	fn reset(&mut self) {
		self.camera = self.home;
		self.moved = false;
	}

	fn input(doc: &mut Document, ev: &mut Event) {
		use EventKind as E;
		let el = ev.current;
		let at = Vec2::new(ev.x, ev.y);
		let drag = doc.painted::<Self>(el).and_then(|v| v.drag);
		let mut delta = Vec2::ZERO;
		let mut zoom = 1.0;
		let mut orbit = false;
		let mut reset = false;
		match ev.kind {
			E::PointerDown
				if matches!(ev.button, PointerButton::Primary | PointerButton::Secondary) =>
			{
				doc.focus(el);
				doc.set_pointer_capture(el);
				doc.update_painted::<Self, _>(el, |v| v.drag = Some((ev.button, at)));
			},
			E::PointerMove => {
				let Some((button, start)) = drag else { return };
				delta = at - start;
				orbit = button == PointerButton::Secondary || ev.mods.shift;
			},
			E::PointerCancel | E::LostPointerCapture | E::PointerUp if drag.is_some() => {
				doc.update_painted::<Self, _>(el, |v| v.drag = None);
			},
			E::Wheel if !ev.mods.primary && ev.delta.y != 0.0 => zoom = (-ev.delta.y * 0.002).exp(),
			// A phaseless Ctrl+wheel belongs to the host's block zoom.
			E::Magnify if ev.phase != ScrollPhase::None => zoom = ev.scale,
			E::DblClick if ev.button == PointerButton::Primary => reset = true,
			E::SmartMagnify => reset = true,
			E::KeyDown if !ev.mods.primary && !ev.mods.secondary && !ev.mods.alt => {
				let Some(press) = ev.key_press() else { return };
				orbit = ev.mods.shift;
				match press.latin_key() {
					Key::Char('0') | Key::Home => reset = true,
					Key::Left | Key::Char('a') => delta.x = 32.0,
					Key::Right | Key::Char('d') => delta.x = -32.0,
					Key::Up | Key::Char('w') => delta.y = 32.0,
					Key::Down | Key::Char('s') => delta.y = -32.0,
					Key::Char('=' | '+') => zoom = 1.2,
					Key::Char('-') => zoom = 1.0 / 1.2,
					_ => return,
				}
			},
			_ => return,
		}
		ev.prevent();
		ev.stop();
		if !reset && delta == Vec2::ZERO && zoom == 1.0 {
			return;
		}
		let rect = doc.rect(el).raw();
		if rect.w <= 0.0 || rect.h <= 0.0 {
			return;
		}
		let size = Vec2::new(rect.w, rect.h);
		doc.update_painted::<Self, _>(el, |v| {
			if reset {
				v.reset();
				return;
			}
			if ev.kind == E::PointerMove
				&& let Some((_, last)) = &mut v.drag
			{
				*last = at;
			}
			v.moved = true;
			if zoom != 1.0 {
				let anchor = if ev.kind == E::KeyDown {
					size * 0.5
				} else {
					at - Vec2::new(rect.x, rect.y)
				};
				v.camera.zoom(zoom.clamp(0.1, 10.0), anchor, size);
			} else if orbit {
				v.camera.orbit(delta);
			} else {
				v.camera.pan(delta, size);
			}
		});
	}
}

#[cfg(test)]
mod tests {
	use stencil_ui::{InputEvent, Modifiers, Pointer, Tag, css::Property};

	use super::*;

	#[test]
	fn a_drag_survives_data_and_size_changes_and_home_refits() {
		let mut doc = Document::new();
		doc.set_viewport(640.0, 480.0, 1.0);
		let el = doc.create(Tag::Div);
		doc.append(doc.body(), el);
		doc.style(el)
			.set(Property::Width, 400.0)
			.set(Property::Height, 300.0);
		let point = Point {
			position: Vec3::ZERO,
			radius:   1.0,
			color:    Rgba8::new(240, 120, 80, 255),
			material: Material::Solid,
		};
		assert!(Viewport::show(&mut doc, el, &[point], &[]));
		doc.update(0.0);
		let camera = |doc: &Document| doc.painted::<Viewport>(el).unwrap().camera;
		let home = camera(&doc);
		let pointer = Pointer::MOUSE;
		let mods = Modifiers::default();
		for button in [PointerButton::Primary, PointerButton::Secondary] {
			let before = camera(&doc);
			doc.handle_input(InputEvent::PointerDown {
				x: 160.0,
				y: 120.0,
				pointer,
				mods,
				button,
				clicks: 1,
			});
			doc.handle_input(InputEvent::PointerMove { x: 191.0, y: 137.0, pointer, mods });
			doc.handle_input(InputEvent::PointerUp { x: 191.0, y: 137.0, pointer, mods, button });
			assert_ne!(before, camera(&doc));
		}
		let moved = camera(&doc);
		doc.style(el).set(Property::Width, 220.0);
		doc.update(20.0);
		assert!(Viewport::show(&mut doc, el, &[point], &[]));
		assert_eq!(camera(&doc), moved);
		assert!(!Viewport::show(&mut doc, el, &[point], &[Segment {
			ends:  [0, 1],
			color: point.color,
		}]));
		assert_eq!(camera(&doc), moved);
		let next = [point, Point { position: Vec3::X * 4.0, ..point }];
		assert!(Viewport::show(&mut doc, el, &next, &[]));
		doc.handle_input(InputEvent::KeyDown {
			key: Key::Home,
			mods,
			repeat: false,
			physical: Default::default(),
		});
		assert_ne!(home, camera(&doc));
		assert_eq!(camera(&doc), Camera::fit(&next));
	}
}
