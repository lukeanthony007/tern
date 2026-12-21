//! Simulation lives on the mounted viewport, not on the wire. Coordinates
//! seed new bodies; surviving ids carry their motion through graph edits.
use super::{
	forces::{Body, Forces},
	*,
};

/// Force coefficients per 60 Hz step. Distances are measured in world units.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Simulation {
	/// Pull toward the origin.
	pub gravity:    f32,
	/// Strength of edge springs.
	pub attraction: f32,
	/// Separation between bodies.
	pub repulsion:  f32,
	/// Fraction of velocity lost per step.
	pub damping:    f32,
	/// Rest gap between two linked markers' surfaces.
	pub spacing:    f32,
	/// Pull toward the centroid of a named group.
	pub clustering: f32,
}

impl Default for Simulation {
	fn default() -> Self {
		Self {
			gravity:    0.004,
			attraction: 0.06,
			repulsion:  0.035,
			damping:    0.18,
			spacing:    1.0,
			clustering: 0.018,
		}
	}
}

impl Simulation {
	/// Accepted range of each coefficient.
	pub fn valid(self) -> bool {
		[self.gravity, self.attraction, self.damping, self.clustering]
			.into_iter()
			.all(|v| (0.0..=1.0).contains(&v))
			&& (0.0..=10.0).contains(&self.repulsion)
			&& (0.001..=10000.0).contains(&self.spacing)
	}
}

/// Optional per-point layout constraints. Unspecified pins retain user changes.
#[derive(Clone, Default)]
pub struct Constraint {
	/// Shared name of a cluster.
	pub cluster: Option<String>,
	/// Whether this body stays fixed under force.
	pub pinned:  Option<bool>,
	/// Inertial and repulsive mass; absent means unit mass.
	pub mass:    Option<f32>,
}

const STEP: f64 = 1000.0 / 60.0;
// Bound even undamped or contradictory systems. A drag or edit wakes them.
const LIMIT: usize = 600;

// d3-force-3d defaults: alpha reaches .001 in 300 ticks.
const ALPHA_KEEP: f32 = 0.9772372;
const ALPHA_MIN: f32 = 0.001;

pub(super) struct Layout {
	forces:    Forces,
	bodies:    Vec<Body>,
	seeds:     Vec<Vec3>,
	last:      Option<f64>,
	quiet:     usize,
	remaining: usize,
	alpha:     Option<f32>,
	framed:    bool,
}

impl Layout {
	pub(super) fn new(scene: &Scene) -> Option<Self> {
		scene.simulation?;
		let n = scene.points.len();
		let mut groups = HashMap::new();
		let bodies = scene
			.ids
			.iter()
			.enumerate()
			.map(|(i, id)| {
				let constraint = scene.constraints.get(i);
				let cluster = constraint.and_then(|c| c.cluster.as_deref()).map(|name| {
					let next = groups.len();
					*groups.entry(name).or_insert(next)
				});
				Body {
					active: id.is_some(),
					mass: constraint.and_then(|c| c.mass).unwrap_or(1.),
					pinned: constraint.and_then(|c| c.pinned).unwrap_or(false),
					cluster,
					..Default::default()
				}
			})
			.collect();
		let mut forces = Forces::new(n);
		forces.fields = fields::Fields::new(scene);
		Some(Self {
			forces,
			bodies,
			seeds: scene.points.iter().map(|p| p.position).collect(),
			last: None,
			quiet: 0,
			remaining: LIMIT,
			alpha: scene.constellation.as_ref().map(|_| 1.0),
			framed: false,
		})
	}

