//! Spatial scene geometry: each solid [`Point`](super::Point) a lit, smoothly
//! shaded sphere, each star point a glowing sprite and each
//! [`Segment`](super::Segment) a line between its two points' centers, one
//! [`Model`] drawn in up to three parts.

use std::{
	collections::HashMap,
	sync::{Arc, LazyLock},
};

use stencil_color::Rgba;
use stencil_math::{Vec2, Vec3};

use crate::{Model, ModelAlpha, ModelMaterial, ModelPart, ModelVertex, Topology};

/// Sphere vertices a scene spends before its spheres drop to a coarser
/// tessellation: 64 MiB of [`ModelVertex`] at the cap.
const SPHERE_VERTEX_BUDGET: usize = 1 << 20;

/// A unit icosphere: its vertices are their own normals.
struct Sphere {
	normals: Vec<Vec3>,
	/// Counterclockwise seen from outside.
	indices: Vec<u32>,
}

/// Icospheres subdivided twice, once and not at all: 162, 42 and 12
/// vertices, finest first.
static SPHERES: LazyLock<[Sphere; 3]> = LazyLock::new(|| {
	let coarse = icosahedron();
	let medium = subdivide(&coarse);
	[subdivide(&medium), medium, coarse]
});

/// The finest sphere `points` spheres fit [`SPHERE_VERTEX_BUDGET`] with.
fn sphere_for(points: usize, dynamic: bool) -> &'static Sphere {
	// Bound the amount of solid geometry streamed per simulation frame.
	let budget = if dynamic {
		1 << 17
	} else {
		SPHERE_VERTEX_BUDGET
	};
	let spheres = &*SPHERES;
	spheres
		.iter()
		.find(|s| points.saturating_mul(s.normals.len()) <= budget)
		.unwrap_or(&spheres[2])
}

/// The unit icosahedron.
fn icosahedron() -> Sphere {
	let t = f32::midpoint(1.0, 5.0_f32.sqrt());
	let normals = [
		[-1.0, t, 0.0],
		[1.0, t, 0.0],
		[-1.0, -t, 0.0],
		[1.0, -t, 0.0],
		[0.0, -1.0, t],
		[0.0, 1.0, t],
		[0.0, -1.0, -t],
		[0.0, 1.0, -t],
		[t, 0.0, -1.0],
		[t, 0.0, 1.0],
		[-t, 0.0, -1.0],
		[-t, 0.0, 1.0],
	]
	.map(|[x, y, z]| Vec3::new(x, y, z).normalize());
	let indices = [
		0, 11, 5, 0, 5, 1, 0, 1, 7, 0, 7, 10, 0, 10, 11, 1, 5, 9, 5, 11, 4, 11, 10, 2, 10, 7, 6, 7,
		1, 8, 3, 9, 4, 3, 4, 2, 3, 2, 6, 3, 6, 8, 3, 8, 9, 4, 9, 5, 2, 4, 11, 6, 2, 10, 8, 6, 7, 9,
		8, 1,
	];
	Sphere { normals: normals.to_vec(), indices: indices.to_vec() }
}

/// `coarse` with each triangle split in four at its edges' midpoints, pushed
/// out onto the unit sphere.
fn subdivide(coarse: &Sphere) -> Sphere {
	let mut normals = coarse.normals.clone();
	let mut indices = Vec::with_capacity(coarse.indices.len() * 4);
	let mut midpoints = HashMap::with_capacity(coarse.indices.len() / 2);
	let mut midpoint = |a: u32, b: u32| {
		*midpoints.entry((a.min(b), a.max(b))).or_insert_with(|| {
			normals.push((normals[a as usize] + normals[b as usize]).normalize());
			(normals.len() - 1) as u32
		})
	};
	for &[a, b, c] in coarse.indices.as_chunks::<3>().0 {
		let (ab, bc, ca) = (midpoint(a, b), midpoint(b, c), midpoint(c, a));
		indices.extend([a, ab, ca, ab, b, bc, ca, bc, c, ab, bc, ca]);
	}
	Sphere { normals, indices }
}

