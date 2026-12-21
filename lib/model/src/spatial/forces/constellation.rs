//! The opt-in d3-force-3d solver. Keep its units, ordering and cooling separate
//! from the generic, radius-aware layout. Links already carry their TS
//! strength.
use super::{super::Constellation, *};

impl Forces {
	pub(in super::super) fn constellation(
		&mut self,
		config: &Constellation,
		points: &mut [Point],
		edges: &[Segment],
		bodies: &mut [Body],
		held: Option<usize>,
		alpha: f32,
	) -> f32 {
		reset(&mut self.degree, points.len(), 0.0);
		let mut count = 0;
		let mut center = Vec3::ZERO;
		let mut low = Vec3::MAX;
		let mut high = Vec3::MIN;
		for (p, b) in points.iter().zip(bodies.iter()) {
			if b.active {
				count += 1;
				center += p.position;
				low = low.min(p.position);
				high = high.max(p.position);
			}
		}
		if count == 0 {
			return 0.0;
		}
		center /= count as f32;
		for edge in edges {
			let [a, b] = edge.ends.map(|i| i as usize);
			if a != b && bodies[a].active && bodies[b].active {
				self.degree[a] += 1.0;
				self.degree[b] += 1.0;
			}
		}
		// Sequential velocity-biased corrections, exactly like forceLink.
		// Pinning does not redistribute bias: D3 discards pinned velocities
		// only during integration, after every force has run.
		for (edge, spring) in edges.iter().zip(&config.springs) {
			let [a, b] = edge.ends.map(|i| i as usize);
			if a == b || !bodies[a].active || !bodies[b].active {
				continue;
			}
			let delta =
				points[b].position + bodies[b].velocity - points[a].position - bodies[a].velocity;
			let delta = self.jiggle(delta);
			let length = delta.length();
			let pull = delta * ((length - spring.distance) / length * alpha * spring.strength);
			let bias = self.degree[a] / (self.degree[a] + self.degree[b]);
			bodies[b].velocity -= pull * bias;
			bodies[a].velocity += pull * (1.0 - bias);
		}
		self.charge_tree(points, bodies, &config.charges, low, high);
		for (index, (point, body)) in points.iter().zip(bodies.iter_mut()).enumerate() {
			if !body.active {
				continue;
			}
			self.stack.clear();
			self.stack.push(0);
			while let Some(at) = self.stack.pop() {
				let cell = self.cells[at as usize];
				if cell.weight == 0.0
					|| (cell.child == NONE && cell.first as usize == index && self.next[index] == NONE)
				{
					continue;
				}
				let delta = cell.mass - point.position;
				let squared = delta.length_squared();
				let approximate = 4.0 * cell.half * cell.half < 0.81 * squared;
				if approximate {
					if squared < config.range * config.range {
						let delta = self.jiggle(delta);
						let squared = delta.length_squared();
						body.velocity -= delta * (cell.weight * alpha / squared.max(squared.sqrt()));
					}
				} else if cell.child != NONE {
					self.stack.extend((cell.child..cell.child + 8).rev());
				} else if squared < config.range * config.range {
					// A leaf normally contains identical positions. Sum them in
					// one pass, excluding self, so a coincident cloud is O(n).
					let charge = if points[cell.first as usize].position == point.position {
						cell.weight + config.charges[index]
					} else {
						cell.weight
					};
					if charge > 0.0 {
						let delta = self.jiggle(delta);
						let squared = delta.length_squared();
						body.velocity -= delta * (charge * alpha / squared.max(squared.sqrt()));
					}
				}
			}
		}
		// forceCenter is positional (not a gravity or velocity force), and is
		// applied after links and charge. Fixed nodes retain their world pins.
		let mut peak = 0.0_f32;
		for (index, (point, body)) in points.iter_mut().zip(bodies.iter_mut()).enumerate() {
			if !body.active {
				continue;
			}
			if fixed(body, index, held) {
				body.velocity = Vec3::ZERO;
			} else {
				body.velocity *= 0.6;
				let motion = body.velocity - center;
				let next = point.position + motion;
				if !next.is_finite() || next.abs().max_element() > 1e6 {
					body.velocity = Vec3::ZERO;
					continue;
				}
				point.position = next;
				peak = peak.max(motion.length());
			}
		}
		peak
	}

	fn jiggle(&mut self, mut delta: Vec3) -> Vec3 {
		for axis in 0..3 {
			if delta[axis] == 0.0 {
				self.random = self.random.wrapping_mul(1664525).wrapping_add(1013904223);
				delta[axis] = (self.random as f64 / 4294967296.0 - 0.5) as f32 * 1e-6;
			}
		}
		delta
	}

	fn charge_tree(
		&mut self,
		points: &[Point],
		bodies: &[Body],
		charges: &[f32],
		low: Vec3,
		high: Vec3,
	) {
		self.cells.clear();
		reset(&mut self.next, points.len(), NONE);
		// Match the octree's integer, power-of-two enclosure. Its subdivision
		// determines which cells D3 accepts at theta .9.
		let low = low.floor();
		let mut width = 1.0;
		while (high - low).max_element() >= width {
			width *= 2.0;
		}
		self
			.cells
			.push(Cell::new(low + Vec3::splat(width * 0.5), width * 0.5));
		for (index, (point, body)) in points.iter().zip(bodies).enumerate() {
			if body.active {
				self.insert(index as u32, point.position, points);
			}
		}
		for index in (0..self.cells.len()).rev() {
			let cell = self.cells[index];
			let mut sum = Vec3::ZERO;
			let mut weight = 0.0;
			if cell.child == NONE {
				let mut next = cell.first;
				while next != NONE {
					let charge = -charges[next as usize];
					sum += points[next as usize].position * charge;
					weight += charge;
					next = self.next[next as usize];
				}
			} else {
				for child in &self.cells[cell.child as usize..cell.child as usize + 8] {
					sum += child.mass * child.weight;
					weight += child.weight;
				}
			}
			self.cells[index].mass = if cell.child == NONE && cell.first != NONE {
				points[cell.first as usize].position
			} else if weight > 0.0 {
				sum / weight
			} else {
				cell.center
			};
			// d3-force-3d scales every internal octree sum by sqrt(4/8).
			self.cells[index].weight = weight
				* if cell.child == NONE {
					1.0
				} else {
					std::f32::consts::FRAC_1_SQRT_2
				};
		}
	}
}

