//! A deterministic force layout for the named points of a scene. Each tick
//! accumulates springs, repulsion, collisions, gravity and cluster pulls, then
//! moves every free body one damped, bounded step. Forces are measured in
//! units of the configured spacing so one tuning holds at any scale.

use std::f32::consts::TAU;

use stencil_math::Vec3;

use super::{Point, Segment, Simulation};

mod constellation;

/// Barnes-Hut opening ratio: a cell acts as one mass once its size is below
/// this fraction of the gap between it and the body.
const THETA: f32 = 1.0;
/// Squared distance, in spacing units, added to repulsion so close pairs stay
/// finite.
const SOFTENING: f32 = 0.01;
/// Distance, in spacing units, below which two bodies count as coincident and
/// separate along a direction derived from their indices.
const COINCIDENT: f32 = 1e-4;
/// Fraction of a radius overlap resolved per tick.
const COLLISION: f32 = 0.7;
/// Deepest octree level; bodies closer than this resolves share a leaf.
const DEPTH: u8 = 24;
const NONE: u32 = u32::MAX;

/// Motion state of one point, aligned with the scene's points.
#[derive(Clone, Copy)]
pub(super) struct Body {
	/// Inertial mass and weight in repulsive interactions.
	pub mass:     f32,
	/// World units per tick.
	pub velocity: Vec3,
	/// Held in place; still pushes and pulls the others.
	pub pinned:   bool,
	/// Dense cluster index, below the number of points.
	pub cluster:  Option<usize>,
	/// Named and simulated. Inactive points neither move nor exert force.
	pub active:   bool,
}

impl Default for Body {
	fn default() -> Self {
		Self { mass: 1., velocity: Vec3::ZERO, pinned: false, cluster: None, active: false }
	}
}

/// An octree cell. Children are eight consecutive cells; a leaf chains its
/// bodies through `Forces::next`.
#[derive(Clone, Copy)]
struct Cell {
	center: Vec3,
	half:   f32,
	/// Center of mass of the bodies below.
	mass:   Vec3,
	count:  f32,
	weight: f32,
	/// Largest radius below.
	reach:  f32,
	child:  u32,
	first:  u32,
}

impl Cell {
	const fn new(center: Vec3, half: f32) -> Self {
		Self {
			center,
			half,
			mass: Vec3::ZERO,
			count: 0.0,
			weight: 0.,
			reach: 0.0,
			child: NONE,
			first: NONE,
		}
	}
}

/// Scratch for the solver, sized once and reused every tick.
pub(super) struct Forces {
	pub fields:        super::fields::Fields,
	/// Velocity change per body this tick, in spacing units.
	push:              Vec<Vec3>,
	degree:            Vec<f32>,
	/// Per cluster: summed positions, then their mean.
	centers:           Vec<Vec3>,
	members:           Vec<f32>,
	cells:             Vec<Cell>,
	/// Next body in the same leaf.
	next:              Vec<u32>,
	stack:             Vec<u32>,
	/// D3's deterministic LCG, used only for constellation jiggle.
	pub(super) random: u32,
}

impl Forces {
	pub(super) fn new(count: usize) -> Self {
		Self {
			fields:  Default::default(),
			push:    Vec::with_capacity(count),
			degree:  Vec::with_capacity(count),
			centers: Vec::with_capacity(count),
			members: Vec::with_capacity(count),
			cells:   Vec::with_capacity(count * 2 + 1),
			next:    Vec::with_capacity(count),
			stack:   Vec::with_capacity(8 * usize::from(DEPTH) + 1),
			random:  1,
		}
	}

