//! Change the frame around a live view, never the view or the session tree.
use stencil_ui::{PointerButton, css::Length};

use super::{
	DesktopRoot, Document, EventKind, MenuItem, NodeId, Placement, Side, Sidebar, Sides, Tern, rail,
	save, view,
};

const TILE: u16 = 420;
struct Defaults {
	sidebar: u16,
	tile:    u16,
}
struct Covered(Option<u64>);

pub(super) fn follow(app: &mut Tern, root: NodeId) {
	// The temporary launch shell isn't a user navigation. Establish the
	// covered pane only after Tern adopts the daemon's actual tab tree.
	if !app.session.local_settled() {
		return;
	}
	let Some(host) = app.ui.state::<Sides>(root).and_then(|s| s.full_host()) else {
		return;
	};
	let focus = app.session.focus_id();
	match app.ui.state::<Covered>(host) {
		None => app.ui.set_state(host, Covered(focus)),
		Some(c) if c.0 != focus => {
			restore(app);
		},
		_ => {},
	}
}

pub(super) fn menu(root: NodeId, i: usize, current: Placement) -> MenuItem {
	let items = [
		("Sidebar", Placement::Sidebar),
		("Tile beside workspace", Placement::Tile),
		("Float over workspace", Placement::Float),
		("Fill workspace", Placement::Full),
	]
	.into_iter()
	.map(|(label, to)| {
		MenuItem::new(label)
			.checked(current == to)
			.on_click(move |doc: &mut Document| {
				view::defer(doc, move |app| change(app, root, i, to));
			})
	})
	.collect();
	MenuItem::submenu("Placement", items)
}

fn change(app: &mut Tern, root: NodeId, i: usize, to: Placement) {
	let Some(mut sides) = app.ui.take_state::<Sides>(root) else {
		return;
	};
	leave_full(app, &mut sides, 1 - i);
	apply(app, &mut sides.0[i], to);
	save(app, root, sides);
}

pub(super) fn leave_full(app: &mut Tern, sides: &mut Sides, i: usize) -> bool {
	let side = &mut sides.0[i];
	if side.config.placement != Placement::Full {
		return false;
	}
	apply(app, side, Placement::Sidebar);
	true
}

pub(super) fn restore(app: &mut Tern) -> bool {
	let Some(&DesktopRoot(root)) = app.ui.state::<DesktopRoot>(app.ui.root()) else {
		return false;
	};
	let Some(i) = app.ui.state::<Sides>(root).and_then(|s| {
		s.0.iter()
			.position(|s| s.config.placement == Placement::Full)
	}) else {
		return false;
	};
	change(app, root, i, Placement::Sidebar);
	true
}

pub(super) fn apply(app: &mut Tern, side: &mut Side, to: Placement) {
	let ui = &mut app.ui;
	let host = side.host;
	side.config.placement = to;
	let work = to != Placement::Sidebar;
	ui.toggle_class(host, "ws-work", work);
	ui.toggle_class(host, "ws-tile", to == Placement::Tile);
	ui.toggle_class(host, "ws-full", to == Placement::Full);
	ui.toggle_class(host, "ws-float", to == Placement::Float);
	ui.set_native_hole(host, matches!(to, Placement::Float | Placement::Full));
	let width = if work {
		side.config.tile_width.unwrap_or(TILE)
	} else {
		side.config.width
	};
	let html = ui.root();
	ui.style(html)
		.var(&side.width_var, Length::Px(f32::from(width)));
	let defaults = ui.state::<Defaults>(host).expect("mounted column");
	let reset = if work {
		defaults.tile
	} else {
		defaults.sidebar
	};
	ui.set_state(host, rail::ResetWidth(reset));
	if let Some(&grip) = ui
		.children(host)
		.iter()
		.find(|&&n| ui.has_class(n, "su-grip"))
	{
		ui.set_attr(grip, "aria-valuenow", width.to_string());
	}
	if to == Placement::Full {
		if app.session.local_settled() {
			ui.set_state(host, Covered(app.session.focus_id()));
		}
		ui.focus(host);
	} else {
		ui.take_state::<Covered>(host);
	}
}

#[derive(Clone, Copy)]
struct Grab {
	x:     f32,
	y:     f32,
	scale: f32,
	right: bool,
}

pub(super) fn install(app: &mut Tern, side: &mut Side, root: NodeId, i: usize, base: &Sidebar) {
	let host = side.host;
	app.ui
		.set_state(host, Defaults { sidebar: base.width, tile: base.tile_width.unwrap_or(TILE) });
	app.ui.set_attr(host, "tabindex", "-1");
	apply(app, side, side.config.placement);
	let ui = &mut app.ui;
	ui.on(host, EventKind::PointerDown, move |doc, ev| {
		if ev.button != PointerButton::Primary
			|| !doc.has_class(host, "ws-float")
			|| !(doc.has_class(ev.target, "ws-header") || doc.has_class(ev.target, "ft-head"))
		{
			return;
		}
		let rect = doc.rect_now(host).raw();
		let scale = doc.current_zoom(host);
		let right = i == 1;
		let x = if right { rect.x + rect.w } else { rect.x };
		doc.set_state(host, Grab { x: ev.x - x, y: ev.y - rect.y, scale, right });
		doc.set_pointer_capture(host);
		ev.prevent();
		ev.stop();
	});
	ui.on(host, EventKind::PointerMove, move |doc, ev| {
		let Some(&grab) = doc.state::<Grab>(host) else {
			return;
		};
		let x = ev.x - grab.x;
		let x = if grab.right {
			doc.rect(doc.body()).raw().w - x
		} else {
			x
		};
		doc.style(host).var("--ws-x", Length::Px(x / grab.scale));
		doc.style(host)
			.var("--ws-y", Length::Px((ev.y - grab.y) / grab.scale));
	});
	for kind in [EventKind::PointerUp, EventKind::PointerCancel, EventKind::LostPointerCapture] {
		ui.on(host, kind, move |doc, _| {
			if doc.take_state::<Grab>(host).is_some() && kind != EventKind::LostPointerCapture {
				doc.release_pointer_capture();
			}
		});
	}
	ui.on(host, EventKind::KeyDown, move |doc, ev| {
		if doc.has_class(host, "ws-full")
			&& ev.key == Some(stencil_ui::Key::Escape)
			&& !doc.layer_owns_keys()
		{
			ev.stop();
			ev.prevent();
			view::defer(doc, move |app| change(app, root, i, Placement::Sidebar));
		}
	});
}
