//! A retained, transparent perspective viewport for points and connecting
//! segments. The host supplies geometry, not frames. Moving the camera only
//! changes the view.

mod camera;
mod fields;
mod forces;
mod geometry;
mod info;
mod input;
mod motion;
mod placement;
mod simulation;
mod travel;

use std::{
	collections::{BTreeSet, HashMap},
	sync::Arc,
};

pub use fields::{Center, Field, FieldKind};
pub use info::{Anchor, Information, Label, Reveal};
pub use input::Interaction;
pub use motion::Motion;
use simulation::Layout;
pub use simulation::{Constraint, Simulation};
use stencil_color::Rgba8;
use stencil_gfx::Radii;
use stencil_math::{Vec2, Vec3};
use stencil_ui::{
	Document, Event, EventKind, Key, NodeId, PaintCx, Painted, PointerButton, ScrollPhase,
};
pub use travel::{CameraAction, CameraCue};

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

/// A soft spherical light distribution centered on a named marker. It has
/// no mass, pick target or influence on framing.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Cloud {
	/// Index of the marker whose current position supplies the center.
	pub point:   usize,
	/// Support radius in world units.
	pub radius:  f32,
	/// Straight sRGB tint; alpha scales the density.
	pub color:   Rgba8,
	/// Peak density (0 to 1).
	pub density: f32,
	/// Exponential falloff with squared radial distance (1 to 16).
	pub falloff: f32,
}

/// A force-directed link, with endpoint-degree weighting already applied.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Spring {
	/// Rest distance between centers in world units.
	pub distance: f32,
	/// Fraction of the error corrected at full temperature.
	pub strength: f32,
}

/// A cooling network, distinct from the continuously driven field solver.
#[derive(Clone, Debug, PartialEq)]
pub struct Constellation {
	/// Negative repulsive charge per point.
	pub charges: Vec<f32>,
	/// One physical link per segment.
	pub springs: Vec<Spring>,
	/// Maximum range of the many-body force.
	pub range:   f32,
	/// Background lights, excluded from framing, picking and simulation.
	pub stars:   usize,
}

impl Constellation {
	/// Validate parallel data before passing it to the solver.
	#[must_use]
	pub fn valid(&self, points: usize, segments: usize) -> bool {
		self.charges.len() == points
			&& self.springs.len() == segments
			&& self.stars <= 4096
			&& (0.001..=1e6).contains(&self.range)
			&& self.charges.iter().all(|v| (-10000.0..=0.0).contains(v))
			&& self
				.springs
				.iter()
				.all(|s| (0.0..=10000.0).contains(&s.distance) && (0.0..=10000.0).contains(&s.strength))
	}
}

/// Owned scene data. Only named markers are interactive. Empty `ids` means
/// a decorative scene; otherwise one optional unique name per point.
#[derive(Default)]
pub struct Scene {
	/// Per-edge springs and point charges, or a static constellation without
	/// simulation.
	pub constellation: Option<Constellation>,
	/// Leave keys to the surrounding application, for example during search.
	pub pass_keys:     bool,
	/// A one-shot camera command, keyed independently of geometry updates.
	pub camera:        Option<CameraCue>,
	/// Override the current selection without simulating a click.
	pub selection:     Option<BTreeSet<usize>>,
	/// World-space markers.
	pub points:        Vec<Point>,
	/// Connections indexed into `points`.
	pub segments:      Vec<Segment>,
	/// Stable keys retained across changes of order.
	pub ids:           Vec<Option<String>>,
	/// Enable force-directed positioning of named markers.
	pub simulation:    Option<Simulation>,
	/// Additional world and pointer forces, evaluated by the graph solver.
	pub fields:        Vec<Field>,
	/// Light attached to markers, in addition to their own materials.
	pub atmosphere:    Vec<Cloud>,
	/// Optional pointer and camera dynamics.
	pub motion:        Option<Motion>,
	/// Empty or one entry per point, in point order.
	pub constraints:   Vec<Constraint>,
	/// Optional projected names, relationships and component hosts.
	pub info:          Information,
}

