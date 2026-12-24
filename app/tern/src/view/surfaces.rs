//! A desktop frame is two passes over four edges. Docked strips consume the
//! remaining rectangle. Ornaments consume a second rectangle over that stage,
//! never terminal cells. Keep Tern's actual tab lists, widgets and pane tree.

mod actions;
mod components;
#[cfg(native)]
mod desktop;
mod rail;

use std::{fmt::Write as _, rc::Rc};

use stencil_ui::{EventKind, NodeId, Tag, ui};

use super::Tern;
use crate::settings::{
	Layout,
	surfaces::{Axis, Edge, Material, Size, Surface},
};

const SHEET: &str = "tern:surface-geometry";

struct Mounted {
	plan:   Vec<Surface>,
	bars:   Vec<NodeId>,
	widths: Vec<Rc<str>>,
}

pub(super) fn plan(app: &Tern) -> Option<&[Surface]> {
	let plan = app.session.settings.surfaces.as_deref()?;
	#[cfg(not(native))]
	if matches!(plan, [Surface::Desktop { .. }]) {
		return None;
	}
	(super::shell::layout(app) == Some(Layout::Tiles)).then_some(plan)
}

#[cfg(native)]
pub(super) fn focus_workspace(app: &mut Tern) -> bool {
	desktop::focus_workspace(app)
}

pub(super) fn tabs(plan: &[Surface]) -> Option<Edge> {
	plan.iter().find_map(|s| match s {
		Surface::Desktop { .. } => Some(Edge::Top),
		Surface::Tabs { edge } => Some(*edge),
		_ => None,
	})
}

pub(super) fn widgets(plan: &[Surface]) -> Option<Edge> {
	plan.iter().find_map(|s| match s {
		Surface::Widgets { edge, .. } => Some(*edge),
		_ => None,
	})
}

pub(super) fn right(app: &Tern) -> bool {
	plan(app).and_then(tabs) == Some(Edge::Right)
}

/// Whether a pointer is dragging a rail's or a sidebar's edge.
pub(super) fn resizing(app: &Tern) -> bool {
	rail::active(&app.ui)
}

/// Moves a dragged rail's edge to where its pointer last asked, once per
/// frame.
pub(super) fn tick(app: &mut Tern) {
	rail::tick(&mut app.ui);
	#[cfg(desktop)]
	desktop::tick(app);
}

/// Geometry is in the frame's logical px. Reference live CSS lengths, not
/// measurements from the previous frame: resizing, zoom, sidebar reveal and
/// widget visibility need no second layout or regenerated sheet.
struct Frame {
	insets: [String; 4],
	css:    String,
}

impl Frame {
	fn place(
		&mut self,
		selector: &str,
		edge: Edge,
		size: &str,
		reserve: &str,
		floating: bool,
		extra: &str,
	) {
		let i = edge as usize;
		let gap = if floating { 10 } else { 0 };
		let _ = write!(self.css, "html:root.lay-tiles.tn-composed {selector} {{");
		for (j, side) in ["top", "right", "bottom", "left"].iter().enumerate() {
			if j == (i + 2) % 4 {
				let _ = write!(self.css, "{side}:auto;");
			} else {
				let _ = write!(self.css, "{side}:calc({} + {gap}px);", self.insets[j]);
			}
		}
		let axis = if edge.vertical() { "width" } else { "height" };
		let _ = writeln!(self.css, "{axis}:{size};{extra}}}");
		let _ = write!(self.insets[i], " + {gap}px + {reserve}");
	}

	/// Only a visible leaf reserves room. Empty plugin slots may become live
	/// after the first layout, without the plan itself changing.
	fn container(
		&mut self,
		app: &mut Tern,
		root: NodeId,
		i: usize,
		edge: Edge,
		extent: &str,
		floating: bool,
		extra: &str,
	) {
		let class = format!("su-{i}");
		app.ui.add_class(root, &class);
		let _ = writeln!(
			self.css,
			"html.tn-composed:not(:has(.{class} .su-leaf:not(.empty))) {{--su-{i}:0px;}}"
		);
		let size = format!("var(--su-{i}, {extent})");
		self.place(&format!(".{class}"), edge, &size, &size, floating, extra);
	}

	fn stage(&mut self) {
		self.css.push_str("html.lay-tiles.tn-composed #panel {");
		for (side, value) in ["top", "right", "bottom", "left"].iter().zip(&self.insets) {
			let _ = write!(self.css, "{side}:calc(({value}) * var(--tn-zoom, 1));");
		}
		self.css.push_str("}\n");
	}
}

