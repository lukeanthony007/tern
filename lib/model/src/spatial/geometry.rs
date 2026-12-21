//! Spatial scene geometry: each [`Point`](super::Point) a lit, smoothly
//! shaded sphere and each [`Segment`](super::Segment) a line between its two
//! points' centers, one [`Model`] drawn in two parts.

use std::{
	collections::HashMap,
	sync::{Arc, LazyLock},
};

use stencil_color::Rgba;
use stencil_math::Vec3;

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
fn sphere_for(points: usize) -> &'static Sphere {
	let spheres = &*SPHERES;
	spheres
		.iter()
		.find(|s| points.saturating_mul(s.normals.len()) <= SPHERE_VERTEX_BUDGET)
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

/// The model of `points` as spheres (part 0) and `segments` as lines
/// (part 1), in world units. The caller has checked every position and
/// radius is finite, every segment end names a point, and the counts fit
/// `u32` indices.
///
/// Spheres shade Blinn-Phong with a soft white highlight under the
/// default [`ModelLighting::Studio`](crate::ModelLighting::Studio), one-sided
/// and opaque (a point's alpha is ignored). Lines are unlit, 1 device px,
/// their color as given; alpha below 255 blends them over the spheres.
pub(super) fn build(points: &[super::Point], segments: &[super::Segment]) -> Arc<Model> {
	let sphere = sphere_for(points.len());
	let mut vertices = Vec::with_capacity(points.len() * sphere.normals.len() + segments.len() * 2);
	let mut indices = Vec::with_capacity(points.len() * sphere.indices.len() + segments.len() * 2);
	for point in points {
		let first = vertices.len() as u32;
		vertices.extend(sphere.normals.iter().map(|&normal| ModelVertex {
			position: point.position + normal * point.radius,
			normal,
			color: point.color,
			..ModelVertex::default()
		}));
		indices.extend(sphere.indices.iter().map(|&i| first + i));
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
	let parts = vec![
		ModelPart { topology: Topology::Triangles, range: 0..spheres, material: 0 },
		ModelPart { topology: Topology::Lines, range: spheres..lines, material: 1 },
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
	];
	Arc::new(Model::new(vertices, indices, parts, materials, Vec::new()))
}

#[cfg(test)]
mod tests {
	use super::*;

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
}
