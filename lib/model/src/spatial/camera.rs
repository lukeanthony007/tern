//! [`Camera`]: the spatial viewport's perspective camera, turning freely
//! about a target, panning in the target's plane and zooming toward the
//! pointer.
//!
//! The turn is made about the camera's own right and up axes and applied to
//! its orientation, never read back as angles, so there is no pole: a drag
//! can carry the view over the top and all the way round, any number of
//! times, and what is up on screen stays up on screen.
//!
//! It also answers what lies under the pointer, carries a dragged point at
//! its depth, frames a selection and blends between two views for a flight.

use stencil_color::Rgba;
use stencil_math::{DVec3, Mat4, Quat, Vec2, Vec3, camera::rh::proj::directx::perspective};
use stencil_mesh::orbit::{RADIANS_PER_PX, vertical_fov};

use super::{Material, Point, Scene};
use crate::ModelView;

/// Field of view across the viewport's narrower axis, radians.
const FOV: f32 = 50.0 * std::f32::consts::PI / 180.0;
/// Room left around the fitted points, as a share of their radius.
const FIT_MARGIN: f32 = 1.05;
/// How much nearer (first) and farther (second) than the fit the camera may
/// go: the fit distance over these.
pub(super) const ZOOM_RANGE: (f32, f32) = (1000.0, 0.02);
/// The near plane at least this share of the target distance ahead.
const NEAR_SHARE: f32 = 0.01;
/// Largest fitted radius: the projection multiplies near by far, which must
/// stay finite at the farthest zoom.
const MAX_RADIUS: f64 = 1e15;
/// Smallest fitted radius as a share of the center's largest coordinate, so
/// eye and target stay apart in f32.
const MIN_RELATIVE_RADIUS: f64 = 1e-5;
/// Widest and tallest aspect a view takes; past them the field of view
/// degenerates.
const ASPECT_RANGE: (f32, f32) = (1e-3, 1e3);
/// Smallest pick radius around a point's projected center, CSS px.
const PICK_RADIUS: f32 = 5.0;
/// A finger gets a 44 CSS px target even when the star is only a few pixels.
const TOUCH_PICK_RADIUS: f32 = 22.0;
/// A star sprite's radius over its world radius (`vs_star`).
const STAR_SPRITE: f32 = 3.0;
/// A star sprite's narrowest and widest diameter, CSS px (`vs_star`).
const STAR_DIAMETER: (f32, f32) = (3.0, 180.0);
/// Where a star's body fades out, as a share of its sprite radius
/// (`fs_star`).
const STAR_BODY: f32 = 0.4;

/// A point as drawn in a viewport: see [`Camera::mark`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Mark {
	/// Center, CSS px from the viewport's top left.
	pub(super) at:     Vec2,
	/// Eye depth of the center.
	pub(super) depth:  f32,
	/// Drawn radius, CSS px: a solid's silhouette, a star's body.
	pub(super) radius: f32,
	/// World radius of a solid, which hides what lies behind it; 0 for a
	/// star, which hides nothing.
	pub(super) body:   f32,
}

/// Where the viewport looks from: a target, the camera's rotation (−Z
/// ahead, +Y up) and its distance from the target, plus the fitted sphere
/// the depth range follows. Copy it to keep a view to reset to.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Camera {
	/// The point the camera turns about and looks at.
	target:   Vec3,
	/// The camera's orientation.
	rotation: Quat,
	/// Eye to target, world units.
	distance: f32,
	/// The distance the fit chose; zoom is bounded relative to it.
	fit:      f32,
	/// Center of the fitted points' bounding sphere.
	center:   Vec3,
	/// Radius of that sphere, point radii included.
	radius:   f32,
}

impl Camera {
	/// Looks straight down −Z at every finite point of `points` (their radii
	/// included), from far enough that they fill the narrower axis at any
	/// aspect. Non-finite positions are skipped and non-finite or negative
	/// radii count as 0; with no finite point the view frames the unit
	/// sphere at the origin.
	pub(super) fn fit(points: &[Point]) -> Self {
		let (center, reach) =
			enclose(points.iter().map(|p| (p.position, p.radius))).unwrap_or((DVec3::ZERO, 0.0));
		let radius = bounded_radius(center, reach);
		let center = center.as_vec3();
		let fit = framing_distance(radius);
		Self { target: center, rotation: Quat::IDENTITY, distance: fit, fit, center, radius }
	}

	/// Constellation home fit: enclose point centers, with the original
	/// twenty-unit minimum radius and no generic framing margin.
	pub(super) fn fit_constellation(points: &[Point]) -> Self {
		let (center, reach) =
			enclose(points.iter().map(|p| (p.position, 0.0))).unwrap_or((DVec3::ZERO, 0.0));
		let radius = bounded_radius(center, reach.max(20.0));
		let center = center.as_vec3();
		let fit = radius / (FOV * 0.5).sin();
		Self { target: center, rotation: Quat::IDENTITY, distance: fit, fit, center, radius }
	}

	/// Start at the original observation distance, before auto-framing.
	pub(super) fn opening(self) -> Self {
		Self { target: Vec3::ZERO, distance: 600.0, ..self }
	}

	pub(super) fn for_scene(scene: &Scene) -> Self {
		if scene.constellation.is_some() {
			Self::fit_constellation(&scene.points)
		} else {
			Self::fit(&scene.points)
		}
	}