pub(super) fn sync(app: &mut Tern) {
	let html = app.ui.root();
	let desired = plan(app);
	if app.ui.state::<Mounted>(html).map(|m| m.plan.as_slice()) == desired {
		return;
	}
	let next = desired.map(<[Surface]>::to_vec);
	if let Some(old) = app.ui.take_state::<Mounted>(html) {
		#[cfg(native)]
		desktop::unmount(app);
		for bar in old.bars {
			app.ui.remove(bar);
		}
		for name in old.widths {
			app.ui.style(html).clear_var(&name);
		}
		app.ui.remove_sheet(SHEET);
	}
	app.ui.toggle_class(html, "tn-composed", next.is_some());
	app.ui.toggle_class(
		html,
		"tn-desktop",
		matches!(next.as_deref(), Some([Surface::Desktop { .. }])),
	);
	let Some(plan) = next else { return };
	let mut frame = Frame {
		insets: ["var(--su-head)".into(), "0px".into(), "0px".into(), "0px".into()],
		css:    String::new(),
	};
	let mut bars = Vec::new();
	let mut widths = Vec::new();
	// Share a viewport budget so multiple rails cannot squeeze out the stage.
	let columns = plan
		.iter()
		.filter(|s| {
			matches!(s, Surface::Rail { .. } | Surface::Tabs { edge: Edge::Left | Edge::Right })
		})
		.count();
	let cap = if columns < 2 { 42 } else { 64 / columns };
	let _ = writeln!(
		frame.css,
		"html:root.tn-composed {{--su-limit:calc({cap}vw / var(--tn-zoom, 1));}}"
	);
	let body = app.ui.body();
	let tab = tabs(&plan);
	app.ui
		.toggle_class(html, "su-right", tab == Some(Edge::Right));
	app.ui
		.toggle_class(html, "su-row", tab.is_some_and(|e| !e.vertical()));
	app.ui.toggle_class(
		html,
		"su-title",
		matches!(plan.first(), Some(Surface::Tabs { edge: Edge::Top } | Surface::Desktop { .. })),
	);
	for overlay in [false, true] {
		for (i, item) in plan.iter().enumerate() {
			match *item {
				#[cfg(native)]
				Surface::Desktop { frame: ref desktop } if !overlay => {
					desktop::mount(app, desktop, &mut frame, &mut bars, &mut widths);
				},
				Surface::Bar { edge, ref start, ref center, ref end, padding, size } if !overlay => {
					let bar = components::node(&mut app.ui, body, "su-container su-bar");
					app.ui.toggle_class(bar, "compact", size == Size::Compact);
					app.ui
						.on_event(bar, EventKind::Wheel, super::tabbar::sideways);
					// Equally flexible wings keep the middle anchored even with
					// different amounts of content on each side.
					for (slot, items) in [("start", start), ("center", center), ("end", end)] {
						let group = components::group(app, bar, Axis::Row, items);
						app.ui.add_class(group, slot);
						app.ui
							.on_event(group, EventKind::Wheel, super::tabbar::sideways);
					}
					let height = if size == Size::Compact {
						"32px"
					} else {
						"42px"
					};
					frame.container(
						app,
						bar,
						i,
						edge,
						height,
						false,
						&format!("padding:0 {padding}px;"),
					);
					bars.push(bar);
				},
				Surface::Rail { edge, ref children, padding, width, resizable } if !overlay => {
					let rail = components::node(&mut app.ui, body, "su-container su-rail");
					let content = components::group(app, rail, Axis::Column, children);
					app.ui
						.style(content)
						.var("--su-padding", stencil_ui::css::Length::Px(f32::from(padding)));
					let name: Rc<str> = format!("--su-rail-{i}").into();
					let size = format!("min(var({name}, {width}px), var(--su-limit))");
					frame.container(app, rail, i, edge, &size, false, "");
					if resizable {
						rail::mount(&mut app.ui, rail, name.clone(), width, width, edge == Edge::Right);
						widths.push(name);
					}
					bars.push(rail);
				},
				Surface::Ornament { edge, ref children, padding, material } if overlay => {
					let dock = components::node(&mut app.ui, body, "su-container su-floating");
					let axis = if edge.vertical() {
						Axis::Column
					} else {
						Axis::Row
					};
					let root = components::group(app, dock, axis, children);
					app.ui.add_class(root, "su-ornament");
					if !edge.vertical() {
						app.ui
							.on_event(root, EventKind::Wheel, super::tabbar::sideways);
					}
					app.ui
						.toggle_class(root, "solid", material == Material::Solid);
					app.ui.toggle_class(dock, "vertical", edge.vertical());
					app.ui.toggle_class(dock, "right", edge == Edge::Right);
					app.ui
						.style(root)
						.var("--su-padding", stencil_ui::css::Length::Px(f32::from(padding)));
					app.ui.set_native_hole(root, true);
					let extent = if edge.vertical() {
						"min(240px, var(--su-limit))"
					} else {
						"44px"
					};
					frame.container(app, dock, i, edge, extent, true, "");
					bars.push(dock);
				},
				Surface::Tabs { edge } if !overlay => {
					if edge.vertical() {
						frame.place(
							"#sidebar",
							edge,
							"var(--su-width)",
							"var(--su-column)",
							false,
							"padding-top:12px;",
						);
					} else {
						frame.place("#tabbar", edge, "var(--su-tab)", "var(--su-tab)", false, "");
					}
				},
				Surface::Widgets { edge, floating, padding } if overlay == floating => {
					let (side, opposite) = if edge == Edge::Top {
						("top", "bottom")
					} else {
						("bottom", "top")
					};
					let at = &frame.insets[edge as usize];
					let offset = if floating { 50 } else { 40 };
					let _ = writeln!(
						frame.css,
						"html.lay-tiles.tn-composed #wg-gallery {{{side}:calc({at} + \
						 {offset}px);{opposite}:auto;}}"
					);
					frame.place(
						"#widgetbar",
						edge,
						"var(--su-widgets)",
						"var(--su-widgets)",
						floating,
						&format!("padding:0 {padding}px;margin-left:0;"),
					);
					app.ui.toggle_class(html, "su-float-widgets", floating);
				},
				Surface::Actions { edge, floating, padding, ref commands } if overlay == floating => {
					// Repeated strips must not share a body-level retention site.
					let outer = app.ui.create(Tag::Div);
					app.ui.add_class(outer, "tn-action-dock");
					app.ui.append(body, outer);
					let class = format!("su-{i}");
					app.ui.add_class(outer, &class);
					app.ui.toggle_class(outer, "vertical", edge.vertical());
					app.ui.toggle_class(outer, "floating", floating);
					let root = ui!(retain &mut app.ui, outer => <div class="tn-action-bar"/>);
					if edge.vertical() {
						app.ui.set_attr(root, "aria-orientation", "vertical");
					}
					actions::populate(app, root, commands);
					app.ui.set_native_hole(root, floating);
					bars.push(outer);
					let selector = format!(".{class}");
					let _ =
						writeln!(frame.css, "html.tn-composed:has({selector} .empty) {{--su-{i}:0px;}}");
					let size = format!("var(--su-{i}, 40px)");
					frame.place(&selector, edge, &size, &size, floating, "");
					let pad = if edge.vertical() {
						format!("{padding}px 0")
					} else {
						format!("0 {padding}px")
					};
					let _ = writeln!(frame.css, "{selector} .tn-action-bar {{padding:{pad};}}");
				},
				_ => {},
			}
		}
		if !overlay {
			frame.stage();
		}
	}
	let errors = app.ui.replace_sheet(SHEET, &frame.css);
	if !errors.is_empty() {
		tracing::warn!(?errors, "invalid native surface geometry");
	}
	app.ui.set_state(html, Mounted { plan, bars, widths });
}

