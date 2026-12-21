//! World-space and pointer fields sampled against the same pre-step positions
//! as the graph forces. Point references are resolved once at scene load.
use super::{forces::Body, *};

/// A fixed location or a point to follow, indexed into the scene.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Center {
	/// World coordinates.
	Position(Vec3),
	/// A named point; never acted upon by its own field.
	Point(usize),
}

impl Center {
	fn position(self, points: &[Point]) -> Vec3 {
		match self {
			Self::Position(p) => p,
			Self::Point(i) => points[i].position,
		}
	}
}

/// One field acting on a named point or on every simulated point.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Field {
	/// Index into the scene, or all named points if absent.
	pub target: Option<usize>,
	/// Force law and parameters.
	pub kind:   FieldKind,
}

/// Speeds use radians per second. Positive strengths attract, negative repel.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum FieldKind {
	/// Guide bodies around a ring in the plane normal to `axis`.
	Orbit {
		/// The ring's origin.
		center: Center,
		/// Rotation axis, normalized on load.
		axis:   Vec3,
		/// Desired distance from the center in world units.
		radius: f32,
		/// Signed angular speed, radians per second.
		speed:  f32,
	},
	/// Smooth attraction or repulsion inside a sphere, in world units.
	Well {
		/// Location of the well.
		center:   Center,
		/// Signed pull, from -1 to 1.
		strength: f32,
		/// Cutoff distance in world units.
		radius:   f32,
	},
	/// Gentle oscillation with a stable phase per name.
	Drift {
		/// Oscillation intensity, from 0 to 1.
		strength: f32,
		/// Phase advance, radians per second.
		speed:    f32,
	},
	/// A local well in each body's depth plane, with radius in CSS pixels.
	Pointer {
		/// Signed pull, from -1 to 1.
		strength: f32,
		/// Cutoff distance in screen pixels.
		radius:   f32,
	},
}

impl Field {
	/// Check references and numeric bounds before installing any field.
	pub fn valid(&self, ids: &[Option<String>]) -> bool {
		let named = |i: usize| ids.get(i).is_some_and(Option::is_some);
		let center_ok = |c| match c {
			Center::Position(p) => p.is_finite() && p.abs().max_element() <= 1e6,
			Center::Point(i) => named(i) && self.target != Some(i),
		};
		self.target.is_none_or(named)
			&& match self.kind {
				FieldKind::Orbit { center, axis, radius, speed } => {
					center_ok(center)
						&& axis.is_finite()
						&& axis.abs().max_element() <= 1e6
						&& axis.length() >= 0.001
						&& (0.001..=10000.).contains(&radius)
						&& speed.abs() <= 6.
				},
				FieldKind::Well { center, strength, radius } => {
					center_ok(center) && (0.001..=10000.).contains(&radius) && strength.abs() <= 1.
				},
				FieldKind::Drift { strength, speed } => {
					(0.0..=1.).contains(&strength) && (0.0..=6.).contains(&speed)
				},
				FieldKind::Pointer { strength, radius } => {
					strength.abs() <= 1. && (1.0..=2048.).contains(&radius)
				},
			}
	}
}

#[derive(Default)]
pub(super) struct Fields {
	laws:            Vec<Field>,
	phases:          Vec<f32>,
	pub seconds:     f64,
	pub continuous:  bool,
	pub interactive: bool,
	pub pointer:     Option<(Vec2, Vec2)>,
	pub camera:      Option<Camera>,
}

impl Fields {
	pub fn new(scene: &Scene) -> Self {
		let mut fields = Self::default();
		for mut law in scene.fields.iter().copied() {
			match &mut law.kind {
				FieldKind::Orbit { axis, .. } => *axis = axis.normalize(),
				FieldKind::Pointer { strength, .. } => fields.interactive |= *strength != 0.,
				FieldKind::Drift { .. } if fields.phases.is_empty() => {
					fields.phases = scene
						.ids
						.iter()
						.map(|id| {
							let seed = id
								.as_deref()
								.unwrap_or_default()
								.bytes()
								.fold(2166136261u32, |h, b| (h ^ u32::from(b)).wrapping_mul(16777619));
							(seed % 65536) as f32 * (std::f32::consts::TAU / 65536.)
						})
						.collect();
				},
				_ => {},
			}
			fields.laws.push(law);
		}
		fields
	}

	pub fn apply(
		&mut self,
		config: Simulation,
		points: &[Point],
		bodies: &[Body],
		held: Option<usize>,
		push: &mut [Vec3],
	) {
		if self.laws.is_empty() {
			return;
		}
		self.continuous = false;
		self.seconds += 1. / 60.;
		let spacing = config.spacing;
		for field in &self.laws {
			let phase = match field.kind {
				FieldKind::Drift { strength, speed } if strength > 0. && speed > 0. => {
					(self.seconds * f64::from(speed) % std::f64::consts::TAU) as f32
				},
				FieldKind::Drift { .. } => continue,
				FieldKind::Pointer { .. } if self.pointer.is_none() => continue,
				_ => 0.,
			};
			let range = field.target.map_or(0..points.len(), |i| i..i + 1);
			for i in range {
				let body = &bodies[i];
				if !body.active || body.pinned || held == Some(i) {
					continue;
				}
				let p = points[i].position;
				let force = match field.kind {
					FieldKind::Well { center, strength, radius } => {
						let delta = center.position(points) - p;
						well(delta / spacing, delta.length() / radius, strength)
					},
					FieldKind::Pointer { strength, radius } => {
						let (Some((at, size)), Some(camera)) = (self.pointer, &self.camera) else {
							continue;
						};
						let Some((screen, _)) = camera.screen(p, size) else {
							continue;
						};
						let delta = at - screen;
						if delta.length_squared() >= radius * radius {
							continue;
						}
						well(
							(camera.drag_point(p, delta, size) - p) / spacing,
							delta.length() / radius,
							strength,
						)
					},
					FieldKind::Drift { strength, .. } => {
						self.continuous = true;
						let angle = phase + self.phases[i];
						let (s, c) = angle.sin_cos();
						Vec3::new(s, c, (2. * angle).sin()) * (0.003 * strength)
					},
					FieldKind::Orbit { center, axis, radius, speed } => {
						if center == Center::Point(i) {
							continue;
						}
						self.continuous |= speed != 0.;
						let delta = p - center.position(points);
						let planar = delta - axis * delta.dot(axis);
						let radial = planar
							.try_normalize()
							.unwrap_or_else(|| axis.any_orthonormal_vector());
						let tangent = axis.cross(radial);
						let velocity = body.velocity / spacing;
						// A soft radial spring and a tangential velocity servo.
						// Compensate the graph's per-tick drag on the desired speed.
						let rate = speed / 60.;
						let drive = tangent * (rate * radius / spacing);
						let keep = (1. - config.damping).max(0.05);
						let correction = (radial * radius - delta) / spacing;
						(correction * 0.09 + (drive - velocity) * 0.32 + drive * (config.damping / keep)
							- radial * (rate * rate * radius / spacing))
							* body.mass.min(1.)
					},
				};
				push[i] += force;
			}
		}
		self.continuous &= config.damping < 1.;
	}
}

// Fade smoothly to zero at the boundary and cap the pull of a distant well.
fn well(delta: Vec3, fraction: f32, strength: f32) -> Vec3 {
	if fraction >= 1. {
		return Vec3::ZERO;
	}
	delta.clamp_length_max(1.) * (strength * (1. - fraction * fraction).powi(2))
}
