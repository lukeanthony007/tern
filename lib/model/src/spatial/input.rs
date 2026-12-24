//! Pointer capture owns a drag from press to release. Picking uses
//! pane-local pixels, never the window origin or the device scale.

use stencil_ui::PointerType;

use super::*;

/// Typed notifications sent up through the document. Moves commit on release.
#[derive(Clone, Debug, PartialEq)]
pub enum Interaction {
	/// Entered a marker or left it for empty space.
	Hover(Option<String>),
	/// The clicked marker, the entire new selection and whether this was a
	/// toggle.
	Select(Option<String>, Vec<String>, bool),
	/// The marker's new world coordinates.
	Move(String, Vec3),
	/// The selected ids and their new common pin state.
	Pin(Vec<String>, bool),
	/// Focused marker and framed group; an empty group returns to a prior view.
	Focus(Option<String>, Vec<String>),
	/// Repeated focus without adding a history entry.
	Refocus(Option<String>, Vec<String>),
	/// Returned to the fitted scene, clearing history.
	Home,
}

#[derive(Clone, Copy)]
pub(super) enum Gesture {
	Pan,
	Orbit,
	Zoom,
	Marker(usize, Vec3),
}

#[derive(Clone, Copy)]
pub(super) struct Drag {
	gesture: Gesture,
	start:   Vec2,
	last:    Vec2,
	moved:   bool,
	toggle:  bool,
	buttons: u8,
	pointer: u32,
	clicks:  u32,
}

/// Held movement keys belong to the focused viewport, not the panel worker.
/// Integrate elapsed time rather than operating-system key repeats.
#[derive(Default)]
pub(super) struct Pilot {
	keys: u8,
	last: f64,
	fast: bool,
}

impl Pilot {
	const A: u8 = 2;
	const D: u8 = 8;
	const S: u8 = 4;
	const W: u8 = 1;

	fn key(ev: &Event) -> u8 {
		match ev.key_press().map(|p| p.latin_key().lowercase()) {
			Some(Key::Char('w')) => Self::W,
			Some(Key::Char('a')) => Self::A,
			Some(Key::Char('s')) => Self::S,
			Some(Key::Char('d')) => Self::D,
			_ => 0,
		}
	}

	pub(super) fn active(&self) -> bool {
		self.keys != 0
	}

	pub(super) fn advance(&mut self, camera: &mut Camera, now: f64) {
		let dt = (now - self.last).clamp(0., 100.) as f32 * 0.001;
		self.last = now;
		if dt == 0. || !self.active() {
			return;
		}
		let held = |bit| f32::from(u8::from(self.keys & bit != 0));
		let local = Vec3::new(held(Self::D) - held(Self::A), 0., held(Self::S) - held(Self::W));
		camera.fly(local.normalize_or_zero(), if self.fast { dt * 3. } else { dt });
	}
}

const PAN: u8 = 1;
const TURN: u8 = 2;
const DOLLY: u8 = 4;

// Native relative motion and ordinary drags use the same window-point scale.
fn steer(camera: &mut Camera, delta: Vec2, size: Vec2, buttons: u8, flying: bool) {
	if buttons & PAN != 0 {
		camera.pan(delta, size);
	}
	if buttons & TURN != 0 {
		// One viewport height of travel is a complete turn.
		let turn =
			delta * (std::f32::consts::TAU / (size.y.max(1.) * stencil_mesh::orbit::RADIANS_PER_PX));
		if flying {
			camera.look(turn);
		} else {
			camera.orbit(turn);
		}
	}
	if buttons & DOLLY != 0 {
		camera.zoom((-delta.y * 0.005).exp().clamp(0.1, 10.0), size * 0.5, size);
	}
}

fn button_mask(button: PointerButton) -> u8 {
	match button {
		PointerButton::Primary => PAN,
		PointerButton::Secondary => TURN,
		PointerButton::Auxiliary => DOLLY,
		_ => 0,
	}
}

impl Drag {
	pub(super) fn marker(self) -> Option<usize> {
		match self.gesture {
			Gesture::Marker(i, _) => Some(i),
			_ => None,
		}
	}
}

impl Viewport {
	fn names(&self) -> Vec<String> {
		self
			.selected
			.iter()
			.filter_map(|&i| self.scene.ids[i].clone())
			.collect()
	}

	fn pick(&self, at: Vec2, size: Vec2, touch: bool) -> Option<usize> {
		if self.scene.ids.is_empty() {
			return None;
		}
		if touch {
			self
				.camera
				.pick_touch(&self.scene.points, &self.scene.ids, at, size)
		} else {
			self
				.camera
				.pick(&self.scene.points, &self.scene.ids, at, size)
		}
	}

	fn hover(&mut self, hit: Option<usize>) -> Option<Interaction> {
		if self.hover == hit {
			return None;
		}
		self.hover = hit;
		self.dirty = true;
		Some(Interaction::Hover(hit.and_then(|i| self.scene.ids[i].clone())))
	}

	fn select(&mut self, hit: Option<usize>, toggle: bool) -> Option<Interaction> {
		if !toggle {
			if self.selected.len() == usize::from(hit.is_some())
				&& self.selected.first().copied() == hit
			{
				return None;
			}
			self.selected.clear();
		}
		if let Some(i) = hit {
			if !self.selected.insert(i) && toggle {
				self.selected.remove(&i);
			}
		}
		self.dirty = true;
		if self
			.target
			.as_ref()
			.is_some_and(|t| t.track && !self.selected.contains(&t.indices[0]))
		{
			self.target = None;
			self.flight = None;
		}
		Some(Interaction::Select(hit.and_then(|i| self.scene.ids[i].clone()), self.names(), toggle))
	}

	fn frame(&mut self, hit: Option<usize>, now: f64, reduced: bool) -> Interaction {
		let indices = if let Some(i) = hit {
			vec![i]
		} else {
			self.selected.iter().copied().collect()
		};
		let item = hit.and_then(|i| self.scene.ids[i].clone());
		let names = indices
			.iter()
			.filter_map(|&i| self.scene.ids[i].clone())
			.collect();
		if self
			.target
			.as_ref()
			.is_some_and(|t| !t.track && t.indices == indices)
		{
			return Interaction::Refocus(item, names);
		}
		let target = travel::Target { indices, padding: 1.0, follow: false, track: false };
		self.direct(travel::Command::Frame(target, 320.0), now, reduced);
		Interaction::Focus(item, names)
	}

	pub(super) fn position(&mut self, i: usize, pos: Vec3) {
		if !pos.is_finite() || pos.abs().max_element() > 1e6 {
			return;
		}
		self.scene.points[i].position = pos;
		if let Some(layout) = &mut self.layout {
			layout.wake();
		} else {
			self.displaced.insert(i);
		}
		self.dirty = true;
	}

	fn cancel(&mut self) {
		if let Some(k) = &mut self.kinetics {
			k.interrupt();
		}
		if let Some(Drag { gesture: Gesture::Marker(i, pos), moved: true, .. }) = self.drag.take() {
			self.position(i, pos);
		}
	}