#[cfg(all(test, native))]
pub(super) fn desktop_spec() -> serde_json::Value {
	serde_json::json!([{"kind":"desktop","frame":{
		"top":6,"thickness":32,"gap":12,"bar_inset":4,"icon":16,"controls":28,
		"shade":20,"block_shade":26,"end":["inbox","search","settings","sidebarRight"],
		"left":{"width":201,"window":true,"visible":true,"active":"tabs","views":["tabs","sessions"]},
		"right":{"width":215,"window":false,"visible":true,"active":"agents","views":["agents","inbox"]}
	}}])
}

#[cfg(all(test, native))]
mod tests {
	use super::*;
	use crate::{session::Session, settings::Settings};

	#[test]
	fn desktop_ctrl_scroll_zooms_the_selected_pane_never_the_frame() {
		use stencil_ui::{InputEvent, Modifiers, ScrollPhase};

		let settings = Settings {
			layout: Layout::Tiles,
			surfaces: crate::settings::surfaces::read(desktop_spec()).unwrap(),
			..Settings::default()
		};
		let mut app = Tern::new(Session::new(settings, "/tmp".into(), true));
		let left = app.session.focus_id().unwrap();
		app.session.split(crate::layout::Axis::Row);
		let selected = app.session.focus_id().unwrap();
		app.ui.set_viewport(1200.0, 800.0, 1.0);
		app.render();
		app.ui.update(1000.0);
		let frame = app.session.settings.ui_size();
		let center = |id| {
			app.ui
				.rect_now(app.stage.pane_root(id).unwrap())
				.raw()
				.center()
		};
		let other = center(left);
		let pane = center(selected);
		let mut check = |event, expected| {
			app.ui.handle_input(event);
			app.drain_deferred();
			assert_eq!(app.session.settings.ui_size(), frame);
			assert_eq!(app.session.focus_id(), Some(selected));
			assert_eq!(app.session.pane(left).unwrap().content_percent(), 100);
			assert_eq!(app.session.pane(selected).unwrap().content_percent(), expected);
		};
		let wheel = |x, y, dx, dy, primary, shift| InputEvent::Wheel {
			x,
			y,
			dx,
			dy,
			precise: true,
			phase: ScrollPhase::None,
			momentum: ScrollPhase::None,
			mods: Modifiers { primary, shift, ..Default::default() },
		};
		check(wheel(pane.x, pane.y, 0.0, -100.0, true, false), 110);
		check(wheel(pane.x, pane.y, 0.0, 100.0, true, true), 100);
		check(wheel(40.0, 200.0, 0.0, -100.0, true, true), 110);
		check(wheel(other.x, other.y, 100.0, 0.0, true, true), 100);
		check(wheel(pane.x, pane.y, 0.0, -10.0, true, false), 111);
		check(wheel(pane.x, pane.y, 0.0, 100.0, false, false), 111);
		let notch = |x, y, scale| InputEvent::Magnify { x, y, scale, phase: ScrollPhase::None };
		check(notch(40.0, 200.0, 1.1), 125);
		check(notch(pane.x, pane.y, 0.9), 110);
		check(notch(other.x, other.y, 0.9), 100);
	}