	/// This view turned on the points of `points` at `indices`, from far
	/// enough that they fill the narrower axis: same rotation and depth
	/// range, the distance within [`ZOOM_RANGE`] of the fit. A star counts
	/// with its whole sprite, so a lone tiny star is framed with its glow
	/// rather than zoomed past. Unknown indices and non-finite positions are
	/// skipped; with none left the view is unchanged.
	pub(super) fn framed(&self, points: &[Point], indices: &[usize]) -> Self {
		let chosen = indices.iter().filter_map(|&i| points.get(i)).map(|p| {
			let extent = match p.material {
				Material::Solid => p.radius,
				Material::Star { .. } => p.radius * STAR_SPRITE,
			};
			(p.position, extent)
		});
		let Some((center, reach)) = enclose(chosen) else {
			return *self;
		};
		let distance = framing_distance(bounded_radius(center, reach))
			.clamp(self.fit / ZOOM_RANGE.0, self.fit / ZOOM_RANGE.1);
		Self { target: center.as_vec3(), distance, ..*self }
	}

	/// Move the look-at point only, retaining zoom and viewing angle.
	pub(super) fn tracked(self, target: Vec3) -> Self {
		Self { target, ..self }
	}

	pub(super) fn padded(mut self, padding: f32) -> Self {
		self.distance = (self.distance * padding).min(self.fit / ZOOM_RANGE.1);
		self
	}

	/// Pull back during long lateral trips, never when simply changing zoom.
	pub(super) fn travel(self, to: Self, t: f32) -> Self {
		let u = t * t * t * (10.0 + t * (6.0 * t - 15.0));
		let mut pose = self.interpolate(to, u.clamp(0.0, 1.0));
		let span = self.target.distance(to.target);
		let lift = (span - self.distance.min(to.distance) * 0.25).max(0.0);
		pose.distance = (pose.distance + lift * 4.0 * u * (1.0 - u)).min(pose.fit / ZOOM_RANGE.1);
		pose
	}

	/// The view `t` of the way from this one to `to`: target, depth range
	/// and bounds blend linearly, distance and fit geometrically (so zoom
	/// feels even) and rotation along the shorter arc, kept exactly when
	/// both share it. `t` at or below 0 (or NaN) is this view, at or above 1
	/// `to`.
	pub(super) fn interpolate(&self, to: Self, t: f32) -> Self {
		if !(t > 0.0) {
			return *self;
		}
		if t >= 1.0 {
			return to;
		}
		let rotation = if self.rotation == to.rotation {
			to.rotation
		} else {
			self.rotation.slerp(to.rotation, t).normalize()
		};
		let geometric = |a: f32, b: f32| a * (b / a).powf(t);
		Self {
			target: self.target.lerp(to.target, t),
			rotation,
			distance: geometric(self.distance, to.distance),
			fit: geometric(self.fit, to.fit),
			center: self.center.lerp(to.center, t),
			radius: self.radius + (to.radius - self.radius) * t,
		}
	}

	/// The point of `points` drawn under `at`, CSS px from the top left of a
	/// viewport `size` CSS px, among those `ids` names (a missing or None
	/// id is decoration). Solids are hit exactly, ray against sphere, and
	/// hide everything behind them, named or not; a star is hit within its
	/// drawn body and hides nothing; a point whose center lies within
	/// [`PICK_RADIUS`] still counts, below anything under the pointer and
	/// nearest center first. Among hits the nearest wins. Points cut by the
	/// depth planes or behind the eye and fully transparent stars are not
	/// drawn there, so are never picked.
	pub(super) fn pick(
		&self,
		points: &[Point],
		ids: &[Option<String>],
		at: Vec2,
		size: Vec2,
	) -> Option<usize> {
		self.pick_with_radius(points, ids, at, size, PICK_RADIUS)
	}

	/// Finger-sized picking, preferring the nearest star center rather than
	/// whichever overlapping star happens to be nearest the eye.
	pub(super) fn pick_touch(
		&self,
		points: &[Point],
		ids: &[Option<String>],
		at: Vec2,
		size: Vec2,
	) -> Option<usize> {
		self.pick_with_radius(points, ids, at, size, TOUCH_PICK_RADIUS)
	}

	fn pick_with_radius(
		&self,
		points: &[Point],
		ids: &[Option<String>],
		at: Vec2,
		size: Vec2,
		radius: f32,
	) -> Option<usize> {
		let tan = tan_half_height(size)?;
		if !(at.is_finite() && (0.0..=size.x).contains(&at.x) && (0.0..=size.y).contains(&at.y)) {
			return None;
		}
		let ndc = Vec2::new(at.x / size.x * 2.0 - 1.0, 1.0 - at.y / size.y * 2.0);
		let eye = self.eye();
		let forward = self.rotation * Vec3::NEG_Z;
		// One unit ahead per unit along it: a ray parameter is the eye depth it
		// reaches.
		let ray = self.rotation * Vec3::new(ndc.x * tan * aspect(size), ndc.y * tan, -1.0);
		let reach = ray.length_squared();
		// CSS px per world unit across the view at eye depth 1.
		let scale = size.y / (2.0 * tan);
		let (near, far) = self.planes();
		let shown = |depth: f32| (near..=far).contains(&depth);
		// The eye depth where the ray enters a solid's drawn front face.
		let surface = |p: &Point| {
			if p.material != Material::Solid {
				return None;
			}
			let to_eye = eye - p.position;
			let closest = -ray.dot(to_eye) / reach;
			let miss = (to_eye + ray * closest).length_squared();
			let r2 = p.radius * p.radius;
			// The inside of a sphere is culled: a front cut by near shows nothing.
			(miss <= r2)
				.then(|| closest - ((r2 - miss) / reach).sqrt())
				.filter(|&t| shown(t))
		};
		let front = points
			.iter()
			.filter_map(surface)
			.fold(f32::INFINITY, f32::min);
		// (only near the pointer, depth or px off, index): least wins.
		let mut best: Option<(bool, f32, usize)> = None;
		for (i, p) in points.iter().enumerate() {
			if !ids.get(i).is_some_and(Option::is_some) {
				continue;
			}
			let depth = (p.position - eye).dot(forward);
			if !(depth > 0.0) {
				continue;
			}
			let off = (p.position - eye - ray * depth).length() * scale / depth;
			let hit = match p.material {
				Material::Solid => surface(p).map(|t| (false, t, t)).or_else(|| {
					let skin = depth - p.radius;
					(off <= radius && shown(skin)).then_some((true, off, skin))
				}),
				Material::Star { .. } if p.color.a() > 0 && shown(depth) => {
					let sprite = (2.0 * STAR_SPRITE * p.radius * scale / depth)
						.clamp(STAR_DIAMETER.0, STAR_DIAMETER.1);
					let body = STAR_BODY * sprite * 0.5;
					if radius > PICK_RADIUS {
						(off <= body.max(radius)).then_some((false, off, depth))
					} else if off <= body {
						Some((false, depth, depth))
					} else {
						(off <= radius).then_some((true, off, depth))
					}
				},
				Material::Star { .. } => None,
			};
			let Some((slop, rank, depth)) = hit else {
				continue;
			};
			if depth <= front && best.is_none_or(|(s, r, _)| (slop, rank) < (s, r)) {
				best = Some((slop, rank, i));
			}
		}
		best.map(|(.., i)| i)
	}

