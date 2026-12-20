//! A desktop frame is two passes over four edges. Docked strips consume the
//! remaining rectangle. Ornaments consume a second rectangle over that stage,
//! never terminal cells. Keep Tern's actual tab lists, widgets and pane tree.

mod actions;

use std::fmt::Write as _;

use stencil_ui::{NodeId, Tag, ui};

use super::Tern;
use crate::settings::{
	Layout,
	surfaces::{Edge, Surface},
};

const SHEET: &str = "tern:surface-geometry";

struct Mounted {
	plan: Vec<Surface>,
	bars: Vec<NodeId>,
}

pub(super) fn plan(app: &Tern) -> Option<&[Surface]> {
	let plan = app.session.settings.surfaces.as_deref()?;
	(super::shell::layout(app) == Some(Layout::Tiles)).then_some(plan)
}

pub(super) fn tabs(plan: &[Surface]) -> Option<Edge> {
	plan.iter().find_map(|s| match s {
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
		for bar in old.bars {
			app.ui.remove(bar);
		}
		app.ui.remove_sheet(SHEET);
	}
	app.ui.toggle_class(html, "tn-composed", next.is_some());
	let Some(plan) = next else { return };
	let mut frame = Frame {
		insets: ["var(--su-head)".into(), "0px".into(), "0px".into(), "0px".into()],
		css:    String::new(),
	};
	let mut bars = Vec::new();
	let body = app.ui.body();
	let tab = tabs(&plan);
	app.ui
		.toggle_class(html, "su-right", tab == Some(Edge::Right));
	app.ui
		.toggle_class(html, "su-row", tab.is_some_and(|e| !e.vertical()));
	app.ui.toggle_class(
		html,
		"su-title",
		matches!(plan.first(), Some(Surface::Tabs { edge: Edge::Top })),
	);
	for overlay in [false, true] {
		for (i, item) in plan.iter().enumerate() {
			match *item {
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
	app.ui.set_state(html, Mounted { plan, bars });
}

#[cfg(all(test, native))]
mod tests {
	use super::*;
	use crate::{session::Session, settings::Settings};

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