	#[test]
	fn workspace_placements_reserve_only_tiled_space_and_preserve_focus() {
		let mut spec = desktop_spec();
		spec[0]["frame"]["left"]["placement"] = "tile".into();
		spec[0]["frame"]["left"]["tileWidth"] = 360.into();
		spec[0]["frame"]["right"]["placement"] = "float".into();
		let settings = Settings {
			layout: Layout::Tiles,
			surfaces: crate::settings::surfaces::read(spec.clone()).unwrap(),
			..Settings::default()
		};
		let mut app = Tern::new(Session::new(settings, "/tmp".into(), true));
		let focus = app.session.focus_id();
		app.ui.set_viewport(1200.0, 800.0, 1.0);
		app.render();
		app.ui.update(1000.0);
		let panel = app.ui.rect(app.regions.panel).raw();
		let tile = app.ui.query_all(".ws-tile").unwrap()[0];
		let float = app.ui.query_all(".ws-float").unwrap()[0];
		let rect = app.ui.rect(tile).raw();
		assert_eq!((rect.x, rect.w), (12.0, 360.0));
		assert_eq!((panel.x, panel.w), (378.0, 822.0));
		let overlay = app.ui.rect(float).raw();
		assert!(overlay.x >= panel.x && overlay.x + overlay.w <= 1200.0 && overlay.h < panel.h);
		assert_eq!(app.session.focus_id(), focus);
		spec[0]["frame"]["right"]["placement"] = "full".into();
		spec[0]["frame"]["left"]["placement"] = "full".into();
		assert!(
			crate::settings::surfaces::read(spec.clone())
				.unwrap()
				.is_none()
		);
		spec[0]["frame"]["right"]["placement"] = "sidebar".into();
		spec[0]["frame"]["left"]["visible"] = false.into();
		assert!(crate::settings::surfaces::read(spec).unwrap().is_none());
	}

	#[test]
	fn a_full_view_keeps_typing_out_of_the_covered_terminal() {
		let mut spec = desktop_spec();
		spec[0]["frame"]["right"]["placement"] = "full".into();
		let settings = Settings {
			layout: Layout::Tiles,
			surfaces: crate::settings::surfaces::read(spec).unwrap(),
			..Settings::default()
		};
		let mut app = Tern::new(Session::new(settings, "/tmp".into(), true));
		app.ui.set_viewport(1200.0, 800.0, 1.0);
		app.render();
		app.ui.update(1000.0);
		let full = app.ui.query_all(".ws-full").unwrap()[0];
		super::super::stage::focus_grid(&mut app);
		assert!(app.ui.focused_within(full).is_some());
		assert_eq!(app.ui.rect(app.regions.panel).raw().w, 0.0);
		let toggle = app.ui.query_all(".ws-trailing .mirror").unwrap()[0];
		app.ui.click(toggle);
		app.drain_deferred();
		app.render();
		app.ui.update(2000.0);
		assert!(app.ui.rect(app.regions.panel).raw().w > 900.0);
		assert!(app.ui.query_all(".ws-full").unwrap().is_empty());
	}