	/// Where `position` goes when dragged `delta` CSS px in a viewport
	/// `size` CSS px: across the view at its own eye depth, following the
	/// pointer exactly. Unchanged for an unusable viewport, a non-finite
	/// delta or a point not ahead of the eye.
	pub(super) fn drag_point(&self, position: Vec3, delta: Vec2, size: Vec2) -> Vec3 {
		let Some(tan) = tan_half_height(size) else {
			return position;
		};
		let depth = (position - self.eye()).dot(self.rotation * Vec3::NEG_Z);
		if !(delta.is_finite() && depth > 0.0) {
			return position;
		}
		let per_px = 2.0 * depth * tan / size.y;
		position + self.rotation * Vec3::new(delta.x, -delta.y, 0.0) * per_px
	}

	/// How much nearer than the fit the camera stands: 1 at the fit, 2 at
	/// half its distance.
	pub(super) fn zoom_ratio(&self) -> f32 {
		self.fit / self.distance
	}

	/// Where `position` falls in a viewport `size` CSS px, CSS px from its
	/// top left, and its eye depth. Not cut by the depth planes; None behind
	/// the eye or for an unusable viewport.
	pub(super) fn screen(&self, position: Vec3, size: Vec2) -> Option<(Vec2, f32)> {
		let tan = tan_half_height(size)?;
		let eye = self.rotation.conjugate() * (position - self.eye());
		let depth = -eye.z;
		if !(depth > 0.0) {
			return None;
		}
		let ndc = Vec2::new(eye.x / (depth * tan * aspect(size)), eye.y / (depth * tan));
		let at = Vec2::new((ndc.x + 1.0) * 0.5 * size.x, (1.0 - ndc.y) * 0.5 * size.y);
		at.is_finite().then_some((at, depth))
	}

	/// How `p` is drawn in a viewport `size` CSS px. None where it is not
	/// drawn, as [`Self::pick`] sees it: behind the eye, a solid's front or
	/// a star's center cut by the depth planes, or a fully transparent star.
	pub(super) fn mark(&self, p: &Point, size: Vec2) -> Option<Mark> {
		let (at, depth) = self.screen(p.position, size)?;
		let per_unit = size.y / (2.0 * tan_half_height(size)? * depth);
		let (near, far) = self.planes();
		match p.material {
			Material::Solid => (near..=far).contains(&(depth - p.radius)).then(|| Mark {
				at,
				depth,
				radius: p.radius * per_unit,
				body: p.radius,
			}),
			Material::Star { .. } => (p.color.a() > 0 && (near..=far).contains(&depth)).then(|| {
				let sprite =
					(2.0 * STAR_SPRITE * p.radius * per_unit).clamp(STAR_DIAMETER.0, STAR_DIAMETER.1);
				Mark { at, depth, radius: STAR_BODY * sprite * 0.5, body: 0.0 }
			}),
		}
	}

	/// Follow the new geometry's depth range without moving the viewer.
	pub(super) fn update_bounds(&mut self, fitted: Self) {
		self.radius = fitted.radius;
		self.center = fitted.center;
		self.fit = fitted.fit;
	}

	/// The view of a viewport `size` CSS px: object → eye (rigid) and
	/// object → clip (NDC depth 0..=1), [`FOV`] across its narrower axis and
	/// depth planes around the fitted sphere. Base is white and points are
	/// 1 px; the caller sets its own.
	pub(super) fn view(&self, size: Vec2) -> ModelView {
		let aspect = aspect(size);
		let view = Mat4::from_quat(self.rotation.conjugate()) * Mat4::from_translation(-self.eye());
		let (near, far) = self.planes();
		let clip = perspective(vertical_fov(FOV, aspect), aspect, near, far) * view;
		ModelView { clip, view, base: Rgba::WHITE, point_size: 1.0 }
	}