	fn handle(&mut self, ev: &Event, at: Vec2, size: Vec2, reduced: bool) -> Option<Interaction> {
		use EventKind as E;
		let touch = ev.pointer.kind == PointerType::Touch;
		let mut pan = Vec2::ZERO;
		let mut zoom = 1.0;
		let mut orbit = false;
		let mut anchor = at;
		let mut reset = false;
		match ev.kind {
			E::PointerDown => {
				if let Some(drag) = self.drag.as_mut() {
					if self.scene.constellation.is_some() && drag.marker().is_none() {
						drag.buttons |= button_mask(ev.button);
						drag.last = at;
					}
					return None;
				}
				if let Some(k) = &mut self.kinetics {
					k.begin(at, ev.time);
				}
				let gesture = if ev.button == PointerButton::Auxiliary {
					Gesture::Zoom
				} else if ev.button == PointerButton::Secondary || ev.mods.shift {
					Gesture::Orbit
				} else if let Some(i) = self.pick(at, size, touch) {
					Gesture::Marker(i, self.scene.points[i].position)
				} else if touch && self.scene.constellation.is_some() {
					Gesture::Orbit
				} else {
					Gesture::Pan
				};
				if matches!(gesture, Gesture::Marker(..)) {
					self.pilot = Pilot::default();
				}
				self.drag = Some(Drag {
					gesture,
					start: at,
					last: at,
					moved: false,
					toggle: ev.mods.primary || ev.mods.secondary,
					buttons: button_mask(ev.button),
					pointer: ev.pointer.id,
					clicks: ev.clicks,
				});
				return None;
			},
			E::PointerMove => {
				let Some(drag) = self.drag.as_mut() else {
					return self.hover(self.pick(at, size, touch));
				};
				let slop = if touch { 8.0 } else { 3.0 };
				if !drag.moved && (at - drag.start).length() < slop {
					return None;
				}
				if let Some(k) = &mut self.kinetics {
					k.sample(at, ev.time);
				}
				drag.moved = true;
				pan = at - drag.last;
				drag.last = at;
				self.flight = None;
				if self.scene.constellation.is_some() && drag.marker().is_none() {
					let mut buttons = drag.buttons;
					if touch {
						buttons = TURN;
					} else if matches!(drag.gesture, Gesture::Orbit) && ev.mods.shift {
						buttons = (buttons & !PAN) | TURN;
					}
					if buttons & PAN != 0 || !self.target.as_ref().is_some_and(|t| t.track) {
						self.target = None;
					}
					self.moved = true;
					let flying = self.pilot.active();
					let camera = if !flying
						&& !touch
						&& !reduced
						&& self.scene.motion.is_none()
						&& let Some(k) = &mut self.kinetics
					{
						k.destination(self.camera, ev.time)
					} else {
						&mut self.camera
					};
					steer(camera, pan, size, buttons, flying);
					return self.hover(None);
				}
				match drag.gesture {
					Gesture::Marker(i, start) => {
						if !self.target.as_ref().is_some_and(|t| t.track) {
							self.target = None;
						}
						let delta = at - drag.start;
						if let (Some(k), Some(m)) = (&mut self.kinetics, self.scene.motion)
							&& m.elasticity > 0.0
							&& !reduced
						{
							k.follow(i, start, delta, size, ev.time);
						} else {
							if let Some(k) = &mut self.kinetics {
								k.interrupt();
							}
							self.position(i, self.camera.drag_point(start, delta, size));
						}
						return self.hover(Some(i));
					},
					Gesture::Orbit => orbit = true,
					Gesture::Zoom => {
						zoom = (pan.y * 0.01).exp().clamp(0.1, 10.0);
						pan = Vec2::ZERO;
						anchor = size * 0.5;
					},
					Gesture::Pan => {},
				}
			},
			E::PointerUp => {
				let drag = self.drag.as_mut()?;
				drag.buttons &= !button_mask(ev.button);
				if drag.buttons != 0 {
					return None;
				}
				let drag = self.drag.take()?;
				// The first tap already started moving the star toward the center.
				// Keep its selection for DblClick, even if it left the fingertip.
				if touch && drag.clicks == 2 && !drag.moved && self.scene.constellation.is_some() {
					return None;
				}
				match drag.gesture {
					Gesture::Marker(i, origin) if drag.moved => {
						if let (Some(k), Some(m)) = (&mut self.kinetics, self.scene.motion) {
							let speed = k.velocity(ev.time);
							k.interrupt();
							let delta = at - drag.start;
							let snap = speed == Vec2::ZERO && delta.length() <= m.snap;
							let drop = if snap {
								origin
							} else {
								self.camera.drag_point(origin, delta, size)
							};
							self.position(i, drop);
							if let Some(layout) = &mut self.layout {
								let v = if reduced { Vec2::ZERO } else { speed * m.throw };
								layout.release(i, self.camera.drag_point(origin, v, size) - origin);
							}
						} else if let Some(layout) = &mut self.layout {
							layout.wake();
						}
						self.home = Camera::for_scene(&self.scene);
						self.camera.update_bounds(self.home);
						self.moved = true;
						return Some(Interaction::Move(
							self.scene.ids[i].clone()?,
							self.scene.points[i].position,
						));
					},
					Gesture::Marker(i, _) => {
						let action = self.select(Some(i), drag.toggle);
						if touch && self.scene.constellation.is_some() && !drag.toggle {
							let target = travel::Target {
								indices: vec![i],
								padding: 1.0,
								follow:  true,
								track:   true,
							};
							self.direct(travel::Command::Frame(target, 320.0), ev.time, reduced);
						}
						return action;
					},
					Gesture::Pan if !drag.moved => return self.select(None, false),
					Gesture::Orbit if touch && !drag.moved => return self.select(None, false),
					_ => {
						if drag.moved
							&& !reduced
							&& !matches!(drag.gesture, Gesture::Zoom)
							&& let (Some(k), Some(m)) = (&mut self.kinetics, self.scene.motion)
							&& m.inertia > 0.0
						{
							k.coast(
								self.camera,
								matches!(drag.gesture, Gesture::Orbit),
								size,
								ev.time,
								m.inertia,
							);
							return self.hover(None);
						}
						// A camera drag ending over a star isn't a hover gesture.
						if drag.moved && self.scene.constellation.is_some() {
							return self.hover(None);
						}
						return self.hover(self.pick(at, size, touch));
					},
				}
			},
			E::PointerCancel | E::LostPointerCapture => {
				self.cancel();
				return self.hover(None);
			},
			E::PointerLeave => return self.hover(None),
			E::Wheel => {
				let rate = if self.scene.constellation.is_some() {
					0.0015
				} else {
					0.002
				};
				zoom = (-ev.delta.y * rate).exp().clamp(0.1, 10.0);
				if !ev.precise
					&& !reduced
					&& let (Some(k), Some(m)) = (&mut self.kinetics, self.scene.motion)
					&& m.inertia > 0.0
				{
					self.flight = None;
					if !self.target.as_ref().is_some_and(|t| t.track) {
						self.target = None;
					}
					self.moved = true;
					let anchor = if self.target.as_ref().is_some_and(|t| t.track) {
						size * 0.5
					} else {
						at
					};
					k.wheel(&mut self.camera, zoom, anchor, size, ev.time, m.inertia);
					return self.hover(None);
				}
				if self.scene.motion.is_some()
					&& let Some(k) = &mut self.kinetics
				{
					k.interrupt();
				}
			},
			E::Magnify | E::Rotate if self.scene.constellation.is_some() => {
				// The stock touch arena cancels the first press before Began.
				// Never ease these samples or let a completed pinch replay a
				// pending mouse destination, marker throw or camera coast.
				if let Some(k) = &mut self.kinetics {
					k.interrupt();
				}
				if matches!(ev.phase, ScrollPhase::Ended | ScrollPhase::Canceled) {
					return None;
				}
				self.flight = None;
				self.target = None;
				if ev.kind == E::Magnify && ev.scale != 1.0 {
					self.camera.zoom(ev.scale, at, size);
					self.moved = true;
				} else if ev.kind == E::Rotate && ev.rotation != 0.0 {
					self.camera.rotate(ev.rotation, at, size);
					self.moved = true;
				}
				return self.hover(None);
			},
			E::Magnify => {
				if self.scene.motion.is_some()
					&& let Some(k) = &mut self.kinetics
				{
					k.interrupt();
				}
				zoom = ev.scale;
			},
			E::DblClick | E::SmartMagnify => {
				if let Some(k) = &mut self.kinetics {
					k.interrupt();
				}
				if touch && self.scene.constellation.is_some() {
					if self.selected.is_empty() {
						self.direct(travel::Command::Home(320.0), ev.time, reduced);
						return Some(Interaction::Home);
					}
					return Some(self.frame(None, ev.time, reduced));
				}
				if let Some(i) = self.pick(at, size, touch) {
					if self.scene.constellation.is_some() {
						let id = self.scene.ids[i].clone();
						return Some(Interaction::Refocus(id.clone(), id.into_iter().collect()));
					}
					return Some(self.frame(Some(i), ev.time, reduced));
				}
				reset = true;
			},
			E::KeyDown => {
				if let Some(k) = &mut self.kinetics {
					k.interrupt();
				}
				anchor = size * 0.5;
				orbit = ev.mods.shift;
				match ev.key_press()?.latin_key() {
					Key::Char('0') | Key::Home => reset = true,
					Key::Escape => {
						if self.drag.is_some() {
							self.cancel();
							return self.hover(None);
						}
						if !self.history.is_empty() {
							self.direct(travel::Command::Back(320.0), ev.time, reduced);
							return Some(Interaction::Focus(None, vec![]));
						}
						return self.select(None, false);
					},
					Key::Char('p' | 'P') => {
						let pinned = self.layout.as_mut()?.toggle(&self.selected);
						return Some(Interaction::Pin(self.names(), pinned));
					},
					Key::Char('f' | 'F') if !self.selected.is_empty() => {
						return Some(self.frame(None, ev.time, reduced));
					},
					Key::Left | Key::Char('a') => pan.x = 32.0,
					Key::Right | Key::Char('d') => pan.x = -32.0,
					Key::Up | Key::Char('w') => pan.y = 32.0,
					Key::Down | Key::Char('s') => pan.y = -32.0,
					Key::Char('=' | '+') => zoom = 1.2,
					Key::Char('-') => zoom = 1.0 / 1.2,
					_ => return None,
				}
			},
			_ => return None,
		}
		self.flight = None;
		let tracking = self.target.as_ref().is_some_and(|t| t.track);
		if !tracking || (zoom == 1.0 && !orbit && pan != Vec2::ZERO) {
			self.target = None;
		}
		if tracking && zoom != 1.0 {
			anchor = size * 0.5;
		}
		if reset {
			self.direct(travel::Command::Home(0.0), ev.time, reduced);
			return (!self.scene.ids.is_empty()).then_some(Interaction::Home);
		}
		self.moved = true;
		let camera = if !self.pilot.active()
			&& !reduced
			&& self.scene.constellation.is_some()
			&& self.scene.motion.is_none()
			&& matches!(ev.kind, E::Wheel | E::Magnify)
			&& let Some(k) = &mut self.kinetics
		{
			k.destination(self.camera, ev.time)
		} else {
			&mut self.camera
		};
		if zoom != 1.0 {
			camera.zoom(zoom.clamp(0.1, 10.0), anchor, size);
		} else if orbit {
			camera.orbit(pan);
		} else {
			camera.pan(pan, size);
		}
		self.hover(None)
	}