	#[test]
	fn custom_views_must_resolve_once_in_both_layouts() {
		let mut spec = desktop_spec();
		let frame = &mut spec[0]["frame"];
		frame["panels"] = serde_json::json!([
			{"id":"work","label":"Work","children":[{"kind":"group","axis":"row","children":[{"kind":"search"}]}]},
			{"id":"knowledge","label":"Graph","children":[{"kind":"panel","id":"graph"}]}
		]);
		frame["left"]["views"] = serde_json::json!(["tabs", "work", "changes"]);
		frame["right"]["views"] = serde_json::json!(["agents", "inbox", "knowledge"]);
		frame["saved"] = serde_json::json!([frame["right"], frame["left"]]);
		let read = |value| crate::settings::surfaces::read(value).unwrap();
		let valid = read(spec.clone()).expect("views may move between edges");
		assert_eq!(read(serde_json::to_value(&valid).unwrap()), Some(valid));
		for (path, value) in [
			("/0/frame/saved/0/views/2", "work"),
			("/0/frame/panels/0/id", "agents"),
			("/0/frame/panels/1/children/0/id", "../other"),
			("/0/frame/left/views/1", "unregistered"),
		] {
			let mut bad = spec.clone();
			*bad.pointer_mut(path).unwrap() = value.into();
			assert!(read(bad).is_none(), "{path}");
		}
	}

	#[test]
	fn wheel_notches_zoom_the_selected_split_even_with_pinch_disabled() {
		use stencil_ui::{InputEvent, ScrollPhase};
		let settings = Settings {
			layout: Layout::Tiles,
			surfaces: crate::settings::surfaces::read(desktop_spec()).unwrap(),
			pinch_zoom: false,
			..Settings::default()
		};
		let mut app = Tern::new(Session::new(settings, "/tmp".into(), true));
		app.ui.set_viewport(1440.0, 740.0, 1.0);
		let left = app.session.focus_id().unwrap();
		app.session.split(crate::layout::Axis::Row);
		let right = app.session.focus_id().unwrap();
		app.render();
		app.ui.update(1000.0);
		let root = app.stage.pane_root(left).unwrap();
		let at = app.ui.rect(root).raw().center();
		for (scale, expected) in [(1.5, 110), (0.667, 100)] {
			app.ui.handle_input(InputEvent::Magnify {
				x: at.x,
				y: at.y,
				scale,
				phase: ScrollPhase::None,
			});
			app.drain_deferred();
			assert_eq!(app.session.pane(left).unwrap().content_percent(), 100);
			assert_eq!(app.session.pane(right).unwrap().content_percent(), expected);
			assert_eq!(app.session.focus_id(), Some(right));
		}
	}

	#[test]
	fn wheel_over_sidebar_steps_selected_block_from_its_saved_zoom() {
		use stencil_ui::{InputEvent, ScrollPhase};

		let settings = Settings {
			layout: Layout::Tiles,
			font_size: 16,
			ui_font_size: Some(17),
			surfaces: crate::settings::surfaces::read(desktop_spec()).unwrap(),
			..Settings::default()
		};
		let mut app = Tern::new(Session::new(settings, "/tmp".into(), true));
		let id = app.session.focus_id().unwrap();
		app.session.set_content_zoom(id, 125);
		app.ui.set_viewport(1440.0, 740.0, 1.0);
		app.render();
		app.ui.update(1000.0);
		let header = app.ui.query_all(".ws-right .ws-header").unwrap()[0];
		let at = app.ui.rect(header).raw().center();
		app.ui.handle_input(InputEvent::Magnify {
			x:     at.x,
			y:     at.y,
			scale: 1.5,
			phase: ScrollPhase::None,
		});
		app.drain_deferred();
		assert_eq!(app.session.settings.ui_size(), 17);
		assert_eq!(app.session.settings.block_ui_size(), 17);
		assert_eq!(app.session.settings.font_size, 16);
		assert_eq!(app.session.pane(id).unwrap().content_percent(), 150);
	}

	#[test]
	fn zoomed_desktop_headers_and_panel_follow_both_rails_to_their_limit() {
		let mut spec = desktop_spec();
		spec[0]["frame"]["left"]["width"] = 480.into();
		spec[0]["frame"]["right"]["width"] = 280.into();
		let settings = Settings {
			layout: Layout::Tiles,
			ui_font_size: Some(17),
			surfaces: crate::settings::surfaces::read(spec).unwrap(),
			..Settings::default()
		};
		let mut app = Tern::new(Session::new(settings, "/tmp".into(), true));
		app.ui.set_viewport(1250.0, 740.0, 1.0);
		app.render();
		app.ui.update(1000.0);
		let panel = app.ui.rect(app.regions.panel).raw();
		let gap = 6.0 * super::super::zoom::factor(&app);
		for (i, selector) in [".ws-left", ".ws-right"].into_iter().enumerate() {
			let side = app.ui.query_all(selector).unwrap()[0];
			let header = app.ui.query_all(&format!("{selector} .ws-header")).unwrap()[0];
			let side = app.ui.rect(side).raw();
			let header = app.ui.rect(header).raw();
			assert_eq!((header.x, header.w), (side.x, side.w));
			let space = if i == 0 {
				panel.x
			} else {
				1250.0 - panel.x - panel.w
			};
			assert!((side.w + gap - space).abs() < 1.5);
			if i == 0 {
				assert!((side.w - 400.0).abs() < 1.0);
			}
		}
	}