/// The model of `points` and `segments` in world units: solid points as
/// spheres (part 0), segments as lines (part 1), star points as glowing
/// sprites (part 2), so lines draw before the stars blending over them. The
/// caller has checked every position and radius is finite, every segment end
/// names a point, and the counts fit `u32` indices.
///
/// Spheres shade Blinn-Phong with a soft white highlight under the
/// default [`ModelLighting::Studio`](crate::ModelLighting::Studio), one-sided
/// and opaque (a point's alpha is ignored). Lines are unlit, 1 device px,
/// their color as given; alpha below 255 blends them over the spheres. A
/// star is one vertex at its center, its color and alpha as given, carrying
/// its world radius and glow in `uv` and its core and falloff in `uv1`.
pub(super) fn build(
	points: &[super::Point],
	segments: &[super::Segment],
	atmosphere: &[super::Cloud],
	dynamic: bool,
	sky: Option<usize>,
) -> Arc<Model> {
	let stars = points
		.iter()
		.filter(|p| matches!(p.material, super::Material::Star { .. }))
		.count();
	let solids = points.len() - stars;
	let sphere = (solids != 0).then(|| sphere_for(solids, dynamic));
	let unlit = segments.len() * 2 + stars + atmosphere.len() + sky.unwrap_or_default();
	let mut vertices = Vec::with_capacity(sphere.map_or(0, |s| solids * s.normals.len()) + unlit);
	let mut indices = Vec::with_capacity(sphere.map_or(0, |s| solids * s.indices.len()) + unlit);
	if let Some(sphere) = sphere {
		for point in points {
			if !matches!(point.material, super::Material::Solid) {
				continue;
			}
			let first = vertices.len() as u32;
			vertices.extend(sphere.normals.iter().map(|&normal| ModelVertex {
				position: point.position + normal * point.radius,
				normal,
				color: point.color,
				..ModelVertex::default()
			}));
			indices.extend(sphere.indices.iter().map(|&i| first + i));
		}
	}
	let spheres = indices.len() as u32;
	for segment in segments {
		let first = vertices.len() as u32;
		indices.extend([first, first + 1]);
		vertices.extend(segment.ends.map(|end| ModelVertex {
			position: points[end as usize].position,
			color: segment.color,
			..ModelVertex::default()
		}));
	}
	let lines = indices.len() as u32;
	for point in points {
		let super::Material::Star { glow, core, falloff } = point.material else {
			continue;
		};
		indices.push(vertices.len() as u32);
		vertices.push(ModelVertex {
			position: point.position,
			color: point.color,
			uv: Vec2::new(point.radius, glow),
			uv1: Vec2::new(core, falloff),
			..ModelVertex::default()
		});
	}
	// Clouds share the additive instance batch but have no star core. Cap
	// their combined worst-case fill on dense or deeply zoomed scenes.
	let limit = (16_777_216. / atmosphere.len().max(1) as f32)
		.sqrt()
		.min(640.);
	for cloud in atmosphere {
		indices.push(vertices.len() as u32);
		vertices.push(ModelVertex {
			position: points[cloud.point].position,
			color: cloud.color,
			uv: Vec2::new(cloud.radius, cloud.density),
			uv1: Vec2::new(-limit, cloud.falloff),
			..ModelVertex::default()
		});
	}
	// A deterministic shell keeps the same landmarks across filtering and
	// refreshes.
	if let Some(count) = sky {
		let mut seed = 47u32;
		let mut random = || {
			seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
			(seed >> 8) as f32 / 16777216.0
		};
		for _ in 0..count {
			let z = random() * 2.0 - 1.0;
			let (sin, cos) = (random() * std::f32::consts::TAU).sin_cos();
			let radius = (1.0 - z * z).sqrt();
			indices.push(vertices.len() as u32);
			vertices.push(ModelVertex {
				position: Vec3::new(cos * radius, sin * radius, z),
				color: stencil_color::Rgba8::new(
					214,
					226,
					240,
					(30.0 + 140.0 * random().powi(3)) as u8,
				),
				uv: Vec2::new(-1.0, 0.0),
				..ModelVertex::default()
			});
		}
	}
	let sprites = indices.len() as u32;
	let parts = vec![
		ModelPart { topology: Topology::Triangles, range: 0..spheres, material: 0 },
		ModelPart {
			topology: if sky.is_some() {
				Topology::Beams
			} else {
				Topology::Lines
			},
			range:    spheres..lines,
			material: 1,
		},
		ModelPart { topology: Topology::Stars, range: lines..sprites, material: 2 },
	];
	let materials = vec![
		ModelMaterial {
			diffuse: Some(Rgba::WHITE),
			specular: Rgba::new(1.0, 1.0, 1.0, 0.35),
			shininess: 48.0,
			one_sided: true,
			alpha: ModelAlpha::Opaque,
			..ModelMaterial::default()
		},
		ModelMaterial { diffuse: Some(Rgba::WHITE), ..ModelMaterial::default() },
		ModelMaterial {
			diffuse: Some(Rgba::WHITE),
			alpha: ModelAlpha::Blend,
			..ModelMaterial::default()
		},
	];
	Arc::new(Model::new(vertices, indices, parts, materials, Vec::new()))
}

