use super::*;

fn graph() -> Scene {
	Scene {
		constellation: Some(Constellation {
			charges: vec![-10.; 3],
			springs: vec![Spring { distance: 16., strength: 1. }],
			range:   100.,
			stars:   0,
		}),
		..scene()
	}
}

fn mounted() -> (Document, NodeId) {
	let (mut doc, el) = mount();
	assert!(Viewport::show(&mut doc, el, graph()));
	doc.focus(el);
	(doc, el)
}

fn steer(doc: &mut Document, el: NodeId) {
	pull(doc, 100., 100., 0., PointerButton::Secondary);
	press(doc, Key::Char('w'));
	assert_eq!(Viewport::pointer_lock(doc), Some(el));
}

fn release(doc: &mut Document, key: char) {
	doc.handle_input(InputEvent::KeyUp {
		key:      Key::Char(key),
		mods:     Modifiers::default(),
		physical: Default::default(),
	});
}

fn turn(delta: Vec2) -> Vec2 {
	delta * (std::f32::consts::TAU / (300. * stencil_mesh::orbit::RADIANS_PER_PX))
}

#[test]
fn relative_steering_continues_beyond_pane_bounds_and_multiple_full_turns() {
	let (mut doc, el) = mounted();
	steer(&mut doc, el);
	let mut expected = doc.painted::<Viewport>(el).unwrap().camera;
	// Sixteen quarter turns travel three pane widths without any absolute
	// pointer movement. Every sample must still turn about the eye.
	for _ in 0..16 {
		let before = expected;
		expected.look(turn(Vec2::new(75., 0.)));
		Viewport::pointer_delta(&mut doc, el, 75., 0.);
		let actual = doc.painted::<Viewport>(el).unwrap().camera;
		assert_ne!(actual, before);
		assert_eq!(actual, expected);
		assert_eq!(Viewport::pointer_lock(&doc), Some(el));
	}
}

#[test]
fn relative_steering_preserves_subpixel_samples_without_a_drag_threshold() {
	let (mut doc, el) = mounted();
	steer(&mut doc, el);
	let mut expected = doc.painted::<Viewport>(el).unwrap().camera;
	for _ in 0..64 {
		let before = expected;
		expected.look(turn(Vec2::new(0.125, -0.0625)));
		Viewport::pointer_delta(&mut doc, el, 0.125, -0.0625);
		let actual = doc.painted::<Viewport>(el).unwrap().camera;
		assert_ne!(actual, before);
		assert_eq!(actual, expected);
	}
}

#[test]
fn releasing_wasd_resumes_absolute_orbit_from_the_locked_pointer_anchor() {
	let (mut doc, el) = mounted();
	doc.set_reduced_motion(true);
	steer(&mut doc, el);
	Viewport::pointer_delta(&mut doc, el, 1200., 45.);
	let before = doc.painted::<Viewport>(el).unwrap().camera;
	release(&mut doc, 'w');
	assert_eq!(Viewport::pointer_lock(&doc), None);
	assert_eq!(doc.painted::<Viewport>(el).unwrap().camera, before);
	Viewport::pointer_delta(&mut doc, el, 200., 100.);
	assert_eq!(doc.painted::<Viewport>(el).unwrap().camera, before);
	// Unlock restores the OS pointer at its original position, not at the
	// accumulated relative displacement. The first small move works normally.
	doc.handle_input(InputEvent::PointerMove {
		x:       101.,
		y:       102.,
		pointer: Pointer::MOUSE,
		mods:    Modifiers::default(),
	});
	let mut expected = before;
	expected.orbit(turn(Vec2::new(1., 2.)));
	assert_eq!(doc.painted::<Viewport>(el).unwrap().camera, expected);
	lift(&mut doc, 101., 102., PointerButton::Secondary);
	assert_eq!(doc.painted::<Viewport>(el).unwrap().camera, expected);
}

#[test]
fn releasing_the_right_button_does_not_apply_an_absolute_pointer_jump() {
	let (mut doc, el) = mounted();
	doc.set_reduced_motion(true);
	steer(&mut doc, el);
	Viewport::pointer_delta(&mut doc, el, -900., 75.);
	let before = doc.painted::<Viewport>(el).unwrap().camera;
	lift(&mut doc, 100., 100., PointerButton::Secondary);
	assert_eq!(Viewport::pointer_lock(&doc), None);
	assert_eq!(doc.painted::<Viewport>(el).unwrap().camera, before);
	Viewport::pointer_delta(&mut doc, el, 50., 50.);
	assert_eq!(doc.painted::<Viewport>(el).unwrap().camera, before);
	release(&mut doc, 'w');
	pull(&mut doc, 100., 100., 4., PointerButton::Secondary);
	let mut expected = before;
	expected.orbit(turn(Vec2::new(4., 0.)));
	assert_eq!(doc.painted::<Viewport>(el).unwrap().camera, expected);
}