	#[test]
	fn desktop_gives_folded_space_back_to_the_same_tab() {
		let mut spec = desktop_spec();
		let surfaces = crate::settings::surfaces::read(spec.clone())
			.unwrap()
			.unwrap();
		let settings =
			Settings { layout: Layout::Tiles, surfaces: Some(surfaces), ..Settings::default() };
		let mut app = Tern::new(Session::new(settings, "/tmp".into(), true));
		app.ui.set_viewport(1024.0, 600.0, 1.0);
		app.render();
		app.ui.update(1000.0);
		let panel = app.ui.rect(app.regions.panel).raw();
		assert_eq!((panel.x, panel.y, panel.w), (207.0, 38.0, 596.0));
		let focus = app.session.focus_id();
		let toggle = app.ui.query_all(".ws-leading .ws-button").unwrap()[0];
		let selector = app.ui.get_element_by_id("ws-session").unwrap();
		let chip = app.ui.rect(selector).raw();
		assert!(chip.w > 0.0 && chip.x + chip.w <= panel.x);
		app.ui.click(toggle);
		app.drain_deferred();
		app.render();
		app.ui.update(2000.0);
		let panel = app.ui.rect(app.regions.panel).raw();
		assert_eq!((panel.x, panel.w), (0.0, 803.0));
		assert_eq!(app.ui.rect(selector).raw().w, 0.0);
		assert_eq!(app.session.focus_id(), focus);
		app.ui.set_viewport(480.0, 600.0, 1.0);
		app.ui.update(3000.0);
		let panel = app.ui.rect(app.regions.panel).raw();
		assert!(panel.w > 300.0);
		app.ui.set_viewport(1024.0, 600.0, 1.0);
		app.ui.update(4000.0);
		assert_eq!(app.ui.rect(app.regions.panel).raw().w, 803.0);
		let saved = serde_json::to_value(&app.session.settings.surfaces).unwrap();
		assert_eq!(saved[0]["frame"]["saved"][0]["visible"], false);
		assert_eq!(saved[0]["frame"]["saved"][1]["width"], 215);
		spec[0]["frame"]["right"]["views"][1] = serde_json::json!("tabs");
		assert!(crate::settings::surfaces::read(spec).unwrap().is_none());
	}

	#[test]
	fn files_toggle_reuses_the_explorer_and_never_takes_a_second_inset() {
		use crate::view::files;

		let mut spec = desktop_spec();
		spec[0]["frame"]["left"]["active"] = "explorer".into();
		spec[0]["frame"]["left"]["views"][0] = "explorer".into();
		let settings = Settings {
			layout: Layout::Tiles,
			surfaces: crate::settings::surfaces::read(spec).unwrap(),
			..Settings::default()
		};
		let mut app = Tern::new(Session::new(settings, "/tmp".into(), true));
		app.ui.set_viewport(1200.0, 700.0, 1.0);
		app.render();
		app.ui.update(1000.0);
		let tree = app.ui.query_all(".ws-left .ft").unwrap()[0];
		let width = app.ui.rect(tree).raw().w;
		assert!((width - 201.0).abs() < 1.0, "{width}");
		assert_eq!(files::room(&app), 0.0);
		files::toggle(&mut app);
		app.ui.update(2000.0);
		assert!(!files::is_open(&app));
		assert_eq!(app.ui.rect(app.regions.panel).raw().x, 0.0);
		files::toggle(&mut app);
		app.ui.update(3000.0);
		assert!(files::is_open(&app));
		assert_eq!(app.ui.query_all(".ft").unwrap().as_slice(), &[tree]);
		assert_eq!(files::room(&app), 0.0);
	}

	#[test]
	fn explorer_header_opens_the_sidebar_menu_from_its_icon_label_and_chevron() {
		for target in [".ft-gl", ".ft-name", ".ft-tc"] {
			let mut spec = desktop_spec();
			spec[0]["frame"]["left"]["active"] = "explorer".into();
			spec[0]["frame"]["left"]["views"][0] = "explorer".into();
			let settings = Settings {
				layout: Layout::Tiles,
				surfaces: crate::settings::surfaces::read(spec).unwrap(),
				..Settings::default()
			};
			let mut app = Tern::new(Session::new(settings, "/tmp".into(), true));
			app.ui.set_viewport(1200.0, 700.0, 1.0);
			app.render();
			app.ui.update(1000.0);
			assert!(app.ui.query_all(".ft-title[disabled]").unwrap().is_empty());
			let target = app.ui.query_all(target).unwrap()[0];
			app.ui.click(target);
			app.drain_deferred();
			app.render();
			app.ui.update(2000.0);
			let sessions = app
				.ui
				.query_all(".pop .mi")
				.unwrap()
				.into_iter()
				.find(|&node| app.ui.text_content(node) == "Sessions")
				.expect("every part of the header opens the sidebar view menu");
			assert!(app.ui.query_all(".ft-views.open").unwrap().is_empty());
			app.ui.click(sessions);
			app.drain_deferred();
			app.render();
			app.ui.update(3000.0);
			let view = app.ui.query_all(".ws-left .ws-view").unwrap()[0];
			assert_eq!(app.ui.text_content(view), "Sessions");
		}
	}