impl super::Viewport {
	/// Only touch vertices of active markers and their incident edges.
	/// Edits persist on the GPU, so restore the previous highlights too.
	pub(super) fn highlight(&mut self) {
		use std::collections::BTreeSet;

		use super::Material;
		use crate::ModelState;

		let active: BTreeSet<_> = self.selected.iter().copied().chain(self.hover).collect();
		let points = &self.scene.points;
		let source = self.model.vertices();
		let solids = points
			.iter()
			.filter(|p| p.material == Material::Solid)
			.count();
		let stride = if solids == 0 {
			0
		} else {
			sphere_for(solids, self.layout.is_some()).normals.len()
		};
		let lines = stride * solids;
		let mut star = lines + self.scene.segments.len() * 2;
		let mut solid = 0;
		let mut state = ModelState { version: self.look.version + 1, ..Default::default() };
		// A moving graph updates both ends of many links. Upload one contiguous
		// patch rather than allocating and submitting a buffer per body and edge.
		let sky = self.scene.constellation.as_ref().map_or(0, |c| c.stars);
		let hover = self.hover.filter(|_| self.scene.constellation.is_some());
		let mut neighbours = BTreeSet::new();
		if let Some(h) = hover {
			for edge in &self.scene.segments {
				let [a, b] = edge.ends.map(|j| j as usize);
				if a == h {
					neighbours.insert(b);
				}
				if b == h {
					neighbours.insert(a);
				}
			}
		}
		let repaint = self.layout.is_some() || hover.is_some();
		let mut batch = repaint.then(|| source[..source.len() - sky].to_vec());
		let changed = |i| {
			repaint || active.contains(&i) || self.painted.contains(&i) || self.displaced.contains(&i)
		};
		fn patch<'a>(
			state: &'a mut ModelState,
			batch: &'a mut Option<Vec<ModelVertex>>,
			source: &[ModelVertex],
			first: usize,
			count: usize,
		) -> &'a mut [ModelVertex] {
			if let Some(all) = batch {
				return &mut all[first..first + count];
			}
			state
				.vertices
				.push((first as u32, source[first..first + count].to_vec()));
			&mut state.vertices.last_mut().unwrap().1
		}
		for (i, p) in points.iter().enumerate() {
			let (first, count) = match p.material {
				Material::Solid => {
					solid += stride;
					(solid - stride, stride)
				},
				Material::Star { .. } => {
					star += 1;
					(star - 1, 1)
				},
			};
			if !changed(i) {
				continue;
			}
			let vertices = patch(&mut state, &mut batch, source, first, count);
			let hot = self.hover == Some(i);
			let selected = self.selected.contains(&i);
			for v in vertices {
				match p.material {
					Material::Solid => {
						v.position = p.position + v.normal * p.radius;
						if hot || selected {
							for channel in &mut v.color.0[..3] {
								*channel += (255 - *channel) / if selected { 2 } else { 3 };
							}
						}
					},
					Material::Star { .. } => {
						v.position = p.position;
						if self.scene.constellation.is_some() {
							if hot && !selected {
								v.uv.x *= 1.4;
								v.uv.y = 1.8;
								v.color.0[3] = 255;
							} else if hover.is_some() && !hot {
								v.color.0[3] = if neighbours.contains(&i) { 255 } else { 89 };
							}
						} else if hot || selected {
							v.uv.x *= if selected { 1.6 } else { 1.3 };
							v.uv.y = (v.uv.y + if selected { 1.5 } else { 0.8 }).min(4.0);
							v.color.0[3] = 255;
						}
					},
				}
			}
		}
		for (i, edge) in self.scene.segments.iter().enumerate() {
			let ends = edge.ends.map(|j| j as usize);
			if !ends.into_iter().any(changed) {
				continue;
			}
			let first = lines + i * 2;
			let vertices = patch(&mut state, &mut batch, source, first, 2);
			let lit = ends.iter().any(|j| active.contains(j));
			for (v, j) in vertices.iter_mut().zip(ends) {
				v.position = points[j].position;
				if self.scene.constellation.is_some() {
					if ends.iter().any(|&j| self.hover == Some(j)) {
						v.color.0[3] = v.color.0[3].max(217);
					} else if hover.is_some() && self.selected.is_empty() {
						v.color.0[3] = (f32::from(v.color.0[3]) * 0.55).round() as u8;
					}
				} else if lit && v.color.0[3] != 0 {
					v.color.0[3] = v.color.0[3].max(210);
					for channel in &mut v.color.0[..3] {
						*channel += (255 - *channel) / 3;
					}
				}
			}
		}
		for (offset, cloud) in self.scene.atmosphere.iter().enumerate() {
			if self.layout.is_some() || self.displaced.contains(&cloud.point) {
				patch(&mut state, &mut batch, source, star + offset, 1)[0].position =
					points[cloud.point].position;
			}
		}
		if let Some(all) = batch {
			state.vertices.push((0, all));
		}
		self.painted = active;
		self.look = Arc::new(state);
		self.dirty = false;
	}
}

