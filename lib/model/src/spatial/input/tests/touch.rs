use super::*;

fn graph() -> Scene {
	let mut data = scene();
	data.points[1].position = Vec3::new(-6.0, 0.0, 0.0);
	data.points[2].position = Vec3::new(6.0, 0.0, 0.0);
	for point in &mut data.points {
		point.radius = 0.002;
	}
	data.constellation = Some(Constellation {
		charges: vec![0.0; 3],
		springs: vec![Spring { distance: 12.0, strength: 0.0 }],
		range:   100.0,
		stars:   0,
	});
	data
}

fn mounted(scale: f32, zoom: f32, data: Scene) -> (Document, NodeId) {
	let (mut doc, el) = mount();
	doc.set_viewport(1000.0, 800.0, scale);
	doc.style(el)
		.text(Property::Position, "absolute")
		.set(Property::Left, 48.0)
		.set(Property::Top, 64.0)
		.set(Property::Zoom, zoom)
		.text(Property::TouchAction, "pinch-zoom");
	assert!(Viewport::show(&mut doc, el, data));
	doc.update(0.0);
	(doc, el)
}

fn bounds(doc: &mut Document, el: NodeId) -> (Vec2, Vec2) {
	let rect = doc.rect(el).raw();
	(Vec2::new(rect.x, rect.y), Vec2::new(rect.w, rect.h))
}

fn finger(id: u32) -> Pointer {
	// The platform reserves pointer 1 for the mouse.
	Pointer {
		kind: PointerType::Touch,
		id: id + 1,
		primary: id == 1,
		pressure: 0.5,
		..Pointer::MOUSE
	}
}

fn down(doc: &mut Document, id: u32, at: Vec2, clicks: u32) {
	doc.handle_input(InputEvent::PointerDown {
		x: at.x,
		y: at.y,
		button: PointerButton::Primary,
		clicks,
		pointer: finger(id),
		mods: Modifiers::default(),
	});
}

fn moved(doc: &mut Document, id: u32, at: Vec2) {
	doc.handle_input(InputEvent::PointerMove {
		x:       at.x,
		y:       at.y,
		pointer: finger(id),
		mods:    Modifiers::default(),
	});
}

fn up(doc: &mut Document, id: u32, at: Vec2) {
	doc.handle_input(InputEvent::PointerUp {
		x:       at.x,
		y:       at.y,
		button:  PointerButton::Primary,
		pointer: finger(id),
		mods:    Modifiers::default(),
	});
}

fn tap(doc: &mut Document, at: Vec2, clicks: u32) {
	down(doc, 1, at, clicks);
	up(doc, 1, at);
}

fn point(doc: &mut Document, el: NodeId, index: usize) -> Vec2 {
	let (origin, size) = bounds(doc, el);
	let v = doc.painted::<Viewport>(el).unwrap();
	origin
		+ v.camera
			.screen(v.scene.points[index].position, size)
			.unwrap()
			.0
}

fn camera(doc: &Document, el: NodeId) -> Camera {
	doc.painted::<Viewport>(el).unwrap().camera
}

fn advance(doc: &mut Document, el: NodeId, now: f64) {
	doc.update(now);
	doc.painted_mut::<Viewport>(el).unwrap().step(now, false);
}

fn actions(doc: &Document, el: NodeId) -> &[Interaction] {
	doc.state::<Vec<Interaction>>(el).unwrap()
}

#[test]
fn background_finger_orbits_in_window_points_at_device_and_css_scales() {
	for (scale, zoom) in [(1.0, 1.0), (3.0, 1.5)] {
		let (mut doc, el) = mounted(scale, zoom, graph());
		let (origin, size) = bounds(&mut doc, el);
		let at = origin + Vec2::new(30.0, 35.0);
		let delta = Vec2::new(40.0, -25.0);
		let before = camera(&doc, el);
		down(&mut doc, 1, at, 1);
		assert!(doc.input().raw_touches(), "the host must deliver contacts to the stock arena");
		moved(&mut doc, 1, at + delta);
		up(&mut doc, 1, at + delta);
		let mut expected = before;
		expected
			.orbit(delta * (std::f32::consts::TAU / (size.y * stencil_mesh::orbit::RADIANS_PER_PX)));
		assert_eq!(camera(&doc, el), expected);
		assert!(
			expected
				.screen(Vec3::ZERO, size)
				.unwrap()
				.0
				.distance(size * 0.5)
				< 0.001
		);
		assert_ne!(before.screen(Vec3::X, size), expected.screen(Vec3::X, size));
		advance(&mut doc, el, 1000.0);
		assert_eq!(camera(&doc, el), expected, "lifting does not replay delayed steering");
		assert!(actions(&doc, el).is_empty(), "orbit must not select or move a star");
		assert!(doc.painted::<Viewport>(el).unwrap().drag.is_none());
		assert_eq!(Viewport::pointer_lock(&doc), None);
	}
}