	/// Advances every free active body one step and returns the largest
	/// distance moved, in units of spacing. Pinned bodies and the held body
	/// keep their place with zero velocity but still act on the others.
	pub(super) fn tick(
		&mut self,
		config: Simulation,
		points: &mut [Point],
		edges: &[Segment],
		bodies: &mut [Body],
		held: Option<usize>,
	) -> f32 {
		debug_assert_eq!(points.len(), bodies.len());
		let count = points.len();
		let spacing = config.spacing;
		reset(&mut self.push, count, Vec3::ZERO);
		reset(&mut self.degree, count, 0.0);
		reset(&mut self.centers, count, Vec3::ZERO);
		reset(&mut self.members, count, 0.0);

		let mut active = false;
		let mut reach = 0.0_f32;
		let mut low = Vec3::MAX;
		let mut high = Vec3::MIN;
		for (point, body) in points.iter().zip(bodies.iter()) {
			if !body.active {
				continue;
			}
			active = true;
			reach = reach.max(point.radius);
			low = low.min(point.position);
			high = high.max(point.position);
			if let Some(cluster) = body.cluster {
				self.centers[cluster] += point.position;
				self.members[cluster] += 1.0;
			}
		}
		if !active {
			return 0.0;
		}
		for (sum, members) in self.centers.iter_mut().zip(&self.members) {
			if *members > 0.0 {
				*sum /= *members;
			}
		}

		self.springs(config.attraction, spacing, points, edges, bodies, held);
		self.build(points, bodies, low, high);
		self.repel(config.repulsion, spacing, points, bodies, held);
		self
			.fields
			.apply(config, points, bodies, held, &mut self.push);

		let keep = 1.0 - config.damping;
		let limit = 1.0 + 2.0 * reach / spacing;
		let mut peak = 0.0_f32;
		for (index, (point, body)) in points.iter_mut().zip(bodies.iter_mut()).enumerate() {
			if !body.active {
				continue;
			}
			if fixed(body, index, held) {
				body.velocity = Vec3::ZERO;
				continue;
			}
			let position = point.position;
			let mut pull = self.push[index] - position * (config.gravity / spacing);
			if let Some(cluster) = body.cluster {
				pull += (self.centers[cluster] - position) * (config.clustering / spacing);
			}
			let velocity =
				((body.velocity / spacing + pull / body.mass) * keep).clamp_length_max(limit);
			point.position =
				(position + velocity * spacing).clamp(Vec3::splat(-1e6), Vec3::splat(1e6));
			body.velocity = point.position - position;
			peak = peak.max(body.velocity.length() / spacing);
		}
		peak
	}

	/// Pulls linked active bodies toward spacing plus both radii apart. As in
	/// d3, each spring is weakened by the smaller degree and its correction is
	/// shared so the better connected end moves less.
	fn springs(
		&mut self,
		attraction: f32,
		spacing: f32,
		points: &[Point],
		edges: &[Segment],
		bodies: &[Body],
		held: Option<usize>,
	) {
		if attraction == 0.0 {
			return;
		}
		let linked = |edge: &Segment| {
			let [a, b] = edge.ends.map(|end| end as usize);
			(a != b && bodies[a].active && bodies[b].active).then_some((a, b))
		};
		for (a, b) in edges.iter().filter_map(linked) {
			self.degree[a] += 1.0;
			self.degree[b] += 1.0;
		}
		for (a, b) in edges.iter().filter_map(linked) {
			let (from, to) = (&points[a], &points[b]);
			let (direction, distance) = separation(from.position, to.position, a, b, spacing);
			let rest = 1.0 + (from.radius + to.radius) / spacing;
			let (da, db) = (self.degree[a], self.degree[b]);
			let pull = attraction * (distance - rest) / da.min(db);
			let share = match (fixed(&bodies[a], a, held), fixed(&bodies[b], b, held)) {
				(_, true) => 0.0,
				(true, false) => 1.0,
				(false, false) => da / (da + db),
			};
			self.push[b] -= direction * (pull * share);
			self.push[a] += direction * (pull * (1.0 - share));
		}
	}