	/// Turns the view by a pointer drag of `delta` CSS px: the scene follows
	/// the pointer, turning about the camera's own up (x) and right (y) axes
	/// through the target.
	pub(super) fn orbit(&mut self, delta: Vec2) {
		if !delta.is_finite() {
			return;
		}
		let turn = Quat::from_rotation_y(-delta.x * RADIANS_PER_PX)
			* Quat::from_rotation_x(-delta.y * RADIANS_PER_PX);
		// Many small turns would let rounding drift the rotation away from a pure
		// one.
		self.rotation = (self.rotation * turn).normalize();
	}

	/// Turn the scene clockwise about a gesture's anchor in the target plane.
	pub(super) fn rotate(&mut self, degrees: f32, at: Vec2, size: Vec2) {
		let Some(per_px) = self.per_px(size) else {
			return;
		};
		if !(degrees.is_finite() && at.is_finite()) {
			return;
		}
		let off = at - size * 0.5;
		let local = Vec3::new(off.x, -off.y, 0.0) * per_px;
		let before = self.rotation * local;
		self.rotation = (self.rotation * Quat::from_rotation_z(degrees.to_radians())).normalize();
		self.target += before - self.rotation * local;
	}

	/// Pans by a pointer drag of `delta` CSS px in a viewport `size` CSS px:
	/// the target moves in its view plane so what lies there follows the
	/// pointer.
	pub(super) fn pan(&mut self, delta: Vec2, size: Vec2) {
		let Some(per_px) = self.per_px(size) else {
			return;
		};
		if !delta.is_finite() {
			return;
		}
		let right = self.rotation * Vec3::X;
		let up = self.rotation * Vec3::Y;
		self.target += (up * delta.y - right * delta.x) * per_px;
	}

	/// Zooms by `factor` (> 1 nearer) toward `at`, CSS px from the top left
	/// of a viewport `size` CSS px: the point of the target's plane under
	/// `at` stays under it. The distance stays within [`ZOOM_RANGE`] of the
	/// fit.
	pub(super) fn zoom(&mut self, factor: f32, at: Vec2, size: Vec2) {
		let Some(per_px) = self.per_px(size) else {
			return;
		};
		if !(factor > 0.0 && factor.is_finite() && at.is_finite()) {
			return;
		}
		let distance =
			(self.distance / factor).clamp(self.fit / ZOOM_RANGE.0, self.fit / ZOOM_RANGE.1);
		let pull = 1.0 - distance / self.distance;
		let off = at - size * 0.5;
		let right = self.rotation * Vec3::X;
		let up = self.rotation * Vec3::Y;
		self.target += (right * off.x - up * off.y) * per_px * pull;
		self.distance = distance;
	}

	/// Translate both eye and aim in camera space. Unlike zoom, forward
	/// travel can cross the plane of the current target.
	pub(super) fn fly(&mut self, direction: Vec3, seconds: f32) {
		let speed = self.distance.clamp(self.fit * 0.06, self.fit) * 0.45;
		self.target += self.rotation * direction * (seconds * speed);
	}

	/// Turn around the eye, not around a distant point in the graph.
	pub(super) fn look(&mut self, delta: Vec2) {
		let eye = self.eye();
		self.orbit(delta);
		self.target += eye - self.eye();
	}

	/// The eye's position.
	fn eye(&self) -> Vec3 {
		self.target + self.rotation * Vec3::Z * self.distance
	}

	/// Eye depth of the near and far planes, around the fitted sphere.
	fn planes(&self) -> (f32, f32) {
		let depth = (self.center - self.eye()).dot(self.rotation * Vec3::NEG_Z);
		let near = (depth - self.radius).max(self.distance * NEAR_SHARE);
		(near, (depth + self.radius).max(near * 2.0))
	}

	/// World units per CSS px in the target's plane for a viewport `size`;
	/// None when `size` is not a usable viewport.
	fn per_px(&self, size: Vec2) -> Option<f32> {
		tan_half_height(size).map(|tan| 2.0 * self.distance * tan / size.y)
	}
}

/// Tangent of half the vertical field of view of a viewport `size`; None
/// when `size` is not a usable viewport.
fn tan_half_height(size: Vec2) -> Option<f32> {
	let usable = size.is_finite() && size.x > 0.0 && size.y > 0.0;
	usable.then(|| (vertical_fov(FOV, aspect(size)) * 0.5).tan())
}

/// The center of the box around the finite centers of `spheres` and how far
/// from it they reach, radii included (non-finite or negative radii count as
/// 0); None without a finite center.
fn enclose(spheres: impl Iterator<Item = (Vec3, f32)> + Clone) -> Option<(DVec3, f64)> {
	let finite = spheres.filter(|(c, _)| c.is_finite());
	let mut min = DVec3::splat(f64::INFINITY);
	let mut max = DVec3::splat(f64::NEG_INFINITY);
	for (c, _) in finite.clone() {
		let q = c.as_dvec3();
		min = min.min(q);
		max = max.max(q);
	}
	if min.x > max.x {
		return None;
	}
	let center = (min + max) * 0.5;
	let reach = finite
		.map(|(c, r)| {
			let r = if r.is_finite() { r.max(0.0) } else { 0.0 };
			(c.as_dvec3() - center).length() + f64::from(r)
		})
		.fold(0.0, f64::max);
	Some((center, reach))
}

/// A framed sphere's radius for points around `center` reaching `reach`:
/// at least [`MIN_RELATIVE_RADIUS`] of the center's largest coordinate, at
/// most [`MAX_RADIUS`], and 1 for points of no extent at the origin.
#[expect(clippy::cast_possible_truncation, reason = "radius within MAX_RADIUS")]
fn bounded_radius(center: DVec3, reach: f64) -> f32 {
	let floor = center.abs().max_element() * MIN_RELATIVE_RADIUS;
	let radius = if reach > 0.0 {
		reach.max(floor).min(MAX_RADIUS)
	} else {
		floor.max(1.0)
	};
	radius as f32
}

