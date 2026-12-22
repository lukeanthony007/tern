//! A single title row around Tern's real tab strip. Sidebar changes replace
//! only the affected view, never the tab tree or the terminal underneath it.
mod agents;
mod explorer;

use std::{fmt::Write as _, rc::Rc};

use stencil_kit::MenuItem;
use stencil_ui::{Document, EventKind, NodeId, ui};
use tern_icons::Icon;

use super::{
	Frame, Mounted,
	components::{group, node},
	rail,
};
use crate::{
	settings::surfaces::{Axis, Desktop, Item, Sidebar, Surface, Tool, View},
	view::{
		self, Tern,
		commands::Command,
		files, menus,
		reactive::{self, Change, Phase, Reaction},
		tabbar,
	},
};

impl View {
	fn label(self) -> &'static str {
		match self {
			Self::Explorer => "Explorer",
			Self::Agents => "Agents",
			Self::Inbox => "Inbox",
			Self::Sessions => "Sessions",
			Self::Docs => "Docs",
			Self::Tabs => "Tabs",
		}
	}

	fn icon(self) -> Icon {
		match self {
			Self::Explorer => Icon::Folder,
			Self::Agents => Icon::Message,
			Self::Inbox => Icon::Bell,
			Self::Sessions => Icon::Layers,
			Self::Docs => Icon::File,
			Self::Tabs => Icon::TabsH,
		}
	}
}

struct Side {
	host:    NodeId,
	content: NodeId,
	config:  Sidebar,
}
struct Sides([Side; 2]);
struct DesktopRoot(NodeId);

fn set_files_open(app: &mut Tern, open: bool) {
	let Some(&DesktopRoot(root)) = app.ui.state::<DesktopRoot>(app.ui.root()) else {
		return;
	};
	if open {
		select(app, root, View::Explorer);
	} else if let Some(mut sides) = app.ui.take_state::<Sides>(root) {
		if let Some(side) = sides
			.0
			.iter_mut()
			.find(|side| side.config.active == View::Explorer)
		{
			side.config.visible = false;
			reveal(&mut app.ui, side, false);
		}
		save(app, root, sides);
	}
}

fn files_menu(app: &mut Tern, from: NodeId) {
	let Some(&DesktopRoot(root)) = app.ui.state::<DesktopRoot>(app.ui.root()) else {
		return;
	};
	let index = app.ui.state::<Sides>(root).and_then(|sides| {
		sides
			.0
			.iter()
			.position(|side| side.config.active == View::Explorer)
	});
	if let Some(index) = index {
		menu(app, root, index, from);
	}
}

fn button(
	app: &mut Tern,
	host: NodeId,
	icon: Icon,
	label: &'static str,
	action: impl Fn(&mut Tern) + Copy + 'static,
) -> NodeId {
	let slot = node(&mut app.ui, host, "ws-slot");
	let btn = ui!(retain &mut app.ui, slot =>
		<button class="ws-button" aria-label={label} title={label}><i:{icon}/></button>
	);
	app.ui
		.on_event(btn, EventKind::Click, move |doc, _| view::defer(doc, action));
	btn
}

fn reveal(doc: &mut Document, side: &Side, visible: bool) {
	doc.toggle_class(side.host, "folded", !visible);
}

/// Store a completed gesture only. Keep the retained frame in sync, so a
/// settings echo doesn't remount the views and drop their scroll position.
fn save(app: &mut Tern, root: NodeId, sides: Sides) {
	let [a, b] = &sides.0;
	let desired = [&a.config, &b.config];
	if let Some([Surface::Desktop { frame }]) = app.session.settings.surfaces.as_deref_mut()
		&& desired
			!= frame
				.saved
				.as_ref()
				.map_or([&frame.left, &frame.right], |s| [&s[0], &s[1]])
	{
		frame.saved = (desired != [&frame.left, &frame.right]).then(|| desired.map(|s| s.clone()));
		let html = app.ui.root();
		if let Some(mounted) = app.ui.state_mut::<Mounted>(html)
			&& let [Surface::Desktop { frame: current }] = mounted.plan.as_mut_slice()
		{
			current.saved.clone_from(&frame.saved);
		}
		app.session.save_settings();
	}
	app.ui.set_state(root, sides);
}