#[cfg(test)]
mod tests {
	use stencil_color::Rgba8;

	use super::{
		super::{Material, Point, Segment},
		*,
	};

	#[test]
	fn sphere_triangles_face_outward_over_unit_vertices() {
		assert_eq!(SPHERES.each_ref().map(|s| s.normals.len()), [162, 42, 12]);
		for sphere in SPHERES.iter() {
			assert!(
				sphere
					.normals
					.iter()
					.all(|n| (n.length() - 1.0).abs() < 1e-5)
			);
			for &[a, b, c] in sphere.indices.as_chunks::<3>().0 {
				let [a, b, c] = [a, b, c].map(|i| sphere.normals[i as usize]);
				assert!((b - a).cross(c - a).dot(a + b + c) > 0.0, "culled from outside");
			}
		}
	}

	fn point(x: f32, material: Material) -> Point {
		Point { position: Vec3::X * x, color: Rgba8::new(200, 160, 90, 128), radius: 0.5, material }
	}

	const STAR: Material = Material::Star { glow: 2.0, core: 0.5, falloff: 8.0 };

	#[test]
	fn mixed_scene_draws_spheres_then_lines_then_one_vertex_stars() {
		let points = [
			point(0.0, Material::Solid),
			point(1.0, STAR),
			point(2.0, Material::Solid),
			point(3.0, STAR),
		];
		let segments = [Segment { ends: [1, 2], color: Rgba8::new(10, 20, 30, 40) }, Segment {
			ends:  [3, 0],
			color: Rgba8::new(10, 20, 30, 40),
		}];
		let model = build(&points, &segments, &[], false, None);
		let parts = model.parts();
		assert_eq!(parts.iter().map(|p| p.topology).collect::<Vec<_>>(), [
			Topology::Triangles,
			Topology::Lines,
			Topology::Stars
		]);
		let sphere = sphere_for(2, false);
		assert_eq!(parts[0].range.len(), 2 * sphere.indices.len());
		let vertex = |i: u32| model.vertices()[model.indices()[i as usize] as usize];
		let ends: Vec<_> = parts[1].range.clone().map(|i| vertex(i).position).collect();
		assert_eq!(ends, [1.0, 2.0, 3.0, 0.0].map(|x| Vec3::X * x));
		let stars: Vec<_> = parts[2].range.clone().map(vertex).collect();
		assert_eq!(stars.len(), 2);
		for (star, x) in stars.iter().zip([1.0, 3.0]) {
			assert_eq!(star.position, Vec3::X * x);
			assert_eq!(star.color, points[1].color);
			assert_eq!(star.uv, Vec2::new(0.5, 2.0));
			assert_eq!(star.uv1, Vec2::new(0.5, 8.0));
		}
		assert_eq!(model.materials()[parts[2].material as usize].alpha, ModelAlpha::Blend);
		assert_eq!(model.materials()[parts[0].material as usize].alpha, ModelAlpha::Opaque);
	}

	#[test]
	fn an_all_star_scene_tessellates_no_spheres() {
		let points = [point(0.0, STAR), point(1.0, STAR), point(2.0, STAR)];
		let segments = [Segment { ends: [0, 2], color: Rgba8::new(1, 2, 3, 255) }];
		let model = build(&points, &segments, &[], false, None);
		assert_eq!(model.vertices().len(), points.len() + 2);
		assert_eq!(model.parts().iter().map(|p| p.topology).collect::<Vec<_>>(), [
			Topology::Lines,
			Topology::Stars
		]);
	}
}