#[test]
fn escape_and_external_unlock_cancel_flight_without_changing_the_view() {
	for external in [false, true] {
		let (mut doc, el) = mounted();
		steer(&mut doc, el);
		Viewport::pointer_delta(&mut doc, el, 80., -20.);
		let before = doc.painted::<Viewport>(el).unwrap().camera;
		if external {
			Viewport::pointer_unlocked(&mut doc, el);
		} else {
			press(&mut doc, Key::Escape);
		}
		assert_eq!(Viewport::pointer_lock(&doc), None);
		Viewport::pointer_delta(&mut doc, el, 200., 100.);
		doc.painted_mut::<Viewport>(el)
			.unwrap()
			.advance(100., false);
		assert_eq!(doc.painted::<Viewport>(el).unwrap().camera, before);
		doc.handle_input(InputEvent::PointerMove {
			x:       350.,
			y:       250.,
			pointer: Pointer::MOUSE,
			mods:    Modifiers::default(),
		});
		assert_eq!(doc.painted::<Viewport>(el).unwrap().camera, before);
		press(&mut doc, Key::Char('w'));
		assert_eq!(Viewport::pointer_lock(&doc), None);
	}
}

#[test]
fn focus_loss_revokes_relative_steering_and_does_not_relock_on_return() {
	for window in [false, true] {
		let (mut doc, el) = mounted();
		steer(&mut doc, el);
		Viewport::pointer_delta(&mut doc, el, 20., 10.);
		let before = doc.painted::<Viewport>(el).unwrap().camera;
		if window {
			doc.handle_input(InputEvent::WindowFocus(false));
			doc.update(doc.now + 17.);
			doc.run_callbacks();
		} else {
			doc.blur();
			doc.dispatch_pending();
		}
		assert_eq!(Viewport::pointer_lock(&doc), None);
		Viewport::pointer_delta(&mut doc, el, 50., 50.);
		assert_eq!(doc.painted::<Viewport>(el).unwrap().camera, before);
		if window {
			doc.handle_input(InputEvent::WindowFocus(true));
		} else {
			doc.focus(el);
		}
		assert_eq!(Viewport::pointer_lock(&doc), None);
		Viewport::pointer_delta(&mut doc, el, 50., 50.);
		assert_eq!(doc.painted::<Viewport>(el).unwrap().camera, before);
	}
}

#[test]
fn pointer_lock_requires_graph_flight_and_the_right_button_chord() {
	for button in [PointerButton::Primary, PointerButton::Auxiliary, PointerButton::Secondary] {
		let (mut doc, el) = mounted();
		assert_eq!(Viewport::pointer_lock(&doc), None);
		pull(&mut doc, 100., 100., 0., button);
		assert_eq!(Viewport::pointer_lock(&doc), None);
		press(&mut doc, Key::Char('w'));
		assert_eq!(Viewport::pointer_lock(&doc), (button == PointerButton::Secondary).then_some(el));
	}
	let (mut doc, el) = mounted();
	press(&mut doc, Key::Char('w'));
	assert_eq!(Viewport::pointer_lock(&doc), None);
	pull(&mut doc, 100., 100., 0., PointerButton::Secondary);
	assert_eq!(Viewport::pointer_lock(&doc), Some(el));

	let (mut doc, el) = mount();
	doc.focus(el);
	pull(&mut doc, 100., 100., 0., PointerButton::Secondary);
	press(&mut doc, Key::Char('w'));
	assert_eq!(Viewport::pointer_lock(&doc), None);
	let before = doc.painted::<Viewport>(el).unwrap().camera;
	Viewport::pointer_delta(&mut doc, el, 50., 50.);
	assert_eq!(doc.painted::<Viewport>(el).unwrap().camera, before);
}

#[test]
fn relative_deltas_and_unlock_notifications_belong_only_to_the_steering_viewport() {
	let (mut doc, el) = mounted();
	let other = doc.create(Tag::Div);
	doc.append(doc.body(), other);
	doc.style(other)
		.set(Property::Width, 400.)
		.set(Property::Height, 300.);
	assert!(Viewport::show(&mut doc, other, graph()));
	doc.update(0.);
	steer(&mut doc, el);
	let before = doc.painted::<Viewport>(el).unwrap().camera;
	let idle = doc.painted::<Viewport>(other).unwrap().camera;
	Viewport::pointer_delta(&mut doc, other, 100., 50.);
	Viewport::pointer_unlocked(&mut doc, other);
	assert_eq!(doc.painted::<Viewport>(other).unwrap().camera, idle);
	assert_eq!(doc.painted::<Viewport>(el).unwrap().camera, before);
	assert_eq!(Viewport::pointer_lock(&doc), Some(el));
	Viewport::pointer_delta(&mut doc, el, 10., 5.);
	assert_ne!(doc.painted::<Viewport>(el).unwrap().camera, before);
	assert_eq!(doc.painted::<Viewport>(other).unwrap().camera, idle);
	doc.focus(other);
	doc.dispatch_pending();
	assert_eq!(Viewport::pointer_lock(&doc), None);
	let stopped = doc.painted::<Viewport>(el).unwrap().camera;
	Viewport::pointer_delta(&mut doc, el, 100., 50.);
	assert_eq!(doc.painted::<Viewport>(el).unwrap().camera, stopped);
}