	/// Builds the octree over active bodies in index order, then sums mass,
	/// center of mass and largest radius bottom up.
	fn build(&mut self, points: &[Point], bodies: &[Body], low: Vec3, high: Vec3) {
		self.cells.clear();
		reset(&mut self.next, points.len(), NONE);
		let half = ((high - low).max_element() * 0.5).max(f32::EPSILON);
		self.cells.push(Cell::new((low + high) * 0.5, half));
		for (index, (point, body)) in points.iter().zip(bodies).enumerate() {
			if body.active {
				self.insert(index as u32, point.position, points);
			}
		}
		for index in (0..self.cells.len()).rev() {
			let cell = self.cells[index];
			let (mut sum, mut count, mut reach) = (Vec3::ZERO, 0.0, 0.0_f32);
			let mut weight = 0.;
			if cell.child == NONE {
				let mut body = cell.first;
				while body != NONE {
					let point = &points[body as usize];
					let mass = bodies[body as usize].mass;
					sum += point.position * mass;
					weight += mass;
					count += 1.0;
					reach = reach.max(point.radius);
					body = self.next[body as usize];
				}
			} else {
				for child in &self.cells[cell.child as usize..cell.child as usize + 8] {
					sum += child.mass * child.weight;
					weight += child.weight;
					count += child.count;
					reach = reach.max(child.reach);
				}
			}
			let cell = &mut self.cells[index];
			cell.mass = if count > 0.0 {
				sum / weight
			} else {
				cell.center
			};
			cell.count = count;
			cell.weight = weight;
			cell.reach = reach;
		}
	}

	fn insert(&mut self, body: u32, position: Vec3, points: &[Point]) {
		let mut index = 0;
		let mut depth = 0;
		loop {
			let cell = self.cells[index];
			if cell.child != NONE {
				index = cell.child as usize + octant(cell.center, position);
				depth += 1;
				continue;
			}
			if cell.first == NONE || depth == DEPTH || points[cell.first as usize].position == position
			{
				self.next[body as usize] = cell.first;
				self.cells[index].first = body;
				return;
			}
			// A leaf holds one body or a chain of coincident ones, so the whole
			// chain moves into one child.
			let child = self.cells.len();
			let quarter = cell.half * 0.5;
			for corner in 0..8 {
				let offset = Vec3::new(
					if corner & 1 == 0 { -quarter } else { quarter },
					if corner & 2 == 0 { -quarter } else { quarter },
					if corner & 4 == 0 { -quarter } else { quarter },
				);
				self.cells.push(Cell::new(cell.center + offset, quarter));
			}
			let into = child + octant(cell.center, points[cell.first as usize].position);
			self.cells[into].first = cell.first;
			self.cells[index].first = NONE;
			self.cells[index].child = child as u32;
		}
	}

	/// Inverse-square repulsion through the octree, exact within leaves, plus
	/// radius collisions and coincident separation for nearby pairs. Each body
	/// only writes its own push, so the result does not depend on pair order.
	fn repel(
		&mut self,
		repulsion: f32,
		spacing: f32,
		points: &[Point],
		bodies: &[Body],
		held: Option<usize>,
	) {
		for (index, (point, body)) in points.iter().zip(bodies).enumerate() {
			if !body.active || fixed(body, index, held) {
				continue;
			}
			let position = point.position;
			let mut push = Vec3::ZERO;
			self.stack.clear();
			self.stack.push(0);
			while let Some(at) = self.stack.pop() {
				let cell = self.cells[at as usize];
				if cell.count == 0.0 {
					continue;
				}
				let outside = ((position - cell.center).abs() - Vec3::splat(cell.half)).max(Vec3::ZERO);
				let gap = outside.length_squared() / (spacing * spacing);
				let size = 2.0 * cell.half / spacing;
				let touch = (point.radius + cell.reach) / spacing;
				if gap * THETA * THETA > size * size && gap > touch * touch && cell.mass != position {
					// The body lies outside the box, so the center of mass is not
					// on top of it.
					let delta = (cell.mass - position) / spacing;
					let squared = delta.length_squared();
					push -= delta * (repulsion * cell.weight / ((squared + SOFTENING) * squared.sqrt()));
					continue;
				}
				if cell.child != NONE {
					self.stack.extend((cell.child..cell.child + 8).rev());
					continue;
				}
				// Thousands of points can arrive at the same seed. Treat a dense
				// unresolved leaf as one mass, not a quadratic list of identical
				// pairs.
				if cell.count > 32.0 {
					let (direction, distance) =
						separation(position, cell.mass, index, cell.first as usize, spacing);
					let contact = touch.max(COINCIDENT);
					let force = repulsion * cell.weight / (distance * distance + SOFTENING)
						+ COLLISION * (contact - distance).max(0.0) * 0.5 * cell.count;
					push -= direction * force;
					continue;
				}
				let mut other = cell.first;
				while other != NONE {
					let near = other as usize;
					if near != index {
						let them = &points[near];
						let (direction, distance) =
							separation(position, them.position, index, near, spacing);
						let mut force = repulsion * bodies[near].mass / (distance * distance + SOFTENING);
						let contact = ((point.radius + them.radius) / spacing).max(COINCIDENT);
						if distance < contact {
							let share = if fixed(&bodies[near], near, held) {
								1.0
							} else {
								0.5
							};
							force += COLLISION * (contact - distance) * share;
						}
						push -= direction * force;
					}
					other = self.next[near];
				}
			}
			self.push[index] += push;
		}
	}
}