	/// The focused viewport requesting native relative motion, if any.
	pub fn pointer_lock(doc: &Document) -> Option<NodeId> {
		let el = doc.focused()?;
		(doc.window_focused()
			&& doc.painted::<Self>(el)?.steering()
			&& doc.is_attached(el)
			&& doc.box_size(el).h > 0.)
			.then_some(el)
	}

	/// Native travel in window points. Leave the absolute drag anchor where
	/// the pointer was locked so returning to ordinary orbit has no jump.
	pub fn pointer_delta(doc: &mut Document, el: NodeId, dx: f32, dy: f32) {
		if Self::pointer_lock(doc) != Some(el) {
			return;
		}
		let bounds = doc.box_size(el);
		let size = Vec2::new(bounds.w, bounds.h);
		let mut v = doc.painted_mut::<Self>(el).unwrap();
		let drag = v.drag.as_mut().unwrap();
		drag.moved = true;
		let buttons = drag.buttons;
		steer(&mut v.camera, Vec2::new(dx, dy), size, buttons, true);
		drop(v);
		// Flight already projects labels on every frame, not every mouse report.
		doc.mark_paint(el);
	}

	/// The compositor revoked a lock. Require a fresh gesture to acquire it
	/// again.
	pub fn pointer_unlocked(doc: &mut Document, el: NodeId) {
		if !doc.contains(el) {
			return;
		}
		let Some(mut v) = doc.painted_mut::<Self>(el) else {
			return;
		};
		if !v.steering() {
			return;
		}
		v.cancel();
		v.pilot = Pilot::default();
		drop(v);
		doc.set_cursor(el, None);
		if doc.focused() == Some(el) {
			doc.release_pointer_capture();
		}
	}

	fn steering(&self) -> bool {
		self.pilot.active() && self.drag.is_some_and(|drag| drag.buttons & TURN != 0)
	}

	fn steering_cursor(doc: &mut Document, el: NodeId, hidden: bool) {
		doc.set_cursor(el, hidden.then_some(stencil_ui::Cursor::None));
		if hidden {
			// Window blur and scene replacement can stop flight without a key-up.
			doc.on_refresh(move |doc| {
				if !doc.contains(el) {
					return true;
				}
				if Self::pointer_lock(doc) == Some(el) {
					return false;
				}
				Self::pointer_unlocked(doc, el);
				doc.set_cursor(el, None);
				true
			});
		}
	}

	pub(super) fn input(doc: &mut Document, ev: &mut Event) {
		use EventKind as E;
		let el = ev.current;
		// A control in an anchor owns its own gestures and keyboard focus.
		if ev.target != el {
			return;
		}
		let Some(v) = doc.painted::<Self>(el) else {
			return;
		};
		let capture = v.drag.is_some();
		let steering = v.steering();
		if ev.kind == E::FocusOut {
			let active = v.pilot.active();
			drop(v);
			if steering {
				Self::pointer_unlocked(doc, el);
			} else if active {
				doc.painted_mut::<Self>(el).unwrap().pilot = Pilot::default();
			}
			return;
		}
		if steering && ev.kind == E::KeyDown && ev.key == Some(Key::Escape) {
			drop(v);
			Self::pointer_unlocked(doc, el);
			ev.prevent();
			ev.stop();
			return;
		}
		if matches!(ev.kind, E::KeyDown | E::KeyUp) && v.scene.constellation.is_some() {
			let down = ev.kind == E::KeyDown;
			let key = Pilot::key(ev);
			let held = v.pilot.keys & key != 0;
			let shift = v.pilot.active() && ev.key.and_then(Key::modifier).is_some_and(|m| m.shift);
			let start = down
				&& key != 0
				&& !v.scene.pass_keys
				&& !ev.mods.primary
				&& !ev.mods.secondary
				&& !ev.mods.alt
				&& v.drag.and_then(|drag| drag.marker()).is_none();
			if shift || held || start {
				drop(v);
				if !shift {
					ev.prevent();
					ev.stop();
				}
				if down && held {
					return;
				}
				let mut v = doc.painted_mut::<Self>(el).unwrap();
				let view = &mut *v;
				view.pilot.advance(&mut view.camera, ev.time);
				if shift {
					view.pilot.fast = down;
					return;
				}
				if down {
					view.flight = None;
					view.target = None;
					view.moved = true;
					if let Some(k) = &mut view.kinetics {
						k.interrupt();
					}
					view.pilot.keys |= key;
				} else {
					view.pilot.keys &= !key;
				}
				view.pilot.fast = ev.mods.shift;
				let leave = view.hover(None);
				let now_steering = view.steering();
				drop(v);
				if steering != now_steering {
					Self::steering_cursor(doc, el, now_steering);
				}
				if let Some(action) = leave {
					doc.emit(el, action);
				}
				doc.mark_paint(el);
				Self::refresh_info(doc, el);
				return;
			}
		}
		if matches!(
			ev.kind,
			E::PointerDown | E::PointerMove | E::PointerUp | E::PointerCancel | E::LostPointerCapture
		) && v.drag.is_some_and(|drag| drag.pointer != ev.pointer.id)
		{
			return;
		}
		if !capture && v.scene.pass_keys && ev.kind == E::KeyDown {
			return;
		}
		if capture
			&& (ev.kind == E::KeyDown
				|| (v.scene.constellation.is_none() && matches!(ev.kind, E::Wheel | E::Magnify)))
			&& ev.key != Some(Key::Escape)
		{
			ev.prevent();
			ev.stop();
			return;
		}
		let passive = matches!(ev.kind, E::PointerMove | E::PointerLeave) && !capture;
		match ev.kind {
			E::PointerDown
				if matches!(
					ev.button,
					PointerButton::Primary | PointerButton::Secondary | PointerButton::Auxiliary
				) => {},
			E::PointerMove | E::PointerLeave if capture || !v.scene.ids.is_empty() => {},
			E::PointerUp | E::PointerCancel | E::LostPointerCapture if capture => {},
			E::Wheel if !ev.mods.primary && ev.delta.y != 0.0 => {},
			E::Magnify if ev.phase != ScrollPhase::None || v.scene.constellation.is_some() => {},
			E::Rotate if v.scene.constellation.is_some() => {},
			E::DblClick if ev.button == PointerButton::Primary => {},
			E::SmartMagnify => {},
			E::KeyDown if !ev.mods.primary && !ev.mods.secondary && !ev.mods.alt => {
				let Some(press) = ev.key_press() else { return };
				match press.latin_key() {
					Key::Char('p' | 'P') if v.layout.is_some() && !v.selected.is_empty() => {},
					Key::Char('f' | 'F') if !v.selected.is_empty() => {},
					Key::Escape if capture || !v.history.is_empty() || !v.selected.is_empty() => {},
					Key::Char('0' | 'a' | 'd' | 'w' | 's' | '=' | '+' | '-')
					| Key::Home
					| Key::Left
					| Key::Right
					| Key::Up
					| Key::Down => {},
					_ => return,
				}
			},
			_ => return,
		}
		drop(v);
		if !passive {
			ev.prevent();
			ev.stop();
		}
		if ev.kind == E::PointerDown {
			doc.focus(el);
			doc.set_pointer_capture(el);
		}
		let rect = doc.rect(el).raw();
		let at = Vec2::new(ev.x - rect.x, ev.y - rect.y);
		let size = Vec2::new(rect.w, rect.h);
		let Some(mut v) = doc.painted_mut::<Self>(el) else {
			return;
		};
		let field_changed = v.layout.as_mut().is_some_and(|layout| match ev.kind {
			E::PointerMove if !capture => layout.cursor(Some((at, size))),
			E::PointerLeave | E::PointerDown | E::PointerCancel => layout.cursor(None),
			_ => false,
		});
		let action = v.handle(ev, at, size, doc.reduced_motion);
		// Camera travel invalidates a stationary pointer's previous hit.
		let leave = matches!(
			action,
			Some(Interaction::Focus(..) | Interaction::Refocus(..) | Interaction::Home)
		)
		.then(|| v.hover(None))
		.flatten();
		let now_steering = v.steering();
		drop(v);
		if steering != now_steering {
			Self::steering_cursor(doc, el, now_steering);
		}
		if let Some(leave) = leave {
			doc.emit(el, leave);
		}
		if !passive || action.is_some() || field_changed {
			doc.mark_paint(el);
			Self::refresh_info(doc, el);
		}
		if let Some(action) = action {
			doc.emit(el, action);
		}
	}
}