#[test]
fn pinch_uses_incremental_scale_and_finger_centroid_even_after_tracking() {
	let (mut doc, el) = mounted(3.0, 1.5, graph());
	let selected = point(&mut doc, el, 2);
	tap(&mut doc, selected, 1);
	advance(&mut doc, el, 320.0);
	doc.state_mut::<Vec<Interaction>>(el).unwrap().clear();
	let (origin, size) = bounds(&mut doc, el);
	let a = Vec2::new(35.0, 50.0);
	let b = Vec2::new(115.0, 50.0);
	let before = camera(&doc, el);
	down(&mut doc, 1, origin + a, 1);
	assert!(doc.input().raw_touches());
	down(&mut doc, 2, origin + b, 1);
	assert_eq!(camera(&doc, el), before, "neutral Began does not move the camera");
	assert!(doc.painted::<Viewport>(el).unwrap().drag.is_none());
	let first = Vec2::new(155.0, 50.0);
	let anchor = a.midpoint(first);
	let world = before.drag_point(Vec3::new(6.0, 0.0, 0.0), anchor - size * 0.5, size);
	moved(&mut doc, 2, origin + first);
	let mut expected = before;
	expected.zoom(1.5, anchor, size);
	assert_eq!(camera(&doc, el), expected);
	assert!(expected.screen(world, size).unwrap().0.distance(anchor) < 0.001);
	assert!(doc.painted::<Viewport>(el).unwrap().target.is_none());
	let last = Vec2::new(195.0, 50.0);
	moved(&mut doc, 2, origin + last);
	expected.zoom(160.0 / 120.0, a.midpoint(last), size);
	assert_eq!(camera(&doc, el), expected);
	assert!((expected.zoom_ratio() / before.zoom_ratio() - 2.0).abs() < 0.0001);
	up(&mut doc, 1, origin + a);
	moved(&mut doc, 2, origin + last + Vec2::splat(40.0));
	down(&mut doc, 3, origin + a, 1);
	moved(&mut doc, 3, origin + a + Vec2::splat(20.0));
	up(&mut doc, 2, origin + last);
	up(&mut doc, 3, origin + a);
	advance(&mut doc, el, 1500.0);
	assert_eq!(camera(&doc, el), expected, "remaining contacts cannot select, orbit or coast");
	assert!(actions(&doc, el).is_empty());
	assert_eq!(doc.painted::<Viewport>(el).unwrap().names(), ["right"]);
	assert!(!doc.input().raw_touches());
	down(&mut doc, 1, origin + a, 1);
	moved(&mut doc, 1, origin + a + Vec2::new(30.0, 20.0));
	up(&mut doc, 1, origin + a + Vec2::new(30.0, 20.0));
	assert_ne!(camera(&doc, el), expected, "the next fresh contact can orbit");
}

#[test]
fn two_fingers_twist_clockwise_about_their_centroid_without_zoom() {
	let (mut doc, el) = mounted(2.0, 1.0, graph());
	let (origin, size) = bounds(&mut doc, el);
	let a = Vec2::new(60.0, 40.0);
	let b = Vec2::new(140.0, 40.0);
	let end = Vec2::new(60.0, 120.0);
	let anchor = a.midpoint(end);
	let before = camera(&doc, el);
	let world = before.drag_point(Vec3::ZERO, anchor - size * 0.5, size);
	down(&mut doc, 1, origin + a, 1);
	down(&mut doc, 2, origin + b, 1);
	moved(&mut doc, 2, origin + end);
	let after = camera(&doc, el);
	assert!((after.zoom_ratio() - before.zoom_ratio()).abs() < 0.0001);
	assert!(after.screen(world, size).unwrap().0.distance(anchor) < 0.001);
	let direction = after.screen(world + Vec3::X, size).unwrap().0 - anchor;
	assert!(
		direction.y > 0.0 && direction.x.abs() < 0.001,
		"a clockwise twist turns right into down"
	);
	up(&mut doc, 2, origin + end);
	up(&mut doc, 1, origin + a);
	advance(&mut doc, el, 1000.0);
	assert_eq!(camera(&doc, el), after);
	assert!(actions(&doc, el).is_empty());
}