fn reset<T: Copy>(buffer: &mut Vec<T>, count: usize, value: T) {
	buffer.clear();
	buffer.resize(count, value);
}

fn fixed(body: &Body, index: usize, held: Option<usize>) -> bool {
	body.pinned || held == Some(index)
}

fn octant(center: Vec3, position: Vec3) -> usize {
	usize::from(position.x >= center.x)
		| usize::from(position.y >= center.y) << 1
		| usize::from(position.z >= center.z) << 2
}

/// Unit direction from `a` to `b` and their distance in spacing units.
/// Coincident pairs take a direction derived from both indices, opposite for
/// each side, so they part the same way every run.
fn separation(from: Vec3, to: Vec3, a: usize, b: usize, spacing: f32) -> (Vec3, f32) {
	let delta = (to - from) / spacing;
	let distance = delta.length();
	if distance > COINCIDENT {
		(delta / distance, distance)
	} else {
		(scatter(a, b), distance)
	}
}

/// A unit vector spread over the sphere by a hash of the unordered pair,
/// negated when the pair is given in descending order.
fn scatter(a: usize, b: usize) -> Vec3 {
	let (low, high, sign) = if a < b { (a, b, 1.0) } else { (b, a, -1.0) };
	let mut hash = ((low as u64) << 32 | high as u64).wrapping_add(0x9e37_79b9_7f4a_7c15);
	hash = (hash ^ (hash >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
	hash = (hash ^ (hash >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
	hash ^= hash >> 31;
	let unit = 1.0 / (1u32 << 24) as f32;
	let z = (hash >> 40) as f32 * unit * 2.0 - 1.0;
	let (sin, cos) = ((hash & 0xff_ffff) as f32 * unit * TAU).sin_cos();
	let ring = (1.0 - z * z).max(0.0).sqrt();
	Vec3::new(ring * cos, ring * sin, z) * sign
}

#[cfg(test)]
mod tests {
	use stencil_color::Rgba8;

	use super::{super::Material, *};

	fn config() -> Simulation {
		Simulation {
			gravity:    0.004,
			attraction: 0.06,
			repulsion:  0.035,
			damping:    0.18,
			spacing:    1.0,
			clustering: 0.018,
		}
	}

	fn point(position: Vec3, radius: f32) -> Point {
		Point { position, radius, color: Rgba8::new(200, 200, 200, 255), material: Material::Solid }
	}

	fn active() -> Body {
		Body { active: true, ..Body::default() }
	}

	fn edge(a: u32, b: u32) -> Segment {
		Segment { ends: [a, b], color: Rgba8::new(200, 200, 200, 255) }
	}

	fn run(
		config: Simulation,
		points: &mut [Point],
		edges: &[Segment],
		bodies: &mut [Body],
		held: Option<usize>,
		ticks: usize,
	) -> f32 {
		let mut forces = Forces::new(points.len());
		(0..ticks)
			.map(|_| forces.tick(config, points, edges, bodies, held))
			.last()
			.unwrap_or(0.0)
	}

	#[test]
	fn a_heavier_source_pushes_harder_near_and_far() {
		for distance in [2., 20.] {
			let pushed = |mass| {
				let mut points = [point(Vec3::ZERO, 0.01), point(Vec3::X * distance, 0.01)];
				let mut bodies = [active(), Body { mass, pinned: true, ..active() }];
				run(config(), &mut points, &[], &mut bodies, None, 1);
				points[0].position.x
			};
			let unit = pushed(1.);
			assert!(unit < 0.);
			assert!((pushed(3.) / unit - 3.).abs() < 1e-4);
		}
	}

	/// Deterministic uniform values in 0..1.
	struct Noise(u64);

	impl Noise {
		fn next(&mut self) -> f32 {
			self.0 = self
				.0
				.wrapping_mul(6_364_136_223_846_793_005)
				.wrapping_add(1_442_695_040_888_963_407);
			(self.0 >> 40) as f32 / (1u32 << 24) as f32
		}

		fn vec(&mut self, size: f32) -> Vec3 {
			Vec3::new(self.next(), self.next(), self.next()) * size
		}
	}

	#[test]
	fn a_spring_rests_at_spacing_plus_both_radii() {
		let config = Simulation {
			attraction: 0.5,
			repulsion: 0.0,
			gravity: 0.0,
			damping: 0.3,
			spacing: 2.0,
			..config()
		};
		let mut points = [point(Vec3::ZERO, 0.1), point(Vec3::new(7.0, 3.0, -1.0), 0.1)];
		let mut bodies = [active(); 2];
		let peak = run(config, &mut points, &[edge(0, 1)], &mut bodies, None, 400);
		let distance = points[0].position.distance(points[1].position);
		assert!((distance - 2.2).abs() < 1e-3, "rest {distance}");
		assert!(peak < 1e-4, "still moving {peak}");
	}

	#[test]
	fn coincident_points_part_the_same_way_every_run() {
		let seed = Vec3::new(1.0, 2.0, 3.0);
		let layout = || {
			let mut points = [point(seed, 0.05); 6];
			let mut bodies = [active(); 6];
			run(config(), &mut points, &[], &mut bodies, None, 300);
			points
		};
		let first = layout();
		assert_eq!(first, layout());
		for (a, one) in first.iter().enumerate() {
			assert!(one.position.is_finite());
			for two in &first[a + 1..] {
				assert!(one.position.distance(two.position) > 0.3, "{one:?} {two:?}");
			}
		}
	}

	#[test]
	fn coincident_points_without_repulsion_or_radius_still_separate() {
		let config = Simulation { repulsion: 0.0, gravity: 0.0, ..config() };
		let mut points = [point(Vec3::ONE, 0.0); 3];
		let mut bodies = [active(); 3];
		run(config, &mut points, &[], &mut bodies, None, 20);
		assert_ne!(points[0].position, points[1].position);
		assert_ne!(points[1].position, points[2].position);
		assert_ne!(points[0].position, points[2].position);
	}

	#[test]
	fn overlapping_radii_push_apart_until_they_touch() {
		let config =
			Simulation { repulsion: 0.0, attraction: 0.0, gravity: 0.0, damping: 0.75, ..config() };
		let mut points = [point(Vec3::ZERO, 1.0), point(Vec3::new(0.5, 0.0, 0.0), 1.0)];
		let mut bodies = [active(); 2];
		run(config, &mut points, &[], &mut bodies, None, 200);
		let distance = points[0].position.distance(points[1].position);
		assert!((1.99..2.05).contains(&distance), "gap {distance}");
		assert!(
			(points[0].position + points[1].position).abs_diff_eq(Vec3::new(0.5, 0.0, 0.0), 1e-4)
		);
	}

	#[test]
	fn pinned_and_held_bodies_stay_but_still_act() {
		let anchor = Vec3::ZERO;
		let grip = Vec3::new(0.0, 5.0, 0.0);
		let mut points = [point(anchor, 0.1), point(grip, 0.1), point(Vec3::new(9.0, 0.0, 0.0), 0.1)];
		let mut bodies = [Body { pinned: true, ..active() }, active(), active()];
		run(config(), &mut points, &[edge(0, 2), edge(1, 2)], &mut bodies, Some(1), 200);
		assert_eq!(points[0].position, anchor);
		assert_eq!(points[1].position, grip);
		assert_eq!(bodies[0].velocity, Vec3::ZERO);
		assert_eq!(bodies[1].velocity, Vec3::ZERO);
		assert!(points[2].position.distance(anchor) < 3.0);
		assert!(points[2].position.distance(grip) < 3.0);
	}

	#[test]
	fn inactive_points_are_static_and_their_links_exert_nothing() {
		let named = [point(Vec3::ZERO, 0.1), point(Vec3::new(3.0, 1.0, 0.0), 0.1)];
		let mut alone = named;
		let mut bodies = [active(); 2];
		run(config(), &mut alone, &[edge(0, 1)], &mut bodies, None, 50);

		let decoration = point(Vec3::new(1.5, 0.5, 0.0), 2.0);
		let mut mixed = [named[0], decoration, named[1]];
		let mut bodies = [active(), Body::default(), active()];
		run(config(), &mut mixed, &[edge(0, 2), edge(0, 1), edge(1, 2)], &mut bodies, None, 50);
		assert_eq!(mixed[1], decoration);
		assert_eq!([mixed[0], mixed[2]], alone);
	}

	#[test]
	fn clusters_gather_their_members() {
		let within = |clustering| {
			let mut noise = Noise(3);
			let mut points: Vec<_> = (0..12).map(|_| point(noise.vec(6.0), 0.05)).collect();
			let mut bodies: Vec<_> = (0..12)
				.map(|index| Body { cluster: Some(index % 3), ..active() })
				.collect();
			run(Simulation { clustering, ..config() }, &mut points, &[], &mut bodies, None, 400);
			let mut sum = 0.0;
			for a in 0..12 {
				for b in (a + 3..12).step_by(3) {
					sum += points[a].position.distance(points[b].position);
				}
			}
			sum
		};
		let (gathered, loose) = (within(0.1), within(0.0));
		assert!(gathered < loose * 0.7, "gathered {gathered} loose {loose}");
	}

	#[test]
	fn the_octree_matches_exact_repulsion() {
		let config = Simulation {
			repulsion:  0.001,
			attraction: 0.0,
			gravity:    0.0,
			clustering: 0.0,
			damping:    0.0,
			spacing:    0.5,
		};
		let mut noise = Noise(7);
		let mut points: Vec<_> = (0..600).map(|_| point(noise.vec(12.0), 0.0)).collect();
		let start: Vec<_> = points.iter().map(|point| point.position).collect();
		let mut bodies = vec![active(); points.len()];
		run(config, &mut points, &[], &mut bodies, None, 1);
		let (mut error, mut total) = (0.0, 0.0);
		for (index, (from, body)) in start.iter().zip(&bodies).enumerate() {
			let mut exact = Vec3::ZERO;
			for (other, to) in start.iter().enumerate() {
				if other != index {
					let delta = (*to - *from) / config.spacing;
					let squared = delta.length_squared();
					exact -= delta / squared.sqrt() * (config.repulsion / (squared + SOFTENING));
				}
			}
			error += (body.velocity / config.spacing - exact).length();
			total += exact.length();
		}
		assert!(error / total < 0.03, "relative error {}", error / total);
	}

	#[test]
	fn a_large_graph_stays_finite_and_bounded() {
		let mut noise = Noise(11);
		let count = 8192;
		let mut points: Vec<_> = (0..count).map(|_| point(noise.vec(40.0), 0.1)).collect();
		// A clump of coincident seeds, as new nodes often arrive.
		for point in &mut points[..64] {
			point.position = Vec3::splat(20.0);
		}
		let edges: Vec<_> = (0..count * 4)
			.map(|_| {
				edge(
					(noise.next() * count as f32) as u32 % count as u32,
					(noise.next() * count as f32) as u32 % count as u32,
				)
			})
			.collect();
		let mut bodies: Vec<_> = (0..count)
			.map(|index| Body { cluster: Some(index % 16), pinned: index % 512 == 0, ..active() })
			.collect();
		let mut forces = Forces::new(count);
		let limit = 1.0 + 2.0 * 0.1;
		for _ in 0..3 {
			let peak = forces.tick(config(), &mut points, &edges, &mut bodies, Some(1));
			assert!(peak.is_finite() && peak > 0.0 && peak <= limit + 1e-5, "peak {peak}");
		}
		assert!(points.iter().all(|point| point.position.is_finite()));
		// The pin and the point under the pointer must not be separated.
		assert_eq!(points[0].position, Vec3::splat(20.0));
		assert_eq!(points[1].position, points[0].position);
		for (i, free) in points[2..64].iter().enumerate() {
			assert!(points[..i + 2].iter().all(|p| p.position != free.position));
		}
	}
}