fn toggle(app: &mut Tern, root: NodeId, i: usize) {
	let Some(mut sides) = app.ui.take_state::<Sides>(root) else {
		return;
	};
	let side = &mut sides.0[i];
	side.config.visible = !side.config.visible;
	reveal(&mut app.ui, side, side.config.visible);
	save(app, root, sides);
}

fn select(app: &mut Tern, root: NodeId, view: View) {
	let Some(mut sides) = app.ui.take_state::<Sides>(root) else {
		return;
	};
	if let Some((i, side)) = sides
		.0
		.iter_mut()
		.enumerate()
		.find(|(_, s)| s.config.views.contains(&view))
	{
		side.config.visible = true;
		reveal(&mut app.ui, side, true);
		if side.config.active != view {
			side.config.active = view;
			show(app, root, i, side);
		}
	}
	save(app, root, sides);
}

fn move_view(app: &mut Tern, root: NodeId, i: usize) {
	let Some(mut sides) = app.ui.take_state::<Sides>(root) else {
		return;
	};
	let view = sides.0[i].config.active;
	let source = &mut sides.0[i].config;
	source.views.retain(|v| *v != view);
	source.active = source.views[0];
	let dest = &mut sides.0[1 - i].config;
	dest.views.push(view);
	dest.active = view;
	dest.visible = true;
	reveal(&mut app.ui, &sides.0[1 - i], true);
	for (index, side) in sides.0.iter_mut().enumerate() {
		show(app, root, index, side);
	}
	save(app, root, sides);
}

fn menu(app: &mut Tern, root: NodeId, i: usize, from: NodeId) {
	let Some(sides) = app.ui.state::<Sides>(root) else {
		return;
	};
	let side = &sides.0[i].config;
	let mut items: Vec<_> = side
		.views
		.iter()
		.map(|&v| {
			MenuItem::new(v.label())
				.lead(v.icon())
				.checked(v == side.active)
				.on_click(move |doc: &mut Document| {
					view::defer(doc, move |app| select(app, root, v));
				})
		})
		.collect();
	if side.views.len() > 1 {
		items.push(
			MenuItem::new(if i == 0 {
				"Move view to right"
			} else {
				"Move view to left"
			})
			.on_click(move |doc: &mut Document| {
				view::defer(doc, move |app| move_view(app, root, i));
			}),
		);
	}
	let rect = app.ui.rect(from).raw();
	menus::toggle_at(app, from, rect.x, rect.y + rect.h, items);
}

fn show(app: &mut Tern, root: NodeId, i: usize, side: &mut Side) {
	if app.ui.contains(app.tree.root)
		&& app
			.ui
			.ancestors(app.tree.root)
			.any(|node| node == side.content)
	{
		files::park(app);
	}
	app.ui.set_text(side.content, "");
	let v = side.config.active;
	if v == View::Explorer {
		let body = node(&mut app.ui, side.content, "ws-body ws-files");
		files::embed(app, body);
		return;
	}
	let head = node(&mut app.ui, side.content, "ws-header");
	let picker = ui!(retain &mut app.ui, head =>
		<button class="ws-view" aria-haspopup="menu" aria-label={v.label()}><i:{v.icon()}/></button>
	);
	ui!(retain &mut app.ui, picker => <span>{v.label()}</span>);
	ui!(retain &mut app.ui, picker => <i:chev/>);
	app.ui.on_event(picker, EventKind::Click, move |doc, _| {
		view::defer(doc, move |app| menu(app, root, i, picker))
	});
	let body = node(&mut app.ui, side.content, "ws-body");
	match v {
		View::Explorer => unreachable!("Explorer embeds the native Files pane"),
		View::Docs => explorer::mount(app, body),
		View::Agents | View::Inbox => {
			if v == View::Agents {
				button(app, head, Icon::Pen, "New agent", |app| Command::NewAgentBlock.run(app));
			}
			agents::mount(app, body, v == View::Inbox);
		},
		View::Sessions => {
			button(app, head, Icon::Layers, "Switch session", |app| Command::SwitchSession.run(app));
			group(app, body, Axis::Column, &[Item::Sessions {}]);
		},
		View::Tabs => {
			let list = node(&mut app.ui, body, "ws-tabs");
			app.ui.on_action::<PickTab>(list, |doc, id| {
				let id = id.0;
				view::defer(doc, move |app| {
					if let Some(index) = app.session.tabs.iter().position(|tab| tab.id == id) {
						tabbar::select(app, index);
					}
				});
				true
			});
			reactive::install::<Tabs>(&mut app.ui, list, ());
		},
	}
}