/// How far from a sphere of `radius` it fills the narrower axis.
fn framing_distance(radius: f32) -> f32 {
	radius * FIT_MARGIN / (FOV * 0.5).sin()
}

/// Width over height of a viewport `size`, within [`ASPECT_RANGE`]; 1 when
/// `size` is not a usable viewport.
fn aspect(size: Vec2) -> f32 {
	let aspect = size.x / size.y;
	if aspect.is_finite() && aspect > 0.0 {
		aspect.clamp(ASPECT_RANGE.0, ASPECT_RANGE.1)
	} else {
		1.0
	}
}

#[cfg(test)]
mod tests {
	use stencil_color::Rgba8;
	use stencil_math::Vec4;

	use super::*;

	fn point(x: f32, y: f32, z: f32, radius: f32) -> Point {
		Point {
			position: Vec3::new(x, y, z),
			color: Rgba8::new(255, 255, 255, 255),
			radius,
			material: Default::default(),
		}
	}

	fn star(x: f32, y: f32, z: f32, radius: f32) -> Point {
		Point {
			material: Material::Star { glow: 1.0, core: 1.0, falloff: 4.0 },
			..point(x, y, z, radius)
		}
	}

	fn named(n: usize) -> Vec<Option<String>> {
		(0..n).map(|i| Some(format!("p{i}"))).collect()
	}

	fn cloud() -> Vec<Point> {
		vec![
			point(-3.0, 1.0, 2.0, 0.5),
			point(4.0, -2.0, -1.0, 0.25),
			point(0.5, 6.0, 0.0, 1.0),
			point(1.0, 1.0, -5.0, 0.0),
		]
	}

	/// `p` in normalized device coordinates.
	fn ndc(view: &ModelView, p: Vec3) -> Vec3 {
		let c: Vec4 = view.clip * p.extend(1.0);
		assert!(c.w > 0.0, "{p} behind the eye");
		c.truncate() / c.w
	}

	/// `p` in viewport px from the top left.
	fn px(view: &ModelView, p: Vec3, size: Vec2) -> Vec2 {
		let n = ndc(view, p);
		Vec2::new((n.x + 1.0) * 0.5 * size.x, (1.0 - n.y) * 0.5 * size.y)
	}

	fn up(camera: &Camera) -> Vec3 {
		camera.rotation * Vec3::Y
	}

	#[test]
	fn fit_frames_every_point_and_its_radius_at_any_aspect() {
		let points = cloud();
		let mut camera = Camera::fit(&points);
		for turned in [false, true] {
			if turned {
				camera.orbit(Vec2::new(140.0, -90.0));
			}
			for size in [Vec2::new(800.0, 500.0), Vec2::new(300.0, 900.0), Vec2::splat(1.0)] {
				let view = camera.view(size);
				for p in &points {
					for axis in [Vec3::X, Vec3::Y, Vec3::Z] {
						for side in [-1.0, 1.0] {
							let q = p.position + camera.rotation * axis * side * p.radius;
							let n = ndc(&view, q);
							assert!(n.x.abs() <= 1.0 && n.y.abs() <= 1.0, "{q} at {n} in {size}");
							assert!((0.0..=1.0).contains(&n.z), "{q} depth {n}");
						}
					}
				}
			}
		}
	}

	#[test]
	fn fit_stays_finite_on_degenerate_points() {
		let nan = point(f32::NAN, 0.0, 0.0, 1.0);
		let cases: [Vec<Point>; 5] = [
			vec![],
			vec![nan, point(f32::INFINITY, 1.0, 1.0, 1.0)],
			vec![point(2.0, 3.0, 4.0, 0.0)],
			vec![point(1e7, 0.0, 0.0, f32::INFINITY), point(1e7, 0.0, 0.0, f32::NAN)],
			vec![point(-f32::MAX, -f32::MAX, 0.0, 1.0), point(f32::MAX, f32::MAX, 0.0, 1.0)],
		];
		for (i, points) in cases.iter().enumerate() {
			let mut camera = Camera::fit(points);
			assert!(camera.radius > 0.0 && camera.distance > 0.0, "case {i}");
			let size = Vec2::new(640.0, 480.0);
			camera.zoom(1e9, Vec2::new(10.0, 20.0), size);
			assert!(camera.view(size).clip.is_finite(), "case {i} near");
			camera.zoom(1e-9, Vec2::new(600.0, 400.0), size);
			let view = camera.view(size);
			assert!(view.clip.is_finite() && view.view.is_finite(), "case {i} far");
		}
		// A single point still shows, in the middle.
		let camera = Camera::fit(&cases[2]);
		let size = Vec2::new(640.0, 480.0);
		let at = px(&camera.view(size), Vec3::new(2.0, 3.0, 4.0), size);
		assert!((at - size * 0.5).length() < 1e-3, "{at}");
	}

	#[test]
	fn orbit_carries_over_the_pole_and_back() {
		let mut camera = Camera::fit(&cloud());
		let (start, start_up) = (camera.eye(), up(&camera));
		let steps: u16 = 720;
		let step = 4.0 * std::f32::consts::PI / RADIANS_PER_PX / f32::from(steps);
		let mut crossed = false;
		for _ in 0..steps {
			camera.orbit(Vec2::new(0.0, step));
			crossed |= up(&camera).y < 0.0;
		}
		assert!(crossed);
		assert!(camera.eye().distance(start) < 1e-3 * camera.distance, "{}", camera.eye());
		assert!(up(&camera).distance(start_up) < 1e-4);
	}