#[cfg(test)]
mod tests {
	mod capture;
	mod touch;

	use stencil_ui::{InputEvent, Modifiers, Pointer, Tag, css::Property};

	use super::*;

	fn scene() -> Scene {
		let point = |x| Point {
			position: Vec3::new(x, 0.0, 0.0),
			radius:   0.22,
			color:    Rgba8::new(90, 150, 220, 255),
			material: Material::Star { glow: 1.0, core: 1.0, falloff: 5.0 },
		};
		Scene {
			points: vec![point(0.0), point(-1.0), point(1.0)],
			ids: vec![Some("center".into()), Some("left".into()), Some("right".into())],
			segments: vec![Segment { ends: [0, 2], color: Rgba8::new(150, 170, 240, 60) }],
			..Default::default()
		}
	}

	fn mount() -> (Document, NodeId) {
		let mut doc = Document::new();
		doc.set_viewport(640.0, 480.0, 1.0);
		let el = doc.create(Tag::Div);
		doc.append(doc.body(), el);
		doc.style(el)
			.set(Property::Width, 400.0)
			.set(Property::Height, 300.0);
		doc.set_state(el, Vec::<Interaction>::new());
		doc.receive_action::<Interaction>(el, |doc, el, a| {
			doc.state_mut::<Vec<Interaction>>(el)
				.unwrap()
				.push(a.clone());
			true
		});
		assert!(Viewport::show(&mut doc, el, scene()));
		doc.update(0.0);
		(doc, el)
	}

	fn directed(seq: u32, duration: f32, action: CameraAction) -> Scene {
		Scene { camera: Some(CameraCue { seq, duration, action }), ..scene() }
	}

	fn right() -> CameraAction {
		CameraAction::Frame { points: vec!["right".into()], padding: 1.6, follow: true }
	}

	#[test]
	fn camera_survives_reorder_and_tracks_only_until_manual_navigation() {
		let (mut doc, el) = mount();
		let home = doc.painted::<Viewport>(el).unwrap().camera;
		assert!(Viewport::show(&mut doc, el, directed(1, 600., right())));
		{
			let mut v = doc.painted_mut::<Viewport>(el).unwrap();
			assert!(v.step(300., false));
			assert_ne!(v.camera, home);
		}
		let mut data = directed(1, 600., right());
		data.points.swap(0, 2);
		data.ids.swap(0, 2);
		data.selection = Some(BTreeSet::from([0]));
		assert!(Viewport::show(&mut doc, el, data));
		{
			let mut v = doc.painted_mut::<Viewport>(el).unwrap();
			assert_eq!(v.names(), ["right"]);
			assert!(!v.step(600., false));
			assert_eq!(v.camera, home.framed(&v.scene.points, &[0]).padded(1.6));
			assert!(matches!(v.frame(None, 601., false), Interaction::Refocus(..)));
			assert_eq!(v.history.len(), 1);
			v.position(0, Vec3::new(0.5, 0.4, 0.0));
			v.step(610., false);
			assert_eq!(v.camera, home.framed(&v.scene.points, &[0]).padded(1.6));
		}
		doc.focus(el);
		press(&mut doc, Key::Left);
		let mut v = doc.painted_mut::<Viewport>(el).unwrap();
		let manual = v.camera;
		v.position(0, Vec3::ZERO);
		v.step(700., false);
		assert_eq!(v.camera, manual);
	}

	#[test]
	fn tracking_moves_only_target_and_preserves_manual_orbit_and_zoom() {
		let (mut doc, el) = mount();
		let mut v = doc.painted_mut::<Viewport>(el).unwrap();
		let size = Vec2::new(400.0, 300.0);
		v.camera.orbit(Vec2::new(65.0, -30.0));
		v.camera.zoom(1.7, size * 0.5, size);
		let before = v.camera;
		let command = CameraCue {
			seq:      1,
			duration: 400.0,
			action:   CameraAction::Track { point: "right".into() },
		};
		let named = HashMap::from([("right", 2)]);
		v.direct(command.resolve(&named).unwrap(), 0.0, false);
		v.step(200.0, false);
		assert!((v.camera.zoom_ratio() - before.zoom_ratio()).abs() < 1e-5);
		v.step(400.0, false);
		assert_eq!(v.camera, before.tracked(v.scene.points[2].position));
		let mut wheel = Event::new(EventKind::Wheel, el);
		wheel.delta.y = -100.0;
		wheel.precise = true;
		v.handle(&wheel, Vec2::new(20.0, 30.0), size, false);
		assert!(v.target.as_ref().unwrap().track);
		let zoomed = v.camera;
		let mut expected = before;
		expected.zoom((0.2_f32).exp(), size * 0.5, size);
		assert_eq!(zoomed, expected.tracked(v.scene.points[2].position));
		let mut key = Event::new(EventKind::KeyDown, el);
		key.key = Some(Key::Left);
		key.mods.shift = true;
		v.handle(&key, Vec2::ZERO, size, false);
		assert!(v.target.as_ref().unwrap().track);
		let turned = v.camera;
		v.position(2, Vec3::new(2.0, 3.0, 1.0));
		v.step(450.0, false);
		assert_eq!(v.camera, turned.tracked(v.scene.points[2].position));
		key.mods.shift = false;
		v.handle(&key, Vec2::ZERO, size, false);
		assert!(v.target.is_none());
		let panned = v.camera;
		v.position(2, Vec3::ZERO);
		v.step(500.0, false);
		assert_eq!(v.camera, panned);
	}

	#[test]
	fn constellation_evidence_does_not_frame_or_duplicate_history() {
		let (mut doc, el) = mount();
		let mut v = doc.painted_mut::<Viewport>(el).unwrap();
		v.scene.constellation = Some(Constellation {
			charges: vec![-30.0; 3],
			springs: vec![Spring { distance: 1.0, strength: 1.0 }],
			range:   10.0,
			stars:   0,
		});
		let before = v.camera;
		for now in [0.0, 10.0] {
			let mut event = Event::new(EventKind::DblClick, el);
			event.time = now;
			let size = Vec2::new(400.0, 300.0);
			let at = v.camera.screen(v.scene.points[2].position, size).unwrap().0;
			assert_eq!(
				v.handle(&event, at, size, false),
				Some(Interaction::Refocus(Some("right".into()), vec!["right".into()]))
			);
			assert_eq!(v.camera, before);
			assert!(v.history.is_empty());
			assert!(v.flight.is_none());
		}
		v.selected.insert(2);
		let mut key = Event::new(EventKind::KeyDown, el);
		key.key = Some(Key::Char('f'));
		assert!(matches!(
			v.handle(&key, Vec2::ZERO, Vec2::new(400.0, 300.0), false),
			Some(Interaction::Focus(..))
		));
		assert!(v.flight.is_some());
		assert_eq!(v.history.len(), 1);
	}