	pub(super) fn inherit(
		&mut self,
		points: &mut [Point],
		constraints: &[Constraint],
		named: &HashMap<&str, usize>,
		old: &Viewport,
		same_network: bool,
	) {
		let Some(previous) = &old.layout else {
			// Frozen views retain world positions but have no integrator.
			// Resume those stars at rest instead of replaying the initial
			// expansion.
			if let Some(alpha) = &mut self.alpha
				&& old.scene.constellation.is_some()
				&& old
					.scene
					.ids
					.iter()
					.flatten()
					.any(|id| named.contains_key(id.as_str()))
			{
				*alpha = 0.05;
				self.framed = true;
			}
			return;
		};
		self.framed = previous.alpha.is_some() && previous.framed;
		if same_network && self.alpha.is_some() && previous.alpha.is_some() {
			self.alpha = previous.alpha;
			self.remaining = previous.remaining;
			self.quiet = previous.quiet;
			self.last = previous.last;
			self.forces.random = previous.forces.random;
		}
		self.forces.fields.seconds = previous.forces.fields.seconds;
		if self.forces.fields.interactive {
			self.forces.fields.pointer = previous.forces.fields.pointer;
		}
		let mut inherited = 0;
		for (j, id) in old.scene.ids.iter().enumerate() {
			let Some(&i) = id.as_deref().and_then(|name| named.get(name)) else {
				continue;
			};
			let pin = constraints.get(i).and_then(|c| c.pinned);
			let body = &mut self.bodies[i];
			body.pinned = pin.unwrap_or(previous.bodies[j].pinned);
			if pin == Some(true) && self.seeds[i] != previous.seeds[j] {
				continue;
			}
			points[i].position = old.scene.points[j].position;
			inherited += 1;
			if !body.pinned && (self.alpha.is_none() || same_network) {
				body.velocity = previous.bodies[j].velocity;
			}
		}
		if same_network {
			return;
		}
		if let Some(alpha) = &mut self.alpha {
			// The reference rebuilds surviving stars at rest. A pure filter
			// needs only a gentle adjustment, not a fresh explosion.
			let fresh = self.bodies.iter().filter(|b| b.active).count() - inherited;
			*alpha = if fresh == 0 {
				0.05
			} else if fresh * 4 < self.bodies.iter().filter(|b| b.active).count() {
				0.3
			} else {
				1.0
			};
		}
	}

	/// Place a reduced-motion constellation before building its geometry.
	/// Generic scenes retain their existing pause-on-reduced-motion behavior.
	pub(super) fn settle(&mut self, scene: &mut Scene) {
		self.settle_held(scene, None);
	}

	fn settle_held(&mut self, scene: &mut Scene, held: Option<usize>) {
		let Some(config) = scene.constellation.as_ref() else {
			return;
		};
		let Some(alpha) = &mut self.alpha else { return };
		while *alpha >= ALPHA_MIN {
			*alpha *= ALPHA_KEEP;
			self.forces.constellation(
				config,
				&mut scene.points,
				&scene.segments,
				&mut self.bodies,
				held,
				*alpha,
			);
		}
		for body in &mut self.bodies {
			body.velocity = Vec3::ZERO;
		}
		self.remaining = 0;
		self.last = None;
		self.framed = true;
	}

	/// Pointer fields must wake a sleeping graph even between markers.
	pub(super) fn cursor(&mut self, next: Option<(Vec2, Vec2)>) -> bool {
		if !self.forces.fields.interactive || self.forces.fields.pointer == next {
			return false;
		}
		self.forces.fields.pointer = next;
		self.wake();
		true
	}

	pub(super) fn wake(&mut self) {
		if let Some(alpha) = &mut self.alpha {
			*alpha = alpha.max(0.3);
		}
		self.quiet = 0;
		if self.remaining == 0 {
			self.last = None;
		}
		self.remaining = LIMIT;
	}

	/// Convert projected world units/second to the solver's fixed time step.
	pub(super) fn release(&mut self, index: usize, velocity: Vec3) {
		let body = &mut self.bodies[index];
		if !body.pinned {
			body.velocity = if self.alpha.is_some() {
				Vec3::ZERO
			} else {
				velocity * (STEP as f32 * 0.001)
			};
		}
		self.wake();
	}

