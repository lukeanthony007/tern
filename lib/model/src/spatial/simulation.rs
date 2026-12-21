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

pub(super) struct Layout {
	forces:    Forces,
	bodies:    Vec<Body>,
	seeds:     Vec<Vec3>,
	last:      Option<f64>,
	quiet:     usize,
	remaining: usize,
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
		})
	}

	pub(super) fn inherit(
		&mut self,
		points: &mut [Point],
		constraints: &[Constraint],
		named: &HashMap<&str, usize>,
		old: &Viewport,
	) {
		let Some(previous) = &old.layout else { return };
		self.forces.fields.seconds = previous.forces.fields.seconds;
		if self.forces.fields.interactive {
			self.forces.fields.pointer = previous.forces.fields.pointer;
		}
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
			if !body.pinned {
				body.velocity = previous.bodies[j].velocity;
			}
		}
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
			body.velocity = velocity * (STEP as f32 * 0.001);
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
		let budget = (2048 / layout.bodies.len()).clamp(1, 4);
		*last = now - elapsed % STEP;
		let held = self.drag.and_then(|d| d.marker());
		let config = self.scene.simulation.unwrap();
		if layout.forces.fields.pointer.is_some() {
			layout.forces.fields.camera = Some(self.camera);
		}
		let mut changed = false;
		for _ in 0..due.min(budget).min(layout.remaining) {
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
			self.home = Camera::fit(&self.scene.points);
			if self.moved
				|| self.drag.is_some()
				|| self.flight.is_some()
				|| layout.forces.fields.continuous
				|| layout.forces.fields.pointer.is_some()
			{
				self.camera.update_bounds(self.home);
			} else {
				self.camera = self.home;
			}
		}
		layout.remaining > 0
	}
}
