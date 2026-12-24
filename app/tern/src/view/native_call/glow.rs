//! The microphone sends a level about every 80 ms, and none while it holds
//! steady. Read the recent levels progressively further back in time from the
//! middle to either edge, so a syllable travels out rather than blinking off.

use stencil_math::{Affine2, Vec2};
use stencil_ui::{PaintCx, Painted, VarColor, css::Property, gfx};

#[derive(Default)]
pub(super) struct Glow {
	// Newest first, enough for both crests and the rise of the oldest sample.
	samples: [(f64, f32); 12],
	stopped: Option<f64>,
	second:  VarColor,
	live:    VarColor,
}

impl Glow {
	pub(super) fn hear(&mut self, now: f64, level: f32) {
		if self.stopped.take().is_some() {
			self.samples.fill((0.0, 0.0));
		}
		if self.samples[0].1 != level {
			self.samples.rotate_right(1);
			self.samples[0] = (now, level);
		}
	}

	pub(super) fn stop(&mut self, now: f64) {
		// Hold the last shape while the whole light fades out together.
		self.stopped = Some(now);
	}

	fn level(&self, at: f64) -> f32 {
		for pair in self.samples.windows(2) {
			let (since, target) = pair[0];
			if at >= since {
				let t = ((at - since) / 80.0).min(1.0) as f32;
				let from = pair[1].1;
				return from + (target - from) * t * t * (3.0 - 2.0 * t);
			}
		}
		0.0
	}
}

impl Painted for Glow {
	fn paint(&mut self, cx: &mut PaintCx<'_>) {
		let r = cx.content.raw();
		if cx.doc.reduced_motion || !cx.in_view(cx.content) || r.w <= 0.0 || r.h <= 0.0 {
			return;
		}
		let now = self.stopped.unwrap_or(cx.now);
		let (since, latest) = self.samples[0];
		if latest == 0.0 && now >= since + 800.0 {
			return;
		}
		let accent = cx.style.color(Property::Color);
		self.second.sync(cx.style, "--a1");
		self.live.sync(cx.style, "--live");
		let second = self.second.get(accent);
		let live = self.live.get(accent);
		let bottom = Vec2::new(r.x, r.y + r.h);
		let end = bottom + Vec2::new(r.w, 0.0);
		let paint = |alpha| {
			gfx::Paint::Gradient(gfx::Gradient::new(
				gfx::GradientGeometry::Linear { start: bottom, end },
				[
					gfx::Stop { offset: 0.0, color: second.fade(0.0) },
					gfx::Stop { offset: 0.24, color: second.fade(alpha) },
					gfx::Stop { offset: 0.5, color: accent.fade(alpha) },
					gfx::Stop { offset: 0.76, color: live.fade(alpha) },
					gfx::Stop { offset: 1.0, color: live.fade(0.0) },
				],
			))
		};
		// Each crest meets the bottom at both ends, closing its fill below it.
		for (delay, depth, alpha) in [(110.0, 0.62, 0.48), (0.0, 1.0, 0.92)] {
			let mut curve = gfx::PathBuilder::with_capacity(66);
			curve.move_to(bottom);
			let mut previous = bottom;
			for i in 1..=64u16 {
				let x = f32::from(i) / 64.0;
				let distance = (2.0 * x - 1.0).abs();
				let at = now - delay - f64::from(distance) * 600.0;
				let ripple = 0.68 + 0.32 * ((at * 0.023) as f32 + x * 5.0).sin();
				let height =
					depth * (1.0 - distance * distance) * (0.035 + self.level(at) * ripple * 0.46);
				let point = bottom + Vec2::new(x * r.w, -height * r.h);
				curve.quad_to(previous, previous.midpoint(point));
				previous = point;
			}
			curve.line_to(end);
			if let Some(path) = curve.finish() {
				cx.scene.fill_path(
					&path,
					gfx::FillRule::NonZero,
					Affine2::IDENTITY,
					&paint(alpha * 0.3),
				);
				let stroke = gfx::StrokeStyle { width: 1.5, ..Default::default() };
				cx.scene
					.stroke_path(&path, &stroke, Affine2::IDENTITY, &paint(alpha));
			}
		}
		if self.stopped.is_none() {
			cx.request_frame_at(cx.now + 1000.0 / 60.0);
		}
	}
}

#[test]
fn a_syllable_travels_through_a_pause_but_not_into_the_next_turn() {
	let mut glow = Glow::default();
	glow.hear(1000.0, 0.9);
	glow.hear(1080.0, 0.1);
	glow.hear(1160.0, 0.1);
	let now = 1380.0;
	assert!(glow.level(now) < 0.2);
	assert!(glow.level(now - 300.0) > 0.8);
	assert_eq!(glow.level(now - 600.0), 0.0);
	glow.stop(now);
	glow.hear(now + 80.0, 0.4);
	assert_eq!(glow.level(now - 300.0), 0.0);
}
