//! Camera commands are edges, not poses: rendering a new scene never replays
//! the last command.
use super::*;

/// A directed move, scoped to a viewport.
#[derive(Debug)]
pub struct CameraCue {
	/// Change this number to trigger another move.
	pub seq:      u32,
	/// Flight time in milliseconds; zero snaps to the destination.
	pub duration: f32,
	/// Destination of the move.
	pub action:   CameraAction,
}

/// Navigation independent of selection and input focus.
#[derive(Debug)]
pub enum CameraAction {
	/// Enclose the named markers, retaining the viewer's orientation.
	Frame {
		/// Unique marker ids.
		points:  Vec<String>,
		/// Distance relative to a tight fit.
		padding: f32,
		/// Continue tracking the markers after arrival.
		follow:  bool,
	},
	/// Follow one marker without changing distance or orientation.
	Track { point: String },
	/// Return to the view before the last frame command.
	Back,
	/// Clear history and fit the whole scene.
	Home,
}

pub(super) struct Target {
	pub indices: Vec<usize>,
	pub padding: f32,
	pub follow:  bool,
	pub track:   bool,
}

impl Target {
	pub(super) fn remap(
		&self,
		ids: &[Option<String>],
		named: &HashMap<&str, usize>,
	) -> Option<Self> {
		let mut indices = self
			.indices
			.iter()
			.map(|&i| named.get(ids[i].as_deref()?).copied())
			.collect::<Option<Vec<_>>>()?;
		indices.sort_unstable();
		Some(Self { indices, ..*self })
	}
}

pub(super) enum Command {
	Frame(Target, f32),
	Back(f32),
	Home(f32),
}

impl CameraCue {
	pub(super) fn resolve(&self, named: &HashMap<&str, usize>) -> Option<Command> {
		if !(1..=i32::MAX as u32).contains(&self.seq) || !(0.0..=5000.0).contains(&self.duration) {
			return None;
		}
		Some(match &self.action {
			CameraAction::Home => Command::Home(self.duration),
			CameraAction::Back => Command::Back(self.duration),
			CameraAction::Track { point } => Command::Frame(
				Target {
					indices: vec![*named.get(point.as_str())?],
					padding: 1.0,
					follow:  true,
					track:   true,
				},
				self.duration,
			),
			CameraAction::Frame { points, padding, follow } => {
				if !(1..=8192).contains(&points.len()) || !(1.0..=12.0).contains(padding) {
					return None;
				}
				let mut indices = points
					.iter()
					.map(|id| named.get(id.as_str()).copied())
					.collect::<Option<Vec<_>>>()?;
				indices.sort_unstable();
				if indices.windows(2).any(|pair| pair[0] == pair[1]) {
					return None;
				}
				Command::Frame(
					Target { indices, padding: *padding, follow: *follow, track: false },
					self.duration,
				)
			},
		})
	}
}

pub(super) struct Flight {
	from:     Camera,
	to:       Camera,
	start:    f64,
	duration: f32,
}

impl Flight {
	pub(super) fn opening(from: Camera, to: Camera, start: f64) -> Self {
		Self { from, to, start, duration: 720.0 }
	}
}

impl Viewport {
	pub(super) fn advance(&mut self, now: f64, reduced: bool) -> bool {
		let moving = self.simulate(now, reduced);
		if self.pilot.active() {
			self.pilot.advance(&mut self.camera, now);
			return true;
		}
		self.step(now, reduced) || moving
	}

	pub(super) fn step(&mut self, now: f64, reduced: bool) -> bool {
		if self.drag.is_some() && self.target.as_ref().is_some_and(|t| t.track) {
			return self.kinetic_step(now, reduced);
		}
		let goal = self
			.target
			.as_ref()
			.filter(|t| t.follow || self.flight.is_some())
			.map(|t| {
				if t.track {
					self
						.camera
						.tracked(self.scene.points[t.indices[0]].position)
				} else {
					self
						.camera
						.framed(&self.scene.points, &t.indices)
						.padded(t.padding)
				}
			});
		let Some(flight) = &self.flight else {
			if let Some(to) = goal {
				if let Some(t) = self.target.as_ref().filter(|t| t.track) {
					let index = t.indices[0];
					let moving = self.kinetic_step(now, reduced);
					self.camera = self.camera.tracked(self.scene.points[index].position);
					return moving;
				}
				self.camera = to;
				return false;
			}
			return self.kinetic_step(now, reduced);
		};
		let mut to = goal.unwrap_or(if self.moved { flight.to } else { self.home });
		to.update_bounds(self.home);
		let elapsed = (now - flight.start).max(0.0) as f32;
		if reduced || elapsed >= flight.duration {
			self.camera = to;
			self.flight = None;
			return false;
		}
		self.camera = if !self.moved && self.scene.constellation.is_some() {
			flight
				.from
				.interpolate(to, 1.0 - 0.88f32.powf(elapsed * 0.06))
		} else if self.target.as_ref().is_some_and(|t| t.track) {
			let t = elapsed / flight.duration;
			let u = t * t * t * (10.0 + t * (6.0 * t - 15.0));
			flight.from.interpolate(to, u)
		} else {
			flight.from.travel(to, elapsed / flight.duration)
		};
		self.camera.update_bounds(self.home);
		true
	}

	pub(super) fn direct(&mut self, command: Command, now: f64, reduced: bool) {
		self.pilot = Default::default();
		let (to, moved, target, duration) = match command {
			Command::Frame(target, ms) => {
				if self.history.len() == 32 {
					self.history.remove(0);
				}
				self.history.push((self.camera, self.moved));
				(self.camera, true, Some(target), ms)
			},
			Command::Back(ms) => {
				let Some((pose, moved)) = self.history.pop() else {
					return;
				};
				(pose, moved, None, ms)
			},
			Command::Home(ms) => {
				self.history.clear();
				(self.home, false, None, ms)
			},
		};
		if let Some(k) = &mut self.kinetics {
			k.interrupt();
		}
		self.dirty |= self.hover.take().is_some();
		self.target = target;
		self.moved = moved;
		self.flight = Some(Flight { from: self.camera, to, start: now, duration });
		self.step(now, reduced);
	}
}
