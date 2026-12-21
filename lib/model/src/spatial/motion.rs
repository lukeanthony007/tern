//! Screen-space interaction physics. Keep gestures in pixels until the
//! camera projects them onto the plane of the grabbed point. The graph
//! solver alone owns a body's movement after release.
use stencil_kit::motion::{
	Spring,
	fling::{SpringParams, VelocityTracker},
};
use stencil_ui::WheelScroll;

use super::*;

/// Optional interaction policy, independent of the graph's layout forces.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Motion {
	/// Share of release travel and discrete wheel smoothing, 0..=1.
	pub inertia:    f32,
	/// Spring lag while grabbing, 0..=1. Zero follows directly.
	pub elasticity: f32,
	/// Share of release velocity handed to a free body, 0..=1.
	pub throw:      f32,
	/// Magnetic radius around the grab origin, 0..=96 CSS px.
	pub snap:       f32,
}

impl Default for Motion {
	fn default() -> Self {
		Self { inertia: 0.65, elasticity: 0.55, throw: 0.8, snap: 0.0 }
	}
}

impl Motion {
	/// Reject nonfinite and out-of-range controls at both entry points.
	pub fn valid(self) -> bool {
		[self.inertia, self.elasticity, self.throw]
			.into_iter()
			.all(|v| (0.0..=1.0).contains(&v))
			&& (0.0..=96.0).contains(&self.snap)
	}
}

// Below this speed a drop means placement, not a throw.
const FLICK: f32 = 100.0;

struct Grab {
	index:  usize,
	origin: Vec3,
	size:   Vec2,
	target: Vec2,
	x:      Spring,
	y:      Spring,
	last:   f64,
}

struct Coast {
	from:   Camera,
	travel: Vec2,
	size:   Vec2,
	orbit:  bool,
	start:  f64,
}

#[derive(Default)]
pub(super) struct Kinetics {
	tracker: VelocityTracker,
	steer:   Option<(Camera, f64, f64)>,
	grab:    Option<Grab>,
	coast:   Option<Coast>,
	wheel:   WheelScroll,
	anchor:  Vec2,
	size:    Vec2,
}

impl Kinetics {
	pub(super) fn interrupt(&mut self) {
		self.steer = None;
		self.grab = None;
		self.coast = None;
		self.wheel.clear();
	}

	/// Integrate input into a destination, not into the partially eased pose.
	pub(super) fn destination(&mut self, from: Camera, now: f64) -> &mut Camera {
		let (to, _, last) = self.steer.get_or_insert((from, now, now));
		*last = now;
		to
	}

	pub(super) fn begin(&mut self, at: Vec2, now: f64) {
		self.interrupt();
		self.tracker.reset();
		self.sample(at, now);
	}

	pub(super) fn sample(&mut self, at: Vec2, now: f64) {
		self.tracker.add(now, at.x.into(), at.y.into());
	}

	pub(super) fn velocity(&self, now: f64) -> Vec2 {
		let v = self.tracker.velocity(now).as_vec2();
		if v.length() < FLICK { Vec2::ZERO } else { v }
	}

	pub(super) fn coast(&mut self, from: Camera, orbit: bool, size: Vec2, now: f64, inertia: f32) {
		// Bound the projected throw so a fast flick can't lose the scene.
		let travel =
			(self.velocity(now) * (0.16 * inertia)).clamp_length_max(size.min_element() * 0.55);
		if travel.length() >= 0.5 {
			self.coast = Some(Coast { from, orbit, size, start: now, travel });
		}
	}

	pub(super) fn wheel(
		&mut self,
		camera: &mut Camera,
		zoom: f32,
		at: Vec2,
		size: Vec2,
		now: f64,
		inertia: f32,
	) {
		self.coast = None;
		self.anchor = at;
		self.size = size;
		// Split logarithmic travel, not the zoom factor itself. The final
		// scale is the same as direct input, including at the zoom limits.
		let share = inertia * 0.9;
		camera.zoom(zoom.powf(1.0 - share), at, size);
		let (high, low) = camera::ZOOM_RANGE;
		let pos = (camera.zoom_ratio() / low).ln() * 500.0;
		self.wheel.push(
			(zoom.ln() * share * 500.0).into(),
			now,
			pos.into(),
			((high / low).ln() * 500.0).into(),
		);
	}

	pub(super) fn follow(&mut self, index: usize, origin: Vec3, target: Vec2, size: Vec2, now: f64) {
		let grab = self.grab.get_or_insert_with(|| Grab {
			index,
			origin,
			size,
			target,
			x: Spring::default(),
			y: Spring::default(),
			last: now,
		});
		if grab.x == Spring::at(grab.target.x.into()) && grab.y == Spring::at(grab.target.y.into()) {
			grab.last = now;
		}
		grab.target = target;
		grab.size = size;
	}
}

impl Viewport {
	pub(super) fn kinetic_step(&mut self, now: f64, reduced: bool) -> bool {
		let Some(k) = &mut self.kinetics else {
			return false;
		};
		if let Some((to, previous, last)) = &mut k.steer {
			to.update_bounds(self.home);
			if reduced || now - *last >= 700.0 {
				self.camera = *to;
				k.steer = None;
				return false;
			}
			// Twenty percent per reference frame at 60 Hz, independent of refresh
			// rate.
			let fraction = 1.0 - 0.8f32.powf(((now - *previous).max(0.0) * 0.06) as f32);
			self.camera = self.camera.interpolate(*to, fraction);
			*previous = now;
			return true;
		}
		if let Some(g) = &mut k.grab {
			let elasticity = self.scene.motion.unwrap().elasticity as f64;
			let params =
				SpringParams::from_response(0.055 + 0.19 * elasticity, 1.0 - 0.18 * elasticity);
			let dt = (now - g.last).max(0.0) * 0.001;
			g.last = g.last.max(now);
			g.x.step(g.target.x.into(), params.k, params.c, dt);
			g.y.step(g.target.y.into(), params.k, params.c, dt);
			let offset = Vec2::new(g.x.x as f32, g.y.x as f32);
			let active =
				!reduced && (offset.distance(g.target) > 0.1 || g.x.v.abs().max(g.y.v.abs()) > 2.0);
			let pos = self
				.camera
				.drag_point(g.origin, if active { offset } else { g.target }, g.size);
			let i = g.index;
			if !active {
				g.x = Spring::at(g.target.x.into());
				g.y = Spring::at(g.target.y.into());
			}
			if self.scene.points[i].position != pos {
				self.position(i, pos);
			}
			return active;
		}
		if let Some(c) = &k.coast {
			if !reduced {
				// Always evaluate from release, not the last frame: diagonal
				// orbit composition otherwise depends on refresh rate.
				let left = (-((now - c.start).max(0.0) / 125.0)).exp() as f32;
				let active = c.travel.length() * left > 0.1;
				let delta = if active {
					c.travel * (1.0 - left)
				} else {
					c.travel
				};
				self.camera = c.from;
				self.camera.update_bounds(self.home);
				if c.orbit {
					self.camera.orbit(delta);
				} else {
					self.camera.pan(delta, c.size);
				}
				if active {
					return true;
				}
			}
			k.coast = None;
		}
		if k.wheel.active() {
			let delta = k.wheel.step(now, !reduced);
			self
				.camera
				.zoom((delta as f32 * 0.002).exp(), k.anchor, k.size);
		}
		k.wheel.active()
	}
}