#[test]
fn pinch_cancels_marker_grabs_and_orbit_momentum_without_committing_either() {
	for marker in [false, true] {
		let mut data = graph();
		data.motion = Some(Motion { snap: 0.0, ..Default::default() });
		let (mut doc, el) = mounted(1.0, 1.0, data);
		let (origin, _) = bounds(&mut doc, el);
		let start = if marker {
			point(&mut doc, el, 2)
		} else {
			origin + Vec2::new(35.0, 40.0)
		};
		let original = doc.painted::<Viewport>(el).unwrap().scene.points[2].position;
		down(&mut doc, 1, start, 1);
		doc.update(17.0);
		moved(&mut doc, 1, start + Vec2::new(30.0, 10.0));
		advance(&mut doc, el, 33.0);
		let before = camera(&doc, el);
		let second = origin + Vec2::new(300.0, 80.0);
		down(&mut doc, 2, second, 1);
		assert_eq!(camera(&doc, el), before);
		assert!(doc.painted::<Viewport>(el).unwrap().drag.is_none());
		assert_eq!(doc.painted::<Viewport>(el).unwrap().scene.points[2].position, original);
		doc.handle_input(InputEvent::PointerCancel { id: finger(2).id });
		moved(&mut doc, 1, start + Vec2::splat(70.0));
		up(&mut doc, 1, start);
		advance(&mut doc, el, 2000.0);
		assert_eq!(camera(&doc, el), before);
		assert_eq!(doc.painted::<Viewport>(el).unwrap().scene.points[2].position, original);
		assert!(
			actions(&doc, el)
				.iter()
				.all(|a| matches!(a, Interaction::Hover(_)))
		);
	}
}

#[test]
fn finger_pick_finds_the_nearest_tiny_star_and_tracks_without_changing_pose_scale() {
	let mut data = graph();
	data.points[0].position.z = 1.0;
	data.points[1].position.x = -0.2;
	data.points[2].position.x = 0.8;
	let (mut doc, el) = mounted(3.0, 1.0, data);
	let (_, size) = bounds(&mut doc, el);
	let at = point(&mut doc, el, 2) + Vec2::new(14.0, 0.0);
	let before = camera(&doc, el);
	// A mouse keeps its narrow picking radius.
	doc.handle_input(InputEvent::PointerDown {
		x:       at.x,
		y:       at.y,
		button:  PointerButton::Primary,
		clicks:  1,
		pointer: Pointer::MOUSE,
		mods:    Modifiers::default(),
	});
	lift(&mut doc, at.x, at.y, PointerButton::Primary);
	assert!(doc.painted::<Viewport>(el).unwrap().selected.is_empty());
	tap(&mut doc, at, 1);
	assert_eq!(
		actions(&doc, el).last(),
		Some(&Interaction::Select(Some("right".into()), vec!["right".into()], false))
	);
	let v = doc.painted::<Viewport>(el).unwrap();
	assert_eq!(v.names(), ["right"]);
	assert!(v.target.as_ref().unwrap().track);
	assert_eq!(v.history.len(), 1);
	assert_eq!(v.camera, before);
	drop(v);
	advance(&mut doc, el, 160.0);
	let midway = camera(&doc, el);
	assert_ne!(midway, before);
	advance(&mut doc, el, 320.0);
	let after = camera(&doc, el);
	assert_eq!(after, before.tracked(Vec3::new(0.8, 0.0, 0.0)));
	assert_eq!(after.zoom_ratio(), before.zoom_ratio());
	assert!(
		after
			.screen(Vec3::new(0.8, 0.0, 0.0), size)
			.unwrap()
			.0
			.distance(size * 0.5)
			< 0.001
	);
	// A selected star can be tapped again after navigating away.
	press(&mut doc, Key::Left);
	let panned = camera(&doc, el);
	let at = point(&mut doc, el, 2);
	tap(&mut doc, at, 1);
	assert!(
		doc.painted::<Viewport>(el)
			.unwrap()
			.target
			.as_ref()
			.unwrap()
			.track
	);
	assert_eq!(doc.painted::<Viewport>(el).unwrap().history.len(), 2);
	advance(&mut doc, el, 640.0);
	assert_eq!(camera(&doc, el), panned.tracked(Vec3::new(0.8, 0.0, 0.0)));
}

