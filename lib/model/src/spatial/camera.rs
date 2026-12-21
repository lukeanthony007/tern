//! [`Camera`]: the spatial viewport's perspective camera, turning freely
//! about a target, panning in the target's plane and zooming toward the
//! pointer.
//!
//! The turn is made about the camera's own right and up axes and applied to
//! its orientation, never read back as angles, so there is no pole: a drag
//! can carry the view over the top and all the way round, any number of
//! times, and what is up on screen stays up on screen.

use stencil_color::Rgba;
use stencil_math::{DVec3, Mat4, Quat, Vec2, Vec3, camera::rh::proj::directx::perspective};
use stencil_mesh::orbit::{RADIANS_PER_PX, vertical_fov};

use super::Point;
use crate::ModelView;

/// Field of view across the viewport's narrower axis, radians.
const FOV: f32 = 50.0 * std::f32::consts::PI / 180.0;
/// Room left around the fitted points, as a share of their radius.
const FIT_MARGIN: f32 = 1.05;
/// How much nearer (first) and farther (second) than the fit the camera may
/// go: the fit distance over these.
const ZOOM_RANGE: (f32, f32) = (1000.0, 0.02);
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
		let finite = || points.iter().filter(|p| p.position.is_finite());
		let mut min = DVec3::splat(f64::INFINITY);
		let mut max = DVec3::splat(f64::NEG_INFINITY);
		for p in finite() {
			let q = p.position.as_dvec3();
			min = min.min(q);
			max = max.max(q);
		}
		let center = if min.x <= max.x {
			(min + max) * 0.5
		} else {
			DVec3::ZERO
		};
		let reach = finite()
			.map(|p| {
				let r = if p.radius.is_finite() {
					p.radius.max(0.0)
				} else {
					0.0
				};
				(p.position.as_dvec3() - center).length() + f64::from(r)
			})
			.fold(0.0, f64::max);
		let floor = center.abs().max_element() * MIN_RELATIVE_RADIUS;
		let radius = if reach > 0.0 {
			reach.max(floor).min(MAX_RADIUS)
		} else {
			floor.max(1.0)
		};
		#[expect(clippy::cast_possible_truncation, reason = "radius within MAX_RADIUS")]
		let radius = radius as f32;
		let center = center.as_vec3();
		let fit = radius * FIT_MARGIN / (FOV * 0.5).sin();
		Self { target: center, rotation: Quat::IDENTITY, distance: fit, fit, center, radius }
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
		let eye = self.eye();
		let view = Mat4::from_quat(self.rotation.conjugate()) * Mat4::from_translation(-eye);
		let forward = self.rotation * Vec3::NEG_Z;
		let depth = (self.center - eye).dot(forward);
		let near = (depth - self.radius).max(self.distance * NEAR_SHARE);
		let far = (depth + self.radius).max(near * 2.0);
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

	/// The eye's position.
	fn eye(&self) -> Vec3 {
		self.target + self.rotation * Vec3::Z * self.distance
	}

	/// World units per CSS px in the target's plane for a viewport `size`;
	/// None when `size` is not a usable viewport.
	fn per_px(&self, size: Vec2) -> Option<f32> {
		let usable = size.is_finite() && size.x > 0.0 && size.y > 0.0;
		usable.then(|| 2.0 * self.distance * (vertical_fov(FOV, aspect(size)) * 0.5).tan() / size.y)
	}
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
}