	#[test]
	fn constellation_combines_buttons_and_eases_without_losing_wheel_steps() {
		let (mut doc, el) = mount();
		let mut v = doc.painted_mut::<Viewport>(el).unwrap();
		v.scene.constellation = Some(Constellation {
			charges: vec![-30.; 3],
			springs: vec![Spring { distance: 16., strength: 1. }],
			range:   100.,
			stars:   0,
		});
		v.kinetics = Some(Box::default());
		let size = Vec2::new(400., 300.);
		let at = size * 0.5;
		let delta = Vec2::new(12., -8.);
		let before = v.camera;
		let mut e = Event::new(EventKind::PointerDown, el);
		for button in [PointerButton::Secondary, PointerButton::Auxiliary] {
			e.button = button;
			v.handle(&e, at, size, false);
		}
		e.kind = EventKind::PointerMove;
		v.handle(&e, at + delta, size, false);
		e.kind = EventKind::PointerUp;
		v.handle(&e, at + delta, size, false);
		assert!(v.drag.is_some());
		e.button = PointerButton::Secondary;
		v.handle(&e, at + delta, size, false);
		assert!(v.drag.is_none());
		e.kind = EventKind::Wheel;
		e.delta.y = -100.;
		for _ in 0..2 {
			v.handle(&e, at, size, false);
		}
		assert!(v.step(16., false));
		assert_ne!(before, v.camera);
		assert!(!v.step(710., false));
		let mut expected = before;
		expected
			.orbit(delta * (std::f32::consts::TAU / (size.y * stencil_mesh::orbit::RADIANS_PER_PX)));
		for factor in [0.04_f32, 0.15, 0.15] {
			expected.zoom(factor.exp(), at, size);
		}
		assert_eq!(v.camera, expected);
	}

	#[test]
	fn middle_drag_zooms_without_panning() {
		let (mut doc, el) = mount();
		let mut v = doc.painted_mut::<Viewport>(el).unwrap();
		let size = Vec2::new(400.0, 300.0);
		let before = v.camera;
		let mut event = Event::new(EventKind::PointerDown, el);
		event.button = PointerButton::Auxiliary;
		v.handle(&event, size * 0.5, size, false);
		event.kind = EventKind::PointerMove;
		v.handle(&event, size * 0.5 + Vec2::new(10.0, 20.0), size, false);
		let mut expected = before;
		expected.zoom((0.2_f32).exp(), size * 0.5, size);
		assert_eq!(v.camera, expected);
		event.kind = EventKind::PointerUp;
		v.handle(&event, size * 0.5 + Vec2::new(10.0, 20.0), size, false);
		assert!(v.drag.is_none());
	}

	#[test]
	fn tracking_pauses_during_drag_and_additive_pick_keeps_pose() {
		let (mut doc, el) = mount();
		let mut v = doc.painted_mut::<Viewport>(el).unwrap();
		let size = Vec2::new(400.0, 300.0);
		let target = travel::Target { indices: vec![2], padding: 1.0, follow: true, track: true };
		v.direct(travel::Command::Frame(target, 0.0), 0.0, false);
		let before = v.camera;
		v.selected.insert(2);
		assert!(matches!(v.select(Some(0), true), Some(Interaction::Select(_, _, true))));
		assert_eq!(v.camera, before);
		let mut event = Event::new(EventKind::PointerDown, el);
		event.button = PointerButton::Secondary;
		v.handle(&event, size * 0.5, size, false);
		v.position(2, Vec3::new(3.0, 1.0, 0.0));
		v.step(100.0, false);
		assert_eq!(v.camera, before);
		event.kind = EventKind::PointerMove;
		v.handle(&event, size * 0.5 + Vec2::new(20.0, 10.0), size, false);
		assert!(v.target.as_ref().unwrap().track);
		let orbited = v.camera;
		event.kind = EventKind::PointerUp;
		v.handle(&event, size * 0.5 + Vec2::new(20.0, 10.0), size, false);
		v.step(120.0, false);
		assert_eq!(v.camera, orbited.tracked(v.scene.points[2].position));
	}

	#[test]
	fn diagonal_travel_is_normalized_and_shift_triples_speed() {
		let home = Camera::fit_constellation(&[]);
		let size = Vec2::new(400., 300.);
		let depth = |camera: Camera| camera.screen(Vec3::ZERO, size).unwrap().1;
		let distance = |keys, fast| {
			let mut camera = home;
			Pilot { keys, fast, last: 0. }.advance(&mut camera, 100.);
			depth(home) - depth(camera)
		};
		let straight = distance(Pilot::W, false);
		assert!(straight > 0.);
		assert!((distance(Pilot::W | Pilot::A, false) * 2f32.sqrt() - straight).abs() < 1e-4);
		assert!((distance(Pilot::W, true) - straight * 3.).abs() < 1e-4);
		assert_eq!(distance(Pilot::W | Pilot::S, false), 0.);
	}

	#[test]
	fn steering_hides_the_pointer_only_while_both_inputs_are_held() {
		use stencil_ui::Cursor;
		let (mut doc, el) = mount();
		let mut graph = scene();
		graph.constellation = Some(Constellation {
			charges: vec![-10.; 3],
			springs: vec![Spring { distance: 16., strength: 1. }],
			range:   100.,
			stars:   0,
		});
		assert!(Viewport::show(&mut doc, el, graph));
		doc.focus(el);
		let right = PointerButton::Secondary;
		let release = |doc: &mut Document, c| {
			doc.handle_input(InputEvent::KeyUp {
				key:      Key::Char(c),
				mods:     Modifiers::default(),
				physical: Default::default(),
			});
		};
		let check = |doc: &mut Document, hidden| {
			doc.update(doc.now + 17.);
			assert_eq!(doc.input().cursor() == Cursor::None, hidden);
		};
		pull(&mut doc, 100., 100., 0., right);
		check(&mut doc, false);
		press(&mut doc, Key::Char('w'));
		check(&mut doc, true);
		press(&mut doc, Key::Char('a'));
		release(&mut doc, 'w');
		check(&mut doc, true);
		release(&mut doc, 'a');
		check(&mut doc, false);
		lift(&mut doc, 100., 100., right);
		press(&mut doc, Key::Char('s'));
		check(&mut doc, false);
		pull(&mut doc, 100., 100., 10., right);
		check(&mut doc, true);
		lift(&mut doc, 110., 100., right);
		check(&mut doc, false);
		pull(&mut doc, 110., 100., 0., right);
		check(&mut doc, true);
		doc.blur();
		doc.dispatch_pending();
		check(&mut doc, false);
	}

	#[test]
	fn held_wasd_translates_until_release_and_stops_on_focus_loss_or_search() {
		let (mut doc, el) = mount();
		let graph = |pass_keys| Scene {
			pass_keys,
			constellation: Some(Constellation {
				charges: vec![-10.; 3],
				springs: vec![Spring { distance: 16., strength: 1. }],
				range:   100.,
				stars:   0,
			}),
			..scene()
		};
		assert!(Viewport::show(&mut doc, el, graph(false)));
		doc.focus(el);
		let size = Vec2::new(400., 300.);
		let sample = |doc: &mut Document, now| {
			let mut v = doc.painted_mut::<Viewport>(el).unwrap();
			v.advance(now, false);
			v.camera.screen(Vec3::ZERO, size).unwrap()
		};
		let (center, depth) = sample(&mut doc, 0.);
		press(&mut doc, Key::Char('w'));
		press(&mut doc, Key::Char('d'));
		let (at, near) = sample(&mut doc, 100.);
		assert!(at.x < center.x && near < depth);
		assert!(sample(&mut doc, 200.).1 < near);
		for c in ['d', 'w'] {
			doc.handle_input(InputEvent::KeyUp {
				key:      Key::Char(c),
				mods:     Modifiers::default(),
				physical: Default::default(),
			});
		}
		let stopped = sample(&mut doc, 300.);
		assert_eq!(sample(&mut doc, 400.), stopped);
		press(&mut doc, Key::Char('s'));
		press(&mut doc, Key::Char('a'));
		let backward = sample(&mut doc, 500.);
		assert!(backward.0.x > stopped.0.x && backward.1 > stopped.1);
		doc.blur();
		doc.dispatch_pending();
		assert_eq!(sample(&mut doc, 600.), backward);
		doc.focus(el);
		assert!(Viewport::show(&mut doc, el, graph(true)));
		let search = sample(&mut doc, 700.);
		for (i, c) in ['w', 'a', 's', 'd'].into_iter().enumerate() {
			press(&mut doc, Key::Char(c));
			assert_eq!(sample(&mut doc, 800. + i as f64 * 100.), search);
		}
	}