	#[test]
	fn steering_rotates_about_the_eye_and_forward_travel_follows_the_new_heading() {
		let mut camera = Camera::fit_constellation(&[]);
		let eye = camera.eye();
		camera.look(Vec2::new(120., -20.));
		assert!(camera.eye().distance(eye) < 1e-4);
		let heading = (camera.target - camera.eye()).normalize();
		camera.fly(Vec3::NEG_Z, 0.5);
		assert!((camera.eye() - eye).normalize().dot(heading) > 0.9999);
		assert!(camera.eye().x > 0.);
	}

	#[test]
	fn orbit_keeps_the_target_in_view_at_its_distance() {
		let mut camera = Camera::fit(&cloud());
		let (target, distance) = (camera.target, camera.distance);
		for _ in 0..2000 {
			camera.orbit(Vec2::new(4.6, 6.4));
		}
		camera.orbit(Vec2::new(f32::NAN, 1.0));
		assert_eq!(camera.target, target);
		assert!((camera.eye().distance(target) - distance).abs() < 1e-4 * distance);
		assert!((camera.rotation.length() - 1.0).abs() < 1e-6);
		let size = Vec2::new(800.0, 500.0);
		let at = px(&camera.view(size), target, size);
		assert!((at - size * 0.5).length() < 1e-2, "{at}");
	}

	#[test]
	fn dragging_the_scene_right_turns_it_right() {
		let mut camera = Camera::fit(&cloud());
		let size = Vec2::new(800.0, 500.0);
		let near = camera.target + Vec3::Z * camera.radius;
		let before = px(&camera.view(size), near, size);
		camera.orbit(Vec2::new(20.0, 0.0));
		let after = px(&camera.view(size), near, size);
		assert!(after.x > before.x, "{before} → {after}");
	}

	#[test]
	fn pan_moves_the_target_plane_with_the_pointer() {
		let mut camera = Camera::fit(&cloud());
		camera.orbit(Vec2::new(30.0, 10.0));
		let size = Vec2::new(800.0, 500.0);
		let target = camera.target;
		let before = px(&camera.view(size), target, size);
		camera.pan(Vec2::new(50.0, -20.0), size);
		let after = px(&camera.view(size), target, size);
		assert!((after - before - Vec2::new(50.0, -20.0)).length() < 0.05, "{before} → {after}");
		let moved = camera;
		camera.pan(Vec2::ONE, Vec2::new(0.0, 100.0));
		camera.pan(Vec2::new(f32::NAN, 0.0), size);
		assert_eq!(camera, moved);
	}

	#[test]
	fn zoom_keeps_the_point_under_the_pointer() {
		let mut camera = Camera::fit(&cloud());
		camera.orbit(Vec2::new(-70.0, 40.0));
		for size in [Vec2::new(800.0, 500.0), Vec2::new(300.0, 900.0)] {
			let mut camera = camera;
			let right = camera.rotation * Vec3::X;
			let up = camera.rotation * Vec3::Y;
			let held = camera.target + right * 2.0 - up * 1.5;
			let at = px(&camera.view(size), held, size);
			for factor in [3.0, 0.4, 1e9, 1e-9] {
				camera.zoom(factor, at, size);
				let now = px(&camera.view(size), held, size);
				assert!((now - at).length() < 0.05, "×{factor}: {at} → {now}");
			}
			// Clamped both ways.
			camera.zoom(1e9, at, size);
			assert!((camera.distance - camera.fit / ZOOM_RANGE.0).abs() < 1e-6 * camera.fit);
			camera.zoom(1e-9, at, size);
			assert!((camera.distance - camera.fit / ZOOM_RANGE.1).abs() < 1e-3 * camera.fit);
		}
		let still = camera;
		for bad in [0.0, -2.0, f32::NAN, f32::INFINITY] {
			camera.zoom(bad, Vec2::ZERO, Vec2::new(800.0, 500.0));
		}
		camera.zoom(2.0, Vec2::ZERO, Vec2::new(800.0, 0.0));
		assert_eq!(camera, still);
	}

	#[test]
	fn unusable_viewports_still_give_a_finite_view() {
		let camera = Camera::fit(&cloud());
		for size in [Vec2::ZERO, Vec2::new(f32::NAN, 1.0), Vec2::new(1.0, 1e-9), Vec2::new(-5.0, 5.0)]
		{
			let view = camera.view(size);
			assert!(view.clip.is_finite(), "{size}");
		}
	}

	#[test]
	fn pick_hits_solids_exactly_and_never_through_decoration() {
		let size = Vec2::new(800.0, 500.0);
		let points = [
			point(0.0, 0.0, 0.0, 1.0),
			point(0.0, 0.0, 3.0, 1.0),
			point(4.0, 0.0, 0.0, 1.0),
			point(-4.0, 0.0, 0.0, 1e-3),
		];
		let all = named(4);
		let mut ids = all.clone();
		ids[1] = None;
		let camera = Camera::fit(&points);
		let view = camera.view(size);
		let at = |p: Vec3| px(&view, p, size);
		let pick = |ids: &[Option<String>], at: Vec2| camera.pick(&points, ids, at, size);
		assert_eq!(pick(&ids, at(Vec3::ZERO)), None, "behind an anonymous solid");
		assert_eq!(pick(&all, at(Vec3::ZERO)), Some(1), "the nearer named solid");
		assert_eq!(pick(&ids, at(Vec3::new(4.9, 0.0, 0.0))), Some(2), "inside the silhouette");
		assert_eq!(pick(&ids, at(Vec3::new(5.3, 0.0, 0.0))), None, "past the silhouette");
		assert_eq!(pick(&ids[..2], at(Vec3::new(4.0, 0.0, 0.0))), None, "no id, no pick");
		// A speck takes the minimum radius.
		let speck = at(points[3].position);
		assert_eq!(pick(&ids, speck + Vec2::new(4.0, 0.0)), Some(3));
		assert_eq!(pick(&ids, speck + Vec2::new(0.0, -6.5)), None);
	}