/// A scene mounted on one element. Its camera, drag and GPU resources have the
/// lifetime of that element, not of the document that published its data.
pub struct Viewport {
	model:     Arc<Model>,
	node:      Arc<ModelNode>,
	look:      Arc<ModelState>,
	home:      Camera,
	camera:    Camera,
	moved:     bool,
	scene:     Scene,
	layout:    Option<Layout>,
	drag:      Option<input::Drag>,
	pilot:     input::Pilot,
	kinetics:  Option<Box<motion::Kinetics>>,
	flight:    Option<travel::Flight>,
	target:    Option<travel::Target>,
	history:   Vec<(Camera, bool)>,
	hover:     Option<usize>,
	selected:  BTreeSet<usize>,
	displaced: BTreeSet<usize>,
	painted:   BTreeSet<usize>,
	dirty:     bool,
}

impl Painted for Viewport {
	fn paint(&mut self, cx: &mut PaintCx<'_>) {
		let rect = cx.content.raw();
		if rect.w > 0.0 && rect.h > 0.0 {
			// Annotated scenes advance before layout so native controls and
			// geometry share a camera pose and a simulation step.
			if self.scene.info.empty() {
				if !cx.doc.window_focused() {
					self.pilot = Default::default();
				}
				if self.advance(cx.now, cx.doc.reduced_motion) {
					cx.request_frame();
				}
			}
			if self.dirty {
				self.highlight();
			}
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
	pub fn show(doc: &mut Document, el: NodeId, mut scene: Scene) -> bool {
		let Scene { ref points, ref segments, ref ids, simulation, ref constraints, .. } = scene;
		let mut named = HashMap::new();
		if !ids.is_empty() && ids.len() != points.len() {
			return false;
		}
		for (i, id) in ids.iter().enumerate() {
			if let Some(id) = id
				&& (id.trim().is_empty() || id.len() > 128 || named.insert(id.as_str(), i).is_some())
			{
				return false;
			}
		}
		if scene
			.constellation
			.as_ref()
			.is_some_and(|c| !c.valid(points.len(), segments.len()) || !scene.fields.is_empty())
			|| simulation.is_some_and(|config| named.is_empty() || !config.valid())
			|| scene.fields.len() > 32
			|| (!scene.fields.is_empty()
				&& (simulation.is_none() || scene.fields.iter().any(|f| !f.valid(ids))))
			|| (!constraints.is_empty()
				&& (simulation.is_none()
					|| constraints.len() != points.len()
					|| constraints.iter().enumerate().any(|(i, c)| {
						(c.pinned.is_some() || c.cluster.is_some() || c.mass.is_some())
							&& ids[i].is_none()
							|| c.mass.is_some_and(|m| !(0.1..=100.).contains(&m))
							|| c
								.cluster
								.as_ref()
								.is_some_and(|s| s.trim().is_empty() || s.len() > 128)
					}))) {
			return false;
		}
		if scene.selection.as_ref().is_some_and(|s| {
			s.len() > 8192 || s.iter().any(|&i| !ids.get(i).is_some_and(Option::is_some))
		}) || scene.motion.is_some_and(|m| !m.valid())
			|| scene.atmosphere.len() > 32768
			|| scene.atmosphere.iter().any(|c| {
				!ids.get(c.point).is_some_and(Option::is_some)
					|| !(0.001..=10000.).contains(&c.radius)
					|| !(0.0..=1.0).contains(&c.density)
					|| !(1.0..=16.).contains(&c.falloff)
			})
			|| !scene.info.valid(&scene)
			|| points.is_empty()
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
		let previous = doc
			.painted::<Self>(el)
			.and_then(|v| v.scene.camera.as_ref().map(|c| c.seq));
		let command = match &scene.camera {
			Some(cue) => {
				let Some(command) = cue.resolve(&named) else {
					return false;
				};
				(previous != Some(cue.seq)).then_some(command)
			},
			None => None,
		};
		let now = doc.now;
		let reduced = doc.reduced_motion;
		let mut layout = Layout::new(&scene);
		let retained = doc.painted::<Self>(el).map(|old| {
			if let Some(layout) = &mut layout {
				let same_network = scene.constellation.is_some()
					&& scene.constellation == old.scene.constellation
					&& scene.simulation == old.scene.simulation
					&& scene.ids == old.scene.ids
					&& scene
						.segments
						.iter()
						.map(|s| s.ends)
						.eq(old.scene.segments.iter().map(|s| s.ends));
				layout.inherit(&mut scene.points, constraints, &named, &old, same_network);
			}
			// Freezing and resuming a constellation must not put its stars back at
			// their seeds.
			if scene.constellation.is_some()
				&& old.scene.constellation.is_some()
				&& (layout.is_none() || old.layout.is_none())
			{
				for (i, id) in old.scene.ids.iter().enumerate() {
					if let Some(&j) = id.as_deref().and_then(|id| named.get(id)) {
						scene.points[j].position = old.scene.points[i].position;
					}
				}
			}
			let selected = old
				.selected
				.iter()
				.filter_map(|&i| named.get(old.scene.ids[i].as_deref()?).copied())
				.collect();
			let hover = old
				.hover
				.and_then(|i| named.get(old.scene.ids[i].as_deref()?).copied());
			let target = old
				.target
				.as_ref()
				.and_then(|t| t.remap(&old.scene.ids, &named));
			(selected, hover, target)
		});
		if reduced && let Some(layout) = &mut layout {
			layout.settle(&mut scene);
		}
		let home = Camera::for_scene(&scene);
		let model = geometry::build(
			&scene.points,
			&scene.segments,
			&scene.atmosphere,
			layout.is_some(),
			scene.constellation.as_ref().map(|c| c.stars),
		);
		if let Some((selected, hover, target)) = retained {
			doc.update_painted::<Self, _>(el, |v| {
				v.kinetics =
					(scene.motion.is_some() || scene.constellation.is_some()).then(Box::default);
				// A paired host can repaint the selection while the next finger
				// is down. Only keep a grab if its indices still name the same
				// stars.
				if v.drag.is_some()
					&& (command.is_some()
						|| v.scene.constellation.is_none()
						|| scene.constellation.is_none()
						|| v.scene.ids != scene.ids)
				{
					v.drag = None;
				}
				v.scene = scene;
				v.layout = layout;
				v.model = model;
				v.look = Arc::default();
				if v.scene.pass_keys || v.scene.constellation.is_none() {
					v.pilot = Default::default();
				}
				if v.target.is_some() && target.is_none() {
					v.flight = None;
					v.moved = false;
				}
				v.target = target;
				v.hover = hover;
				if let Some(controlled) = v.scene.selection.take() {
					if v
						.target
						.as_ref()
						.is_some_and(|t| t.track && !controlled.contains(&t.indices[0]))
					{
						v.target = None;
						v.flight = None;
					}
					v.selected = controlled;
				} else {
					v.selected = selected;
				}
				v.displaced.clear();
				v.painted.clear();
				v.dirty = hover.is_some() || !v.selected.is_empty();
				v.home = home;
				if v.moved || v.flight.is_some() {
					v.camera.update_bounds(home);
				} else {
					v.reset();
				}
				if let Some(command) = command {
					v.direct(command, now, reduced);
				}
			});
			Self::mount_info(doc, el);
			Self::refresh_info(doc, el);
			return true;
		}
		let selection = scene.selection.take().unwrap_or_default();
		let mut viewport = Self {
			model,
			node: ModelNode::new(),
			look: Arc::default(),
			camera: if scene.constellation.is_some() && layout.is_some() && !reduced {
				home.opening()
			} else {
				home
			},
			home,
			moved: false,
			drag: None,
			pilot: Default::default(),
			kinetics: (scene.motion.is_some() || scene.constellation.is_some()).then(Box::default),
			scene,
			layout,
			hover: None,
			dirty: !selection.is_empty(),
			selected: selection,
			displaced: BTreeSet::new(),
			painted: BTreeSet::new(),
			flight: None,
			target: None,
			history: Vec::new(),
		};
		if let Some(command) = command {
			viewport.direct(command, now, reduced);
		}
		doc.set_painted(el, viewport);
		Self::mount_info(doc, el);
		doc.observe_reduced_motion(el, |doc, el, _| {
			Self::refresh_info(doc, el);
			doc.mark_paint(el);
		});
		doc.set_attr(el, "tabindex", "0");
		// Advertise a native drag control so hosts deliver every contact to
		// the stock arena instead of preempting its pinch and rotation.
		doc.set_attr(el, "data-gesture-drag", "both");
		use EventKind as E;
		for kind in [
			E::PointerDown,
			E::PointerMove,
			E::PointerLeave,
			E::PointerUp,
			E::LostPointerCapture,
			E::PointerCancel,
			E::DblClick,
			E::SmartMagnify,
			E::Wheel,
			E::Magnify,
			E::Rotate,
			E::KeyDown,
			E::KeyUp,
			E::FocusOut,
		] {
			doc.on_event(el, kind, Self::input);
		}
		true
	}

	fn reset(&mut self) {
		self.camera = self.home;
		self.moved = false;
	}
}

#[cfg(test)]
mod tests {
	use stencil_ui::{InputEvent, Modifiers, Pointer, Tag, css::Property};

	use super::*;

	#[test]
	fn atmosphere_follows_displacement_without_changing_fit_or_pick_geometry() {
		let mut doc = Document::new();
		let el = doc.create(Tag::Div);
		doc.append(doc.body(), el);
		let point = Point {
			position: Vec3::ZERO,
			radius:   0.1,
			color:    Rgba8::new(10, 80, 150, 255),
			material: Material::Star { glow: 1., core: 1., falloff: 4. },
		};
		let cloud =
			Cloud { point: 0, radius: 12., color: point.color, density: 0.25, falloff: 5. };
		let scene = |i| Scene {
			points: vec![point],
			ids: vec![Some("anchor".to_owned())],
			atmosphere: vec![Cloud { point: i, ..cloud }, cloud],
			..Default::default()
		};
		assert!(Viewport::show(&mut doc, el, scene(0)));
		assert!(!Viewport::show(&mut doc, el, scene(1)));
		doc.update_painted::<Viewport, _>(el, |v| {
			assert_eq!(v.home, Camera::fit(&[point]));
			assert_eq!(v.scene.points.len(), 1);
			v.scene.points[0].position = Vec3::Y;
			v.displaced.insert(0);
			v.highlight();
			let mut moved = 0;
			for (_, vertices) in &v.look.vertices {
				for vertex in vertices {
					assert_eq!(vertex.position, Vec3::Y);
					moved += 1;
				}
			}
			assert_eq!(moved, 3);
		});
	}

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
		assert!(Viewport::show(&mut doc, el, Scene { points: vec![point], ..Default::default() }));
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
		assert!(Viewport::show(&mut doc, el, Scene { points: vec![point], ..Default::default() }));
		assert_eq!(camera(&doc), moved);
		assert!(!Viewport::show(&mut doc, el, Scene {
			points: vec![point],
			segments: vec![Segment { ends: [0, 1], color: point.color }],
			..Default::default()
		}));
		assert_eq!(camera(&doc), moved);
		let next = [point, Point { position: Vec3::X * 4.0, ..point }];
		assert!(Viewport::show(&mut doc, el, Scene { points: next.to_vec(), ..Default::default() }));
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