#[test]
fn double_tap_frames_smoothly_without_inspection_and_empty_double_tap_returns_home() {
	let (mut doc, el) = mounted(2.0, 1.25, graph());
	let at = point(&mut doc, el, 2);
	tap(&mut doc, at, 1);
	advance(&mut doc, el, 160.0);
	assert!(at.distance(point(&mut doc, el, 2)) > 22.0);
	let before = camera(&doc, el);
	tap(&mut doc, at, 2);
	let goal = {
		let v = doc.painted::<Viewport>(el).unwrap();
		assert!(v.flight.is_some());
		assert_eq!(v.history.len(), 2);
		assert_eq!(v.camera, before, "focus starts from the current pose");
		before.framed(&v.scene.points, &[2])
	};
	assert_eq!(actions(&doc, el).last(), Some(&Interaction::Focus(None, vec!["right".into()])));
	assert!(
		!actions(&doc, el)
			.iter()
			.any(|a| matches!(a, Interaction::Refocus(..)))
	);
	advance(&mut doc, el, 240.0);
	assert_ne!(camera(&doc, el), before);
	assert_ne!(camera(&doc, el), goal);
	advance(&mut doc, el, 480.0);
	assert_eq!(camera(&doc, el), goal);
	let (origin, _) = bounds(&mut doc, el);
	let empty = origin + Vec2::new(25.0, 25.0);
	tap(&mut doc, empty, 1);
	tap(&mut doc, empty, 2);
	assert_eq!(actions(&doc, el).last(), Some(&Interaction::Home));
	assert_eq!(camera(&doc, el), goal, "overview also starts a flight instead of snapping");
	assert!(doc.painted::<Viewport>(el).unwrap().history.is_empty());
	advance(&mut doc, el, 560.0);
	assert_ne!(camera(&doc, el), goal);
	advance(&mut doc, el, 800.0);
	let v = doc.painted::<Viewport>(el).unwrap();
	assert_eq!(v.camera, v.home);
	assert!(v.target.is_none());
	assert!(v.selected.is_empty());
}

#[test]
fn host_selection_arriving_mid_drag_does_not_drop_the_next_gesture() {
	let (mut doc, el) = mounted(2.0, 1.0, graph());
	let (origin, _) = bounds(&mut doc, el);
	let at = origin + Vec2::splat(30.0);
	down(&mut doc, 1, at, 1);
	moved(&mut doc, 1, at + Vec2::new(25.0, 0.0));
	let mut update = graph();
	update.selection = Some([2].into_iter().collect());
	assert!(Viewport::show(&mut doc, el, update));
	let before = camera(&doc, el);
	let end = at + Vec2::new(50.0, 0.0);
	moved(&mut doc, 1, end);
	up(&mut doc, 1, end);
	assert_ne!(camera(&doc, el), before);
	assert_eq!(doc.painted::<Viewport>(el).unwrap().names(), ["right"]);
	assert!(actions(&doc, el).is_empty());
}

#[test]
fn finger_star_drag_still_commits_a_move_instead_of_tracking_or_focusing() {
	let (mut doc, el) = mounted(3.0, 1.5, graph());
	let (_, size) = bounds(&mut doc, el);
	let start = point(&mut doc, el, 2);
	let before = camera(&doc, el);
	let original = doc.painted::<Viewport>(el).unwrap().scene.points[2].position;
	let delta = Vec2::new(35.0, -20.0);
	down(&mut doc, 1, start, 1);
	moved(&mut doc, 1, start + delta);
	up(&mut doc, 1, start + delta);
	let v = doc.painted::<Viewport>(el).unwrap();
	assert_eq!(v.scene.points[2].position, before.drag_point(original, delta, size));
	assert_eq!(v.camera.screen(Vec3::ZERO, size), before.screen(Vec3::ZERO, size));
	assert_eq!(v.camera.zoom_ratio(), before.zoom_ratio());
	assert!(v.target.is_none());
	assert!(v.selected.is_empty());
	assert!(v.drag.is_none());
	drop(v);
	assert!(
		actions(&doc, el)
			.iter()
			.any(|a| matches!(a, Interaction::Move(id, _) if id == "right"))
	);
	assert!(
		!actions(&doc, el)
			.iter()
			.any(|a| matches!(a, Interaction::Select(..) | Interaction::Focus(..)))
	);
}