	#[test]
	fn pick_hits_stars_over_solids_and_hides_them_behind_solids() {
		let size = Vec2::new(800.0, 500.0);
		let mut points = [
			point(0.0, 0.0, 0.0, 1.0),
			star(0.0, 0.0, 2.0, 0.1),
			star(0.0, 0.0, -2.0, 0.1),
			star(3.0, 0.0, 0.0, 1e-3),
			star(-3.0, 0.0, 0.0, 1e-3),
		];
		let mut ids = named(5);
		let camera = Camera::fit(&points);
		let view = camera.view(size);
		// The view's axis runs through all three on the Z axis.
		let middle = px(&view, Vec3::ZERO, size);
		assert_eq!(camera.pick(&points, &ids, middle, size), Some(1), "star in front");
		ids[1] = None;
		assert_eq!(camera.pick(&points, &ids, middle, size), Some(0), "solid over the star behind");
		ids[0] = None;
		assert_eq!(camera.pick(&points, &ids, middle, size), None, "decoration still hides it");
		let tiny = px(&view, points[3].position, size);
		assert_eq!(camera.pick(&points, &ids, tiny + Vec2::new(-4.0, 0.0), size), Some(3));
		assert_eq!(camera.pick(&points, &ids, tiny + Vec2::new(6.0, 0.0), size), None);
		points[3].color = Rgba8::new(255, 255, 255, 0);
		assert_eq!(camera.pick(&points, &ids, tiny, size), None, "invisible");
	}

	#[test]
	fn pick_matches_a_star_body_as_drawn() {
		let size = Vec2::new(800.0, 500.0);
		let middle = size * 0.5;
		let points = [star(0.0, 0.0, 0.0, 1.0)];
		let ids = named(1);
		let mut camera = Camera::fit(&points);
		let hits = |camera: &Camera, off: f32| {
			camera.pick(&points, &ids, middle + Vec2::new(off, 0.0), size) == Some(0)
		};
		// The sprite is at its widest: a 36 px body.
		assert!(hits(&camera, 34.0) && !hits(&camera, 38.0));
		// Ten times as far: a 26 px body, a little over the star's own radius.
		camera.zoom(0.1, middle, size);
		assert!(hits(&camera, 25.0) && !hits(&camera, 27.0));
		// Fifty times: a 5.2 px body.
		camera.zoom(1e-9, middle, size);
		assert!(hits(&camera, 5.1) && !hits(&camera, 5.4));
	}

	#[test]
	fn pick_skips_what_the_eye_is_inside_or_past_and_the_off_view() {
		let size = Vec2::new(800.0, 500.0);
		let middle = size * 0.5;
		let ball = [point(0.0, 0.0, 0.0, 1.0)];
		let mut camera = Camera::fit(&ball);
		assert_eq!(camera.pick(&ball, &named(1), middle, size), Some(0));
		for at in [Vec2::new(-1.0, 250.0), Vec2::new(400.0, 501.0), Vec2::new(f32::NAN, 9.0)] {
			assert_eq!(camera.pick(&ball, &named(1), at, size), None, "{at}");
		}
		assert_eq!(camera.pick(&ball, &named(1), Vec2::ZERO, Vec2::ZERO), None);
		camera.zoom(1e9, middle, size);
		assert_eq!(camera.pick(&ball, &named(1), middle, size), None, "inside, culled");
		let points = [star(0.0, 0.0, 1.0, 0.1), point(0.0, 0.0, -1.0, 0.1)];
		let ids = [Some("star".to_owned()), None];
		let mut camera = Camera::fit(&points);
		assert_eq!(camera.pick(&points, &ids, middle, size), Some(0));
		camera.zoom(1e9, middle, size);
		assert_eq!(camera.pick(&points, &ids, middle, size), None, "behind the eye");
	}

	#[test]
	fn a_dragged_point_follows_the_pointer_at_its_depth() {
		let size = Vec2::new(800.0, 500.0);
		let mut camera = Camera::fit(&cloud());
		camera.orbit(Vec2::new(60.0, -35.0));
		camera.pan(Vec2::new(40.0, 10.0), size);
		let forward = camera.rotation * Vec3::NEG_Z;
		let depth = |q: Vec3| (q - camera.eye()).dot(forward);
		let view = camera.view(size);
		let delta = Vec2::new(37.0, -12.0);
		for p in cloud() {
			let moved = camera.drag_point(p.position, delta, size);
			let got = px(&view, moved, size) - px(&view, p.position, size);
			assert!((got - delta).length() < 0.05, "{got}");
			assert!((depth(moved) - depth(p.position)).abs() < 1e-5 * camera.distance);
		}
		let p = Vec3::ONE;
		assert_eq!(camera.drag_point(p, Vec2::new(f32::NAN, 0.0), size), p);
		assert_eq!(camera.drag_point(p, Vec2::ONE, Vec2::ZERO), p);
		let behind = camera.eye() - forward;
		assert_eq!(camera.drag_point(behind, Vec2::ONE, size), behind);
	}