	#[test]
	fn search_keeps_typing_and_arrow_keys_out_of_camera_controls() {
		let (mut doc, el) = mount();
		doc.focus(el);
		assert!(Viewport::show(&mut doc, el, Scene { pass_keys: true, ..scene() }));
		let home = doc.painted::<Viewport>(el).unwrap().camera;
		press(&mut doc, Key::Char('a'));
		press(&mut doc, Key::Right);
		assert_eq!(doc.painted::<Viewport>(el).unwrap().camera, home);
		assert!(Viewport::show(&mut doc, el, scene()));
		press(&mut doc, Key::Right);
		assert_ne!(doc.painted::<Viewport>(el).unwrap().camera, home);
	}

	#[test]
	fn camera_back_home_reduced_motion_and_invalid_targets() {
		let (mut doc, el) = mount();
		let home = doc.painted::<Viewport>(el).unwrap().camera;
		doc.set_reduced_motion(true);
		assert!(Viewport::show(&mut doc, el, directed(1, 5000., right())));
		let focused = doc.painted::<Viewport>(el).unwrap().camera;
		assert_ne!(focused, home);
		let mut missing = directed(2, 1., right());
		missing.ids[2] = None;
		assert!(!Viewport::show(&mut doc, el, missing));
		assert_eq!(doc.painted::<Viewport>(el).unwrap().camera, focused);
		assert!(Viewport::show(&mut doc, el, directed(2, 100., CameraAction::Back)));
		assert_eq!(doc.painted::<Viewport>(el).unwrap().camera, home);
		doc.set_reduced_motion(false);
		assert!(Viewport::show(&mut doc, el, directed(3, 0., right())));
		assert!(Viewport::show(&mut doc, el, scene()));
		assert!(Viewport::show(&mut doc, el, directed(3, 0., CameraAction::Home)));
		let v = doc.painted::<Viewport>(el).unwrap();
		assert_eq!(v.camera, home);
		assert!(v.history.is_empty());
	}

	fn press(doc: &mut Document, key: Key) {
		doc.handle_input(InputEvent::KeyDown {
			key,
			mods: Modifiers::default(),
			repeat: false,
			physical: Default::default(),
		});
	}

	fn gesture(doc: &mut Document, x: f32, toggle: bool, cancel: bool) {
		let mods = Modifiers { primary: toggle, ..Default::default() };
		let pointer = Pointer::MOUSE;
		let button = PointerButton::Primary;
		doc.handle_input(InputEvent::PointerDown {
			x: 200.0,
			y: 150.0,
			button,
			clicks: 1,
			pointer,
			mods,
		});
		doc.handle_input(InputEvent::PointerMove { x, y: 150.0, pointer, mods });
		if cancel {
			press(doc, Key::Escape);
		}
		doc.handle_input(InputEvent::PointerUp { x, y: 150.0, button, pointer, mods });
	}

	fn moving(pinned: bool) -> (Document, NodeId) {
		let (mut doc, el) = mount();
		let mut data = scene();
		data.motion = Some(Motion { snap: 18.0, ..Default::default() });
		data.simulation =
			Some(Simulation { gravity: 0.0, repulsion: 0.0, attraction: 0.0, ..Default::default() });
		data.constraints = vec![Constraint::default(); 3];
		data.constraints[0].pinned = Some(pinned);
		assert!(Viewport::show(&mut doc, el, data));
		doc.update(1.0);
		(doc, el)
	}

	fn pull(doc: &mut Document, x: f32, y: f32, dx: f32, button: PointerButton) {
		let pointer = Pointer::MOUSE;
		let mods = Modifiers::default();
		doc.handle_input(InputEvent::PointerDown { x, y, button, clicks: 1, pointer, mods });
		doc.update(17.0);
		doc.handle_input(InputEvent::PointerMove { x: x + dx, y, pointer, mods });
	}

	fn lift(doc: &mut Document, x: f32, y: f32, button: PointerButton) {
		doc.handle_input(InputEvent::PointerUp {
			x,
			y,
			button,
			pointer: Pointer::MOUSE,
			mods: Modifiers::default(),
		});
	}

	#[test]
	fn elastic_grab_tracks_then_commits_and_hands_speed_only_to_free_bodies() {
		for (pinned, reduced, pause) in
			[(false, false, false), (true, false, false), (false, true, false), (false, false, true)]
		{
			let (mut doc, el) = moving(pinned);
			doc.set_reduced_motion(reduced);
			pull(&mut doc, 200., 150., 40., PointerButton::Primary);
			{
				let mut v = doc.painted_mut::<Viewport>(el).unwrap();
				let target = v
					.camera
					.drag_point(Vec3::ZERO, Vec2::new(40., 0.), Vec2::new(400., 300.));
				assert_eq!(v.step(30., reduced), !reduced);
				let x = v.scene.points[0].position.x;
				if reduced {
					assert_eq!(x, target.x);
				} else {
					assert!(x > 0. && x < target.x);
				}
			}
			doc.update(if pause { 100. } else { 31. });
			lift(&mut doc, 240., 150., PointerButton::Primary);
			let mut v = doc.painted_mut::<Viewport>(el).unwrap();
			let drop = v.scene.points[0].position;
			assert!(drop.x > 0.);
			assert!(!v.step(110., false));
			v.simulate(110., false);
			v.simulate(130., false);
			assert_eq!(v.scene.points[0].position.x > drop.x, !pinned && !pause && !reduced);
		}
	}

	#[test]
	fn slow_near_drop_snaps_but_a_flick_escapes_and_cancel_restores() {
		for (pause, cancel) in [(true, false), (false, false), (false, true)] {
			let (mut doc, el) = moving(false);
			pull(&mut doc, 200., 150., 14., PointerButton::Primary);
			doc.update(if pause { 90. } else { 20. });
			if cancel {
				press(&mut doc, Key::Escape);
			}
			lift(&mut doc, 214., 150., PointerButton::Primary);
			let mut v = doc.painted_mut::<Viewport>(el).unwrap();
			assert!(!v.step(500., false));
			assert_eq!(v.scene.points[0].position == Vec3::ZERO, pause || cancel);
			drop(v);
			let events = doc.state::<Vec<Interaction>>(el).unwrap();
			assert_eq!(
				events
					.iter()
					.filter(|a| matches!(a, Interaction::Move(..)))
					.count(),
				usize::from(!cancel)
			);
		}
	}

	#[test]
	fn coast_is_interruptible_and_independent_of_frame_count() {
		for button in [PointerButton::Primary, PointerButton::Secondary] {
			let (mut doc, el) = moving(false);
			pull(&mut doc, 30., 30., 20., button);
			lift(&mut doc, 50., 30., button);
			let mut v = doc.painted_mut::<Viewport>(el).unwrap();
			let released = v.camera;
			assert!(v.step(50., false));
			assert_ne!(v.camera, released);
			assert!(!v.step(1500., false));
			let settled = v.camera;
			drop(v);
			let (mut doc, el) = moving(false);
			pull(&mut doc, 30., 30., 20., button);
			lift(&mut doc, 50., 30., button);
			let mut v = doc.painted_mut::<Viewport>(el).unwrap();
			assert!(!v.step(1500., false));
			assert_eq!(settled, v.camera);
			drop(v);
			let (mut doc, el) = moving(false);
			pull(&mut doc, 30., 30., 20., button);
			lift(&mut doc, 50., 30., button);
			press(&mut doc, Key::Home);
			let mut v = doc.painted_mut::<Viewport>(el).unwrap();
			assert!(!v.step(80., false));
			assert_eq!(v.camera, v.home);
		}
	}