#[test]
fn anchored_controls_keep_their_taps_while_an_independent_finger_orbits() {
	let mut data = graph();
	data.info.anchors.push(Anchor {
		point:    0,
		width:    84.0,
		height:   32.0,
		show:     Reveal::Always,
		min_zoom: 0.0,
	});
	let (mut doc, el) = mounted(1.0, 1.0, data);
	let slot = Viewport::anchor_slots(&doc, el)[0];
	doc.style(slot).text(Property::Position, "absolute");
	let button = doc.create(Tag::Button);
	doc.append(slot, button);
	doc.style(button)
		.set(Property::Width, 84.0)
		.set(Property::Height, 32.0);
	doc.set_state(button, 0u32);
	doc.on_event(button, EventKind::Click, |doc, ev| {
		*doc.state_mut::<u32>(ev.current).unwrap() += 1;
	});
	doc.update(1.0);
	let rect = doc.rect(button).raw();
	let at = Vec2::new(rect.x + rect.w * 0.5, rect.y + rect.h * 0.5);
	let (origin, _) = bounds(&mut doc, el);
	let empty = origin + Vec2::new(25.0, 25.0);
	let before = camera(&doc, el);
	down(&mut doc, 1, at, 1);
	down(&mut doc, 2, empty, 1);
	moved(&mut doc, 2, empty + Vec2::new(30.0, 20.0));
	up(&mut doc, 2, empty + Vec2::new(30.0, 20.0));
	up(&mut doc, 1, at);
	assert_eq!(*doc.state::<u32>(button).unwrap(), 1);
	assert_ne!(camera(&doc, el), before);
	let before = camera(&doc, el);
	let rect = doc.rect(button).raw();
	tap(&mut doc, Vec2::new(rect.x + rect.w * 0.5, rect.y + rect.h * 0.5), 2);
	assert_eq!(*doc.state::<u32>(button).unwrap(), 2);
	assert_eq!(camera(&doc, el), before);
	assert!(actions(&doc, el).is_empty());
}

#[test]
fn mouse_cannot_steal_a_finger_drag_and_desktop_double_click_keeps_inspection() {
	let (mut doc, el) = mounted(1.0, 1.0, graph());
	let (origin, _) = bounds(&mut doc, el);
	let empty = origin + Vec2::new(25.0, 25.0);
	let before = camera(&doc, el);
	down(&mut doc, 1, empty, 1);
	pull(&mut doc, empty.x, empty.y, 20.0, PointerButton::Primary);
	lift(&mut doc, empty.x + 20.0, empty.y, PointerButton::Primary);
	assert_eq!(camera(&doc, el), before);
	assert!(doc.painted::<Viewport>(el).unwrap().drag.is_some());
	moved(&mut doc, 1, empty + Vec2::new(30.0, 10.0));
	up(&mut doc, 1, empty + Vec2::new(30.0, 10.0));
	assert_ne!(camera(&doc, el), before);
	let before = camera(&doc, el);
	let at = point(&mut doc, el, 2);
	doc.handle_input(InputEvent::PointerDown {
		x:       at.x,
		y:       at.y,
		button:  PointerButton::Primary,
		clicks:  2,
		pointer: Pointer::MOUSE,
		mods:    Modifiers::default(),
	});
	lift(&mut doc, at.x, at.y, PointerButton::Primary);
	assert_eq!(camera(&doc, el), before);
	assert_eq!(
		actions(&doc, el).last(),
		Some(&Interaction::Refocus(Some("right".into()), vec!["right".into()]))
	);
	assert!(doc.painted::<Viewport>(el).unwrap().history.is_empty());
}