	pub(super) fn toggle(&mut self, selected: &BTreeSet<usize>) -> bool {
		let pinned = selected.iter().any(|&i| !self.bodies[i].pinned);
		for &i in selected {
			self.bodies[i].pinned = pinned;
			self.bodies[i].velocity = Vec3::ZERO;
		}
		self.wake();
		pinned
	}
}

impl Viewport {
	pub(super) fn simulate(&mut self, now: f64, reduced: bool) -> bool {
		let Some(layout) = &mut self.layout else {
			return false;
		};
		if reduced {
			if layout.alpha.is_some() && layout.remaining > 0 {
				layout.settle_held(&mut self.scene, self.drag.and_then(|d| d.marker()));
				self.dirty = true;
				self.home = Camera::for_scene(&self.scene);
				if self.moved || self.drag.is_some() || self.flight.is_some() {
					self.camera.update_bounds(self.home);
				} else {
					self.camera = self.home;
				}
			}
			layout.last = None;
			return false;
		}
		if layout.remaining == 0 {
			return false;
		}
		let last = layout.last.get_or_insert(now);
		// Drop backlog after a suspension. In dense scenes, never turn a
		// missed frame into several expensive steps before the next input.
		let elapsed = now - *last;
		let due = (elapsed / STEP) as usize;
		if due == 0 {
			return true;
		}
		let budget = (2048 / layout.bodies.len().max(1)).clamp(1, 4);
		*last = now - elapsed % STEP;
		let held = self.drag.and_then(|d| d.marker());
		let config = self.scene.simulation.unwrap();
		if layout.forces.fields.pointer.is_some() {
			layout.forces.fields.camera = Some(self.camera);
		}
		let mut changed = false;
		for _ in 0..due.min(budget).min(layout.remaining) {
			if let (Some(alpha), Some(constellation)) = (&mut layout.alpha, &self.scene.constellation)
			{
				let target = if held.is_some() { 0.3 } else { 0.0 };
				*alpha = target + (*alpha - target) * ALPHA_KEEP;
				let speed = layout.forces.constellation(
					constellation,
					&mut self.scene.points,
					&self.scene.segments,
					&mut layout.bodies,
					held,
					*alpha,
				);
				changed |= speed > 0.0;
				if held.is_none() && *alpha < ALPHA_MIN {
					layout.remaining = 0;
					for body in &mut layout.bodies {
						body.velocity = Vec3::ZERO;
					}
					break;
				}
				continue;
			}
			let speed = layout.forces.tick(
				config,
				&mut self.scene.points,
				&self.scene.segments,
				&mut layout.bodies,
				held,
			);
			changed |= speed > 0.0;
			if layout.forces.fields.continuous {
				layout.remaining = LIMIT;
				layout.quiet = 0;
				continue;
			}
			layout.remaining -= 1;
			layout.quiet = if speed < 0.0005 { layout.quiet + 1 } else { 0 };
			if layout.quiet >= 12 {
				layout.remaining = 0;
				break;
			}
		}
		if changed {
			self.dirty = true;
			self.home = Camera::for_scene(&self.scene);
			let frame = match layout.alpha {
				None => true,
				Some(alpha) if !layout.framed && alpha < 0.1 => {
					layout.framed = true;
					true
				},
				Some(_) => false,
			};
			if self.moved
				|| self.drag.is_some()
				|| self.flight.is_some()
				|| layout.forces.fields.continuous
				|| layout.forces.fields.pointer.is_some()
				|| !frame
			{
				self.camera.update_bounds(self.home);
			} else if layout.alpha.is_some() {
				self.flight = Some(travel::Flight::opening(self.camera, self.home, now));
			} else {
				self.camera = self.home;
			}
		}
		layout.remaining > 0
	}
}

#[cfg(test)]
mod tests {
	use stencil_ui::Tag;

	use super::*;