#[cfg(test)]
mod tests {
	use stencil_color::Rgba8;

	use super::{
		super::super::{Material, Spring},
		*,
	};

	fn point(position: Vec3) -> Point {
		Point {
			position,
			radius: 50.0,
			color: Rgba8::new(255, 255, 255, 255),
			material: Material::Solid,
		}
	}
	fn body() -> Body {
		Body { active: true, ..Default::default() }
	}
	fn config(charges: Vec<f32>, springs: Vec<Spring>) -> Constellation {
		Constellation { charges, springs, range: 1000.0, stars: 0 }
	}
	fn edge(a: u32, b: u32) -> Segment {
		Segment { ends: [a, b], color: Rgba8::new(255, 255, 255, 255) }
	}
	fn near(actual: Vec3, expected: Vec3) {
		assert!((actual - expected).length() < 1e-4, "{actual:?} != {expected:?}");
	}

	#[test]
	fn d3_pair_charge_and_center_use_world_units_not_radii_or_mass() {
		let mut points = [point(Vec3::new(10.0, 20.0, 30.0)), point(Vec3::new(12.0, 22.0, 32.0))];
		let mut bodies = [body(), Body { mass: 900.0, ..body() }];
		Forces::new(2).constellation(
			&config(vec![-12.0, -24.0], vec![]),
			&mut points,
			&[],
			&mut bodies,
			None,
			0.5,
		);
		// Direct D3 equations: dv = delta * strength * alpha / |delta|²,
		// then center at (11,21,31), velocity retention .6.
		near(points[0].position, Vec3::splat(-2.2));
		near(points[1].position, Vec3::splat(1.6));
	}

	#[test]
	fn links_use_predicted_velocity_and_do_not_redivide_supplied_strength() {
		let mut points = [point(Vec3::splat(-10.0)), point(Vec3::splat(10.0))];
		let mut bodies = [Body { velocity: Vec3::splat(2.0), ..body() }, body()];
		let spring = Spring { distance: 6.0_f32 * 3.0_f32.sqrt(), strength: 0.4 };
		Forces::new(2).constellation(
			&config(vec![0.0; 2], vec![spring]),
			&mut points,
			&[edge(0, 1)],
			&mut bodies,
			None,
			0.5,
		);
		near(bodies[0].velocity, Vec3::splat(1.92));
		near(bodies[1].velocity, Vec3::splat(-0.72));
	}

	#[test]
	fn degree_bias_includes_zero_strength_tethers_and_holds_do_not_reallocate_pull() {
		let mut points = [point(Vec3::splat(-10.0)), point(Vec3::splat(10.0)), point(Vec3::ZERO)];
		let mut bodies = [body(); 3];
		let springs =
			vec![Spring { distance: 0.0, strength: 0.5 }, Spring { distance: 0.0, strength: 0.0 }];
		Forces::new(3).constellation(
			&config(vec![0.0; 3], springs),
			&mut points,
			&[edge(0, 1), edge(0, 2)],
			&mut bodies,
			Some(0),
			1.0,
		);
		near(points[0].position, Vec3::splat(-10.0));
		near(bodies[1].velocity, Vec3::splat(-4.0));
		near(bodies[0].velocity, Vec3::ZERO);
	}

	#[test]
	fn range_excludes_charge_at_boundary_and_zero_charge_has_no_collision() {
		let mut points = [point(Vec3::new(-1.0, 0.0, 0.0)), point(Vec3::new(1.0, 0.0, 0.0))];
		let before = points;
		let mut bodies = [body(); 2];
		let mut config = config(vec![-30.0; 2], vec![]);
		config.range = 2.0;
		Forces::new(2).constellation(&config, &mut points, &[], &mut bodies, None, 1.0);
		near(points[0].position, before[0].position);
		near(points[1].position, before[1].position);
		config.charges.fill(0.0);
		config.range = 1000.0;
		Forces::new(2).constellation(&config, &mut points, &[], &mut bodies, None, 1.0);
		near(points[0].position, before[0].position);
	}

	#[test]
	fn coincident_stars_separate_deterministically_and_inactive_stars_are_ignored() {
		let run = || {
			let mut points = [point(Vec3::ZERO), point(Vec3::ZERO), point(Vec3::splat(100.0))];
			let mut bodies = [body(), body(), Body::default()];
			Forces::new(3).constellation(
				&config(vec![-20.0; 3], vec![]),
				&mut points,
				&[],
				&mut bodies,
				None,
				1.0,
			);
			assert!(points.iter().all(|p| p.position.is_finite()));
			assert!((points[0].position - points[1].position).length() > 1.0);
			near(points[2].position, Vec3::splat(100.0));
			points.map(|p| p.position)
		};
		assert_eq!(run(), run());
	}
}