	#[test]
	fn wheel_glide_preserves_total_zoom_and_cursor_anchor() {
		let (mut doc, el) = moving(false);
		let mut v = doc.painted_mut::<Viewport>(el).unwrap();
		let mut camera = v.camera;
		let size = Vec2::new(400., 300.);
		let at = Vec2::new(75., 125.);
		let mut expected = camera;
		expected.zoom(2., at, size);
		v.kinetics
			.as_mut()
			.unwrap()
			.wheel(&mut camera, 2., at, size, 0., 0.7);
		v.camera = camera;
		assert!(v.step(16., false));
		assert!((1.0..2.0).contains(&v.camera.zoom_ratio()));
		assert!(!v.step(500., false));
		assert!((v.camera.zoom_ratio() - 2.).abs() < 0.0001);
		assert!(
			v.camera
				.screen(Vec3::ZERO, size)
				.unwrap()
				.0
				.distance(expected.screen(Vec3::ZERO, size).unwrap().0)
				< 0.01
		);
	}

	#[test]
	fn selected_anchor_tracks_drag_and_releases_its_subtree_when_removed() {
		let (mut doc, el) = mount();
		let mut data = scene();
		data.info.anchors.push(Anchor {
			point:    0,
			width:    84.0,
			height:   32.0,
			show:     Reveal::Selected,
			min_zoom: 0.0,
		});
		assert!(Viewport::show(&mut doc, el, data));
		let slot = Viewport::anchor_slots(&doc, el)[0];
		let content = doc.create(Tag::Div);
		doc.append(slot, content);
		doc.update(10.0);
		assert!(doc.has_class(slot, "spatial-hidden"));
		gesture(&mut doc, 200.0, false, false);
		assert!(!doc.has_class(slot, "spatial-hidden"));
		let before = doc
			.painted::<Viewport>(el)
			.unwrap()
			.place(Vec2::new(400., 300.), 1.0, &[])[0]
			.at;
		gesture(&mut doc, 230.0, false, false);
		let after = doc
			.painted::<Viewport>(el)
			.unwrap()
			.place(Vec2::new(400., 300.), 1.0, &[])[0]
			.at;
		assert!((after.x - before.x - 30.).abs() < 1.0);
		press(&mut doc, Key::Escape);
		assert!(doc.has_class(slot, "spatial-hidden"));
		assert!(Viewport::show(&mut doc, el, scene()));
		assert!(!doc.contains(content));
	}

	#[test]
	fn pinned_drag_survives_reordering_and_releases_into_the_layout() {
		let (mut doc, el) = mount();
		let simulated = || Scene { simulation: Some(Simulation::default()), ..scene() };
		assert!(Viewport::show(&mut doc, el, simulated()));
		gesture(&mut doc, 200.0, false, false);
		press(&mut doc, Key::Char('p'));
		assert_eq!(
			doc.state::<Vec<Interaction>>(el).unwrap().last(),
			Some(&Interaction::Pin(vec!["center".into()], true))
		);
		gesture(&mut doc, 245.0, false, false);
		let anchor = doc.painted::<Viewport>(el).unwrap().scene.points[0].position;
		assert!(anchor.x > 0.0);
		let mut updated = simulated();
		updated.ids.swap(0, 2);
		updated.points.swap(0, 2);
		updated.ids[1] = Some("replacement".into());
		updated.points[1].position = Vec3::X * -4.0;
		assert!(Viewport::show(&mut doc, el, updated));
		{
			let mut v = doc.painted_mut::<Viewport>(el).unwrap();
			assert_eq!(v.scene.points[1].position.x, -4.0);
			v.simulate(0.0, false);
			v.simulate(20.0, false);
			assert_eq!(v.scene.points[2].position, anchor);
			assert_ne!(v.scene.points[1].position.x, -4.0);
			v.highlight();
			assert_eq!(v.look.vertices[0].1[1].position, anchor);
			assert_eq!(v.look.vertices[0].1[0].position, v.scene.points[0].position);
		}
		press(&mut doc, Key::Char('p'));
		assert_eq!(
			doc.state::<Vec<Interaction>>(el).unwrap().last(),
			Some(&Interaction::Pin(vec!["center".into()], false))
		);
		let mut v = doc.painted_mut::<Viewport>(el).unwrap();
		v.simulate(40.0, false);
		assert_ne!(v.scene.points[2].position, anchor);
		drop(v);
		let mut next = simulated();
		next.points[0].position = Vec3::Y;
		next.constraints = vec![Constraint::default(); 3];
		next.constraints[0].pinned = Some(true);
		assert!(Viewport::show(&mut doc, el, next));
		assert_eq!(doc.painted::<Viewport>(el).unwrap().scene.points[0].position, Vec3::Y);
		assert!(Viewport::show(&mut doc, el, scene()));
		assert_eq!(doc.painted::<Viewport>(el).unwrap().scene.points[0].position, Vec3::ZERO);
	}

	fn field_scene(kind: FieldKind) -> Scene {
		Scene {
			simulation: Some(Simulation {
				gravity: 0.,
				repulsion: 0.,
				attraction: 0.,
				..Default::default()
			}),
			fields: vec![Field { kind, target: Some(2) }],
			..scene()
		}
	}

	#[test]
	fn annotated_orbit_resumes_without_input_when_motion_is_allowed_again() {
		let (mut doc, el) = mount();
		let mut data = field_scene(FieldKind::Orbit {
			center: Center::Point(0),
			axis:   Vec3::Z,
			speed:  1.,
			radius: 1.,
		});
		data.info.labels =
			vec![None, None, Some(Label { text: "Orbit".into(), ..Default::default() })];
		doc.set_reduced_motion(true);
		assert!(Viewport::show(&mut doc, el, data));
		doc.update(10.);
		doc.update(70.);
		let position = |doc: &Document| doc.painted::<Viewport>(el).unwrap().scene.points[2].position;
		assert_eq!(position(&doc), Vec3::X);
		doc.set_reduced_motion(false);
		for i in 1..=4 {
			doc.update(70. + 20. * i as f64);
			doc.run_callbacks();
		}
		assert!(position(&doc).y > 0.);
		let mut prefs = doc.preferences();
		prefs.reduce_motion = true;
		doc.set_preferences(prefs);
		let stopped = position(&doc);
		doc.update(210.);
		doc.run_callbacks();
		doc.update(280.);
		doc.run_callbacks();
		assert!(!doc.refresh_pending());
		assert_eq!(position(&doc), stopped);
		prefs.reduce_motion = false;
		doc.set_preferences(prefs);
		for i in 1..=4 {
			doc.update(280. + 20. * i as f64);
			doc.run_callbacks();
		}
		assert_ne!(position(&doc), stopped);
	}

	#[test]
	fn signed_orbits_follow_a_moved_center_past_the_settling_limit() {
		for speed in [1., -1.] {
			let (mut doc, el) = mount();
			let data = field_scene(FieldKind::Orbit {
				center: Center::Point(0),
				axis: Vec3::Z * 2.,
				speed,
				radius: 1.,
			});
			assert!(Viewport::show(&mut doc, el, data));
			let mut v = doc.painted_mut::<Viewport>(el).unwrap();
			v.position(0, Vec3::Y * 2.);
			for n in 0..=700 {
				assert!(v.simulate(n as f64 * 17., false));
			}
			let delta = v.scene.points[2].position - Vec3::Y * 2.;
			assert!((delta.length() - 1.).abs() < 0.03, "{delta:?}");
			assert!(v.simulate(11917., false));
			let next = v.scene.points[2].position - Vec3::Y * 2.;
			assert!(delta.cross(next).z * speed > 0.);
			assert_eq!(v.scene.points[0].position, Vec3::Y * 2.);
			let frozen = v.scene.points[2].position;
			assert!(!v.simulate(12100., true));
			assert!(v.simulate(45000., false));
			assert_eq!(v.scene.points[2].position, frozen);
		}
	}