	fn scene() -> Scene {
		let point = |position| Point {
			position,
			radius: 1.0,
			color: Rgba8::new(255, 255, 255, 255),
			material: Material::Solid,
		};
		Scene {
			points: vec![point(Vec3::splat(-10.0)), point(Vec3::splat(10.0))],
			ids: vec![Some("a".into()), Some("b".into())],
			simulation: Some(Simulation::default()),
			constellation: Some(Constellation {
				charges: vec![-20.0; 2],
				springs: vec![],
				range:   1000.0,
				stars:   0,
			}),
			..Default::default()
		}
	}

	#[test]
	fn frozen_constellations_do_not_create_a_solver() {
		let mut scene = scene();
		scene.simulation = None;
		assert!(Layout::new(&scene).is_none());
	}

	#[test]
	fn reduced_motion_settles_once_and_drag_wakes_without_fling() {
		let mut scene = scene();
		let mut layout = Layout::new(&scene).unwrap();
		let start = scene.points[0].position;
		layout.settle(&mut scene);
		assert_ne!(scene.points[0].position, start);
		assert_eq!(layout.remaining, 0);
		assert!(layout.alpha.unwrap() < ALPHA_MIN);
		assert!(layout.bodies.iter().all(|b| b.velocity == Vec3::ZERO));
		let settled = scene.points[0].position;
		layout.settle(&mut scene);
		assert_eq!(scene.points[0].position, settled);
		layout.release(0, Vec3::splat(1000.0));
		assert_eq!(layout.alpha, Some(0.3));
		assert_eq!(layout.bodies[0].velocity, Vec3::ZERO);
		assert_eq!(layout.remaining, LIMIT);
		layout.settle_held(&mut scene, Some(0));
		assert_eq!(scene.points[0].position, settled);
	}

	#[test]
	fn resuming_a_frozen_network_keeps_its_layout_and_camera() {
		let mut doc = Document::new();
		let el = doc.create(Tag::Div);
		doc.append(doc.body(), el);
		let mut frozen = scene();
		frozen.simulation = None;
		frozen.points[0].position = Vec3::new(32., 0., 0.);
		frozen.points[1].position = -frozen.points[0].position;
		assert!(Viewport::show(&mut doc, el, frozen));
		let camera = doc.painted::<Viewport>(el).unwrap().camera;
		assert!(Viewport::show(&mut doc, el, scene()));
		let mut view = doc.painted_mut::<Viewport>(el).unwrap();
		view.advance(0., false);
		view.advance(17., false);
		assert!((view.scene.points[0].position.x - 32.).abs() < 2.);
		let size = Vec2::new(640., 480.);
		assert_eq!(view.camera.screen(Vec3::X, size), camera.screen(Vec3::X, size));
		assert!(view.flight.is_none());
	}

	#[test]
	fn appearance_updates_preserve_cooling_and_filters_start_gently_at_rest() {
		let mut doc = Document::new();
		let el = doc.create(Tag::Div);
		doc.append(doc.body(), el);
		assert!(Viewport::show(&mut doc, el, scene()));
		doc.update_painted::<Viewport, _>(el, |viewport| {
			let layout = viewport.layout.as_mut().unwrap();
			layout.alpha = Some(0.123);
			layout.remaining = 117;
			layout.last = Some(42.0);
			layout.framed = true;
			layout.bodies[0].velocity = Vec3::splat(2.0);
		});
		let old = doc.painted::<Viewport>(el).unwrap();
		let mut next = scene();
		let mut layout = Layout::new(&next).unwrap();
		let named = HashMap::from([("a", 0), ("b", 1)]);
		layout.inherit(&mut next.points, &[], &named, &old, true);
		assert_eq!(layout.alpha, Some(0.123));
		assert_eq!(layout.remaining, 117);
		assert_eq!(layout.last, Some(42.0));
		assert_eq!(layout.bodies[0].velocity, Vec3::splat(2.0));
		assert!(layout.framed);
		let mut filtered = Layout::new(&next).unwrap();
		filtered.inherit(&mut next.points, &[], &named, &old, false);
		assert_eq!(filtered.alpha, Some(0.05));
		assert_eq!(filtered.bodies[0].velocity, Vec3::ZERO);
	}
}