	#[test]
	fn framing_turns_on_the_selection_and_keeps_the_rest_of_the_view() {
		let points = cloud();
		let mut camera = Camera::fit(&points);
		camera.orbit(Vec2::new(-120.0, 75.0));
		let framed = camera.framed(&points, &[0, 2, 99]);
		assert_eq!(framed.rotation, camera.rotation);
		assert_eq!(
			(framed.center, framed.radius, framed.fit),
			(camera.center, camera.radius, camera.fit)
		);
		assert!(framed.distance < camera.distance);
		for size in [Vec2::new(800.0, 500.0), Vec2::new(300.0, 900.0)] {
			let view = framed.view(size);
			for p in [points[0], points[2]] {
				for axis in [Vec3::X, Vec3::Y, Vec3::Z] {
					for side in [-1.0, 1.0] {
						let q = p.position + framed.rotation * axis * side * p.radius;
						let n = ndc(&view, q);
						assert!(n.x.abs() <= 1.0 && n.y.abs() <= 1.0, "{q} at {n} in {size}");
						assert!((0.0..=1.0).contains(&n.z), "{q} depth {n}");
					}
				}
			}
		}
		assert_eq!(camera.framed(&points, &[]), camera);
		assert_eq!(camera.framed(&points, &[7]), camera);
	}

	#[test]
	fn framing_a_tiny_star_keeps_it_drawn_and_pickable() {
		let size = Vec2::new(800.0, 500.0);
		let points = [star(5.0, 5.0, 5.0, 1e-4), point(-50.0, 0.0, 0.0, 10.0)];
		let mut camera = Camera::fit(&points);
		camera.orbit(Vec2::new(30.0, 20.0));
		let framed = camera.framed(&points, &[0]);
		assert!(framed.distance >= framed.fit / ZOOM_RANGE.0 * (1.0 - 1e-6));
		let n = ndc(&framed.view(size), points[0].position);
		assert!(n.x.abs() < 1e-3 && n.y.abs() < 1e-3 && (0.0..=1.0).contains(&n.z), "{n}");
		assert_eq!(framed.pick(&points, &named(2), size * 0.5, size), Some(0));
	}

	#[test]
	fn marks_land_where_the_view_draws_them() {
		let points = cloud();
		let mut camera = Camera::fit(&points);
		camera.orbit(Vec2::new(70.0, -40.0));
		let size = Vec2::new(800.0, 500.0);
		let view = camera.view(size);
		for p in &points {
			let mark = camera.mark(p, size).unwrap();
			assert!(mark.at.distance(px(&view, p.position, size)) < 1e-2, "{mark:?}");
			// A radius across the view spans the drawn radius.
			let rim = p.position + camera.rotation * Vec3::X * p.radius;
			let drawn = px(&view, rim, size).distance(mark.at);
			assert!((drawn - mark.radius).abs() <= 0.05 * mark.radius + 1e-3, "{drawn} {mark:?}");
			assert_eq!(mark.body, p.radius);
		}
		// At or behind the eye: not drawn.
		let eye = camera.eye();
		assert_eq!(camera.screen(eye + camera.rotation * Vec3::Z, size), None);
		assert_eq!(camera.mark(&point(eye.x, eye.y, eye.z, 0.1), size), None);
		let s = star(0.0, 0.0, 0.0, 0.001);
		let tiny = camera.mark(&s, size).unwrap();
		assert_eq!(tiny.body, 0.0);
		assert!(tiny.radius >= STAR_BODY * STAR_DIAMETER.0 * 0.5 - 1e-6);
		camera.zoom(4.0, size * 0.5, size);
		assert!((camera.zoom_ratio() - 4.0).abs() < 1e-4);
	}

	#[test]
	fn constellation_fit_uses_point_centers_and_original_radius_floor() {
		let points = [point(-3.0, 0.0, 0.0, 100.0), point(3.0, 0.0, 0.0, 100.0)];
		let fitted = Camera::fit_constellation(&points);
		assert_eq!(fitted.target, Vec3::ZERO);
		assert_eq!(fitted.radius, 20.0);
		assert_eq!(fitted.distance, 20.0 / (FOV * 0.5).sin());
		let points = [point(-30.0, 0.0, 0.0, 100.0), point(30.0, 0.0, 0.0, 100.0)];
		let fitted = Camera::fit_constellation(&points);
		assert_eq!(fitted.radius, 30.0);
		assert_eq!(fitted.distance, 30.0 / (FOV * 0.5).sin());
	}

	#[test]
	fn interpolation_runs_from_one_view_to_the_other() {
		let points = cloud();
		let home = Camera::fit(&points);
		let focus = home.framed(&points, &[1]);
		for (t, end) in [(0.0, home), (f32::NAN, home), (1.0, focus), (3.0, focus)] {
			assert_eq!(home.interpolate(focus, t), end, "{t}");
		}
		let mid = home.interpolate(focus, 0.5);
		assert_eq!(mid.rotation, home.rotation);
		assert!(
			(mid.distance - (home.distance * focus.distance).sqrt()).abs() < 1e-4 * home.distance
		);
		assert!(mid.target.distance((home.target + focus.target) * 0.5) < 1e-5);
		// A turned destination: halfway along the arc, still a pure rotation.
		let mut turned = focus;
		turned.orbit(Vec2::new(200.0, -90.0));
		let mid = home.interpolate(turned, 0.5);
		let whole = home.rotation.angle_between(turned.rotation);
		assert!((home.rotation.angle_between(mid.rotation) - whole * 0.5).abs() < 1e-3);
		assert!((mid.rotation.angle_between(turned.rotation) - whole * 0.5).abs() < 1e-3);
		assert!((mid.rotation.length() - 1.0).abs() < 1e-6);
	}
}