#[derive(Clone, Copy)]
struct PickTab(u64);
struct Tabs;
impl Reaction for Tabs {
	type Props = ();

	const PHASE: Phase = Phase::Details;

	fn react(app: &mut Tern, list: NodeId, _: &(), _: Change) {
		let s = &app.session;
		let active = s.tab().map(|t| t.id);
		let plugins = &app.plugins;
		ui!(patch &mut app.ui, list =>
			<div class="ws-tabs">
				for tab in &s.tabs, key = tab.id {
					<button aria-current={(active == Some(tab.id)).then_some("true")} on:click={PickTab(tab.id)}>
						<i:terminal/><span>{tabbar::tab_name(s, plugins, tab).unwrap_or_else(|| s.tab_title(tab))}</span>
					</button>
				}
			</div>
		);
	}
}

pub(super) fn mount(
	app: &mut Tern,
	config: &Desktop,
	frame: &mut Frame,
	bars: &mut Vec<NodeId>,
	widths: &mut Vec<Rc<str>>,
) {
	let body = app.ui.body();
	let root = node(&mut app.ui, body, "su-container ws-leading");
	let html = app.ui.root();
	app.ui.set_state(html, DesktopRoot(root));
	files::desktop(app, set_files_open, files_menu);
	let end = node(&mut app.ui, body, "su-container ws-trailing");
	bars.extend([root, end]);
	let sides = [(&config.left, "left", 0), (&config.right, "right", 1)].map(|(base, edge, i)| {
		let config = config.saved.as_ref().map_or(base, |s| &s[i]);
		let host = node(&mut app.ui, body, &format!("su-container ws-side ws-{edge}"));
		app.ui.toggle_class(host, "window", config.window);
		let content = node(&mut app.ui, host, "ws-content");
		let mut side = Side { host, content, config: config.clone() };
		reveal(&mut app.ui, &side, config.visible);
		show(app, root, i, &mut side);
		let var: Rc<str> = format!("--ws-{edge}-width").into();
		rail::mount(&mut app.ui, host, var.clone(), config.width, base.width, i == 1);
		if base.width != config.width {
			let html = app.ui.root();
			app.ui
				.style(html)
				.var(&var, stencil_ui::css::Length::Px(f32::from(config.width)));
		}
		app.ui
			.on_action::<rail::Resized>(host, move |doc, &rail::Resized(width)| {
				view::defer(doc, move |app| {
					if let Some(mut sides) = app.ui.take_state::<Sides>(root) {
						sides.0[i].config.width = width;
						save(app, root, sides);
					}
				});
				true
			});
		widths.push(var);
		bars.push(host);
		side
	});
	app.ui.set_state(root, Sides(sides));
	button(app, root, Icon::Sidebar, "Toggle left sidebar", move |app| toggle(app, root, 0));
	view::sessions::mount_sidebar(app, root);
	for &tool in &config.end {
		match tool {
			Tool::Inbox => {
				button(app, end, Icon::Bell, "Inbox", move |app| select(app, root, View::Inbox))
			},
			Tool::Search => button(app, end, Icon::Search, "Search", view::palette::open),
			Tool::Settings => {
				button(app, end, Icon::Gear, "Settings", |app| Command::Preferences.run(app))
			},
			Tool::SidebarRight => {
				let button = button(app, end, Icon::Sidebar, "Toggle right sidebar", move |app| {
					toggle(app, root, 1)
				});
				app.ui.add_class(button, "mirror");
				button
			},
		};
	}
	let _ = writeln!(
		frame.css,
		"html:root.tn-desktop {{ --ws-top:{}px; --ws-h:{}px; --ws-btn:{}px; --ws-icon:{}px; \
		 --ws-gap:{}px; --ws-bar:{}px; --ws-l:{}px; --ws-r:{}px; --ws-tools:{}px; --ws-shade:{}%; \
		 --ws-block:{}%; }}",
		config.top,
		config.thickness,
		config.controls,
		config.icon,
		config.gap,
		config.bar_inset,
		config.left.width,
		config.right.width,
		config.end.len() * (usize::from(config.controls) + 4),
		config.shade,
		config.block_shade
	);
	frame.insets = [
		"var(--ws-top) + var(--ws-h)".into(),
		"var(--ws-right-space)".into(),
		"0px".into(),
		"var(--ws-left-space)".into(),
	];
}