	#[test]
	fn desktop_mounts_mixed_controls_and_releases_docked_notifications_on_fold() {
		let mut spec = desktop_spec();
		let frame = &mut spec[0]["frame"];
		frame["panels"] = serde_json::json!([{"id":"work","label":"Work","children":[
			{"kind":"group","axis":"column","children":[{"kind":"sessions"},{"kind":"search"}]}
		]}]);
		frame["left"]["views"][0] = "work".into();
		frame["left"]["active"] = "work".into();
		frame["right"]["active"] = "inbox".into();
		let settings = Settings {
			layout: Layout::Tiles,
			surfaces: crate::settings::surfaces::read(spec).unwrap(),
			..Settings::default()
		};
		let mut app = Tern::new(Session::new(settings, "/tmp".into(), true));
		app.ui.set_viewport(1200.0, 700.0, 1.0);
		app.render();
		app.ui.update(1000.0);
		let focus = app.session.focus_id();
		assert_eq!(app.ui.query_all(".ws-left .su-session").unwrap().len(), 1);
		assert_eq!(app.ui.query_all(".ws-left .su-search").unwrap().len(), 1);
		let toggle = *app
			.ui
			.query_all(".ws-trailing .mirror")
			.unwrap()
			.first()
			.unwrap();
		for (time, open) in [(2000.0, false), (3000.0, true)] {
			app.ui.click(toggle);
			app.drain_deferred();
			app.render();
			app.ui.update(time);
			assert_eq!(super::super::inbox::is_open(&app), open);
			assert_eq!(app.ui.query_all(".ws-right .tn-ib-docked").unwrap().len(), usize::from(open));
			assert_eq!(app.session.focus_id(), focus);
		}
	}

	#[test]
	fn a_rail_drag_writes_one_width_a_frame_and_its_release_lands_unticked() {
		use stencil_ui::{InputEvent, Modifiers, Pointer, PointerButton};

		let surfaces = crate::settings::surfaces::read(serde_json::json!([
			{"kind":"rail","edge":"left","width":200,"children":[{"kind":"sessions"},{"kind":"projects"}]}
		]))
		.unwrap()
		.expect("valid component tree");
		let settings =
			Settings { layout: Layout::Tiles, surfaces: Some(surfaces), ..Settings::default() };
		let mut app = Tern::new(Session::new(settings, "/tmp".into(), true));
		app.ui.set_viewport(1024.0, 600.0, 1.0);
		app.render();
		app.ui.update(1000.0);
		let grip = app.ui.query_all(".su-grip").unwrap()[0];
		let width = |app: &mut Tern| app.ui.rect(app.regions.panel).raw().x;
		assert_eq!(width(&mut app), 200.0);
		let (pointer, mods, button) = (Pointer::MOUSE, Modifiers::default(), PointerButton::Primary);
		let press = |app: &mut Tern| {
			let at = app.ui.rect(grip).raw().center();
			app.ui.handle_input(InputEvent::PointerDown {
				x: at.x,
				y: at.y,
				button,
				clicks: 1,
				pointer,
				mods,
			});
			at
		};
		let drag = |app: &mut Tern, x: f32, y: f32| {
			app.ui
				.handle_input(InputEvent::PointerMove { x, y, pointer, mods });
		};

		// A burst between frames writes nothing until the frame takes its last.
		let at = press(&mut app);
		assert!(resizing(&app));
		for dx in [10.0, 40.0, 90.0] {
			drag(&mut app, at.x + dx, at.y);
		}
		app.ui.update(1016.0);
		assert_eq!(width(&mut app), 200.0, "moves lay nothing out before the frame");
		tick(&mut app);
		app.ui.update(1032.0);
		assert_eq!(width(&mut app), 290.0);
		// Past the floor, the clamped width stands; the release lands unticked.
		drag(&mut app, at.x - 400.0, at.y);
		app.ui
			.handle_input(InputEvent::PointerUp { x: at.x + 30.0, y: at.y, button, pointer, mods });
		assert!(!resizing(&app));
		app.ui.update(1048.0);
		assert_eq!(width(&mut app), 230.0);

		// A cancel puts the width back and leaves nothing for a later frame.
		let at = press(&mut app);
		drag(&mut app, at.x + 50.0, at.y);
		tick(&mut app);
		app.ui.update(1056.0);
		assert_eq!(width(&mut app), 280.0);
		drag(&mut app, at.x + 80.0, at.y);
		app.ui
			.handle_input(InputEvent::PointerCancel { id: pointer.id });
		tick(&mut app);
		app.ui.update(1064.0);
		assert!(!resizing(&app));
		assert_eq!(width(&mut app), 230.0);
	}