	#[test]
	fn drift_survives_reordering_but_not_pinning_or_removal() {
		let (mut doc, el) = mount();
		let kind = FieldKind::Drift { speed: 1.4, strength: 0.65 };
		assert!(Viewport::show(&mut doc, el, field_scene(kind)));
		let position = {
			let mut v = doc.painted_mut::<Viewport>(el).unwrap();
			for n in 0..=720 {
				assert!(v.simulate(n as f64 * 17., false));
			}
			assert_ne!(v.scene.points[2].position, Vec3::X);
			assert_eq!(v.scene.points[1].position, -Vec3::X);
			v.scene.points[2].position
		};
		let mut data = field_scene(kind);
		data.ids.swap(1, 2);
		data.points.swap(1, 2);
		data.fields[0].target = Some(1);
		assert!(Viewport::show(&mut doc, el, data));
		{
			let mut v = doc.painted_mut::<Viewport>(el).unwrap();
			assert_eq!(v.scene.points[1].position, position);
			v.layout.as_mut().unwrap().toggle(&BTreeSet::from([1]));
			for n in 0..20 {
				v.simulate(13000. + n as f64 * 17., false);
			}
			assert!(!v.simulate(14000., false));
			assert_eq!(v.scene.points[1].position, position);
		}
		let mut data = field_scene(kind);
		data.fields.clear();
		assert!(Viewport::show(&mut doc, el, data));
		let mut v = doc.painted_mut::<Viewport>(el).unwrap();
		v.layout.as_mut().unwrap().toggle(&BTreeSet::from([2]));
		for n in 0..20 {
			v.simulate(15000. + n as f64 * 17., false);
		}
		assert!(!v.simulate(16000., false));
	}

	#[test]
	fn wells_superpose_respect_radius_and_accelerate_heavy_points_less() {
		let sample = |mass, strength, radius| {
			let (mut doc, el) = mount();
			let mut data = field_scene(FieldKind::Well { center: Center::Point(0), strength, radius });
			data.fields.push(Field {
				target: Some(2),
				kind:   FieldKind::Well {
					center: Center::Position(Vec3::X + Vec3::Y),
					strength,
					radius,
				},
			});
			data.constraints = vec![Constraint::default(); 3];
			data.constraints[2].mass = Some(mass);
			assert!(Viewport::show(&mut doc, el, data));
			let mut v = doc.painted_mut::<Viewport>(el).unwrap();
			v.simulate(0., false);
			v.simulate(17., false);
			v.scene.points[2].position - Vec3::X
		};
		let a = sample(1., 0.2, 2.);
		assert!(a.x < 0. && a.y > 0.);
		assert!((a + sample(1., -0.2, 2.)).length() < 1e-6);
		assert!((a - sample(4., 0.2, 2.) * 4.).length() < 1e-6);
		assert_eq!(sample(1., 0.2, 1.), Vec3::ZERO);
	}

	#[test]
	fn pointer_between_marks_wakes_a_sleeping_graph_and_reverses_with_polarity() {
		for strength in [-0.05, 0.05] {
			let (mut doc, el) = mount();
			let mut data = field_scene(FieldKind::Pointer { strength, radius: 64. });
			data.fields[0].target = Some(0);
			assert!(Viewport::show(&mut doc, el, data));
			{
				let mut v = doc.painted_mut::<Viewport>(el).unwrap();
				for n in 0..20 {
					v.simulate(n as f64 * 17., false);
				}
				assert!(!v.simulate(400., false));
			}
			doc.handle_input(InputEvent::PointerMove {
				x:       238.,
				y:       150.,
				pointer: Pointer::MOUSE,
				mods:    Modifiers::default(),
			});
			let mut v = doc.painted_mut::<Viewport>(el).unwrap();
			assert!(v.simulate(420., false));
			v.simulate(437., false);
			assert!(v.scene.points[0].position.x * strength > 0.);
			assert_eq!(v.scene.points[0].position.z, 0.);
		}
	}

	#[test]
	fn simulation_sleeps_respects_reduced_motion_and_keeps_velocity_across_updates() {
		let (mut doc, el) = mount();
		let graph = || Scene {
			simulation: Some(Simulation {
				gravity: 0.01,
				repulsion: 0.0,
				attraction: 0.0,
				..Default::default()
			}),
			..scene()
		};
		assert!(Viewport::show(&mut doc, el, graph()));
		let mut v = doc.painted_mut::<Viewport>(el).unwrap();
		assert!(!v.simulate(0.0, true));
		assert!(!v.simulate(1000.0, true));
		assert_eq!(v.scene.points[1].position.x, -1.0);
		assert!(v.simulate(1100.0, false));
		assert!(v.simulate(1120.0, false));
		let first = v.scene.points[1].position.x;
		assert!(first > -1.0);
		drop(v);
		assert!(Viewport::show(&mut doc, el, graph()));
		let mut v = doc.painted_mut::<Viewport>(el).unwrap();
		assert_eq!(v.scene.points[1].position.x, first);
		v.simulate(1200.0, false);
		v.simulate(1220.0, false);
		assert!(v.scene.points[1].position.x - first > first + 1.0);
		assert!((1..=650).any(|i| !v.simulate(1220.0 + 17.0 * i as f64, false)));
		let sleeping = v.scene.points[1].position;
		assert!(!v.simulate(40000.0, false));
		assert_eq!(v.scene.points[1].position, sleeping);
		v.position(1, Vec3::Y);
		assert!(v.simulate(40020.0, false));
		v.simulate(40040.0, false);
		assert_ne!(v.scene.points[1].position, Vec3::Y);
	}

	#[test]
	fn dragging_commits_once_moves_the_link_and_never_pans() {
		let (mut doc, el) = mount();
		let home = doc.painted::<Viewport>(el).unwrap().camera;
		gesture(&mut doc, 241.0, false, true);
		assert_eq!(doc.painted::<Viewport>(el).unwrap().scene.points[0].position, Vec3::ZERO);
		gesture(&mut doc, 241.0, false, false);
		let mut v = doc.painted_mut::<Viewport>(el).unwrap();
		let position = v.scene.points[0].position;
		assert!(position.x > 0.0 && position.z == 0.0);
		assert_eq!(
			v.camera.view(Vec2::new(400.0, 300.0)).view,
			home.view(Vec2::new(400.0, 300.0)).view
		);
		v.highlight();
		let line = v
			.look
			.vertices
			.iter()
			.find(|(first, _)| *first == 0)
			.unwrap();
		assert_eq!(line.1[0].position, position);
		assert_eq!(line.1[1].position, v.scene.points[2].position);
		let moves: Vec<_> = doc
			.state::<Vec<Interaction>>(el)
			.unwrap()
			.iter()
			.filter(|a| matches!(a, Interaction::Move(..)))
			.cloned()
			.collect();
		assert_eq!(moves, [Interaction::Move("center".into(), position)]);
	}

	#[test]
	fn selection_survives_reordering_and_camera_return_restores_the_pose() {
		let (mut doc, el) = mount();
		let home = doc.painted::<Viewport>(el).unwrap().camera;
		gesture(&mut doc, 201.0, false, false);
		assert_eq!(doc.painted::<Viewport>(el).unwrap().names(), ["center"]);
		gesture(&mut doc, 200.0, false, false);
		assert_eq!(
			doc.state::<Vec<Interaction>>(el)
				.unwrap()
				.iter()
				.filter(|e| matches!(e, Interaction::Select(..)))
				.count(),
			1
		);
		gesture(&mut doc, 200.0, true, false);
		assert!(doc.painted::<Viewport>(el).unwrap().selected.is_empty());
		gesture(&mut doc, 200.0, false, false);
		let mut data = scene();
		data.points.swap(0, 1);
		data.ids.swap(0, 1);
		assert!(Viewport::show(&mut doc, el, data));
		assert_eq!(doc.painted::<Viewport>(el).unwrap().names(), ["center"]);
		let mut invalid = scene();
		invalid.ids[2] = Some("left".into());
		assert!(!Viewport::show(&mut doc, el, invalid));
		assert_eq!(doc.painted::<Viewport>(el).unwrap().names(), ["center"]);
		press(&mut doc, Key::Char('f'));
		{
			let mut v = doc.painted_mut::<Viewport>(el).unwrap();
			assert!(v.step(160.0, false));
			let middle = v.camera;
			assert_ne!(home, middle);
			assert!(!v.step(321.0, false));
			assert_ne!(middle, v.camera);
		}
		doc.set_reduced_motion(true);
		press(&mut doc, Key::Escape);
		assert_eq!(doc.painted::<Viewport>(el).unwrap().camera, home);
	}
}