	#[test]
	fn component_frames_follow_tabs_and_keep_the_stage_clear_of_docks_only() {
		let surfaces = crate::settings::surfaces::read(serde_json::json!([
			{"kind":"bar","edge":"top","size":"compact","start":[{"kind":"switcher"}],
			 "center":[{"kind":"search"}],"end":[{"kind":"widget","id":"clock"}]},
			{"kind":"rail","edge":"right","width":208,"children":[{"kind":"sessions"},{"kind":"projects"}]},
			{"kind":"ornament","edge":"bottom","children":[{"kind":"group","axis":"row",
			 "children":[{"kind":"command","id":"split_down","label":"Split"},{"kind":"prompt"}]}]}
		]))
		.unwrap()
		.expect("valid component tree");
		let settings =
			Settings { layout: Layout::Tiles, surfaces: Some(surfaces), ..Settings::default() };
		let mut app = Tern::new(Session::new(settings, "/tmp".into(), true));
		app.ui.set_viewport(1024.0, 600.0, 1.0);
		app.session.new_tab();
		app.session.rename_tab(Some("Review"));
		app.render();
		app.ui.update(1000.0);
		let panel = app.ui.rect(app.regions.panel).raw();
		assert_eq!((panel.x, panel.y, panel.w, panel.h), (0.0, 32.0, 816.0, 568.0));
		let selected = app.ui.query_all(".su-tab[aria-current='true']").unwrap()[0];
		assert_eq!(app.ui.text_content(selected), "Review");
		let focused = app.session.focus_id();
		let tab = app.session.tab().unwrap().id;
		app.session.rename_tab(Some("Changes"));
		app.render();
		app.ui.update(2000.0);
		assert_eq!(app.ui.text_content(selected), "Changes");
		app.session.settings.surfaces.as_mut().unwrap().reverse();
		app.render();
		app.ui.update(3000.0);
		assert_eq!(app.session.focus_id(), focused);
		assert_eq!(app.session.tab().unwrap().id, tab);
		assert_eq!(app.ui.query_all(".su-grip").unwrap().len(), 1);
		assert_eq!(
			app.ui
				.query_all(".su-ornament .su-command button")
				.unwrap()
				.len(),
			1
		);
	}

	#[test]
	fn stacked_strips_follow_the_remaining_frame_and_release_it() {
		let settings = Settings {
			layout: Layout::Tiles,
			widgets: crate::widgets::classic(),
			surfaces: Some(vec![
				Surface::Tabs { edge: Edge::Right },
				Surface::Actions {
					edge:     Edge::Top,
					commands: vec!["split_right".into()],
					padding:  8,
					floating: false,
				},
				Surface::Widgets { edge: Edge::Top, padding: 12, floating: false },
				Surface::Actions {
					edge:     Edge::Bottom,
					commands: vec!["zoom".into()],
					padding:  8,
					floating: true,
				},
			]),
			..Settings::default()
		};
		let mut app = Tern::new(Session::new(settings, "/tmp".into(), true));
		app.ui.set_viewport(1024.0, 600.0, 1.0);
		app.render();
		app.ui.update(1000.0);
		let bars = app.ui.query_all(".tn-action-dock").unwrap();
		assert_eq!(bars.len(), 2);
		let dock = app.ui.rect(bars[0]).raw();
		let overlay = app.ui.rect(bars[1]).raw();
		let bar = crate::view::widgets::bar(&app);
		let widgets = app.ui.rect(bar).raw();
		let panel = app.ui.rect(app.regions.panel).raw();
		let side = app.ui.rect(app.regions.sidebar).raw();
		assert!(dock.h > 0.0 && overlay.h > 0.0);
		assert_eq!(widgets.x, 0.0);
		assert_eq!(widgets.w, side.x);
		assert_eq!(widgets.y, dock.h);
		assert_eq!(panel.y, widgets.y + widgets.h);
		assert_eq!(panel.y + panel.h, 600.0);
		assert!(overlay.y > panel.y && overlay.y + overlay.h < 600.0);

		app.session.settings.surfaces = Some(Vec::new());
		app.render();
		app.ui.update(2000.0);
		assert!(app.ui.query_all(".tn-action-dock").unwrap().is_empty());
		let full = app.ui.rect(app.regions.panel).raw();
		assert_eq!((full.w, full.h), (1024.0, 600.0));
	}
}
