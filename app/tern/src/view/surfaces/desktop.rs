//! A single title row around Tern's real tab strip. Sidebar changes replace
//! only the affected view, never the tab tree or the terminal underneath it.
mod agents;
mod explorer;
#[cfg(desktop)]
mod launch;
#[cfg(desktop)]
mod panel;
mod placement;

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
	settings::surfaces::{
		Axis, Block, Desktop, Item, Panel, PanelBody, Placement, Sidebar, Surface, Tool, View,
	},
	view::{
		self, Tern,
		commands::Command,
		files,
		git::changes,
		inbox, menus,
		reactive::{self, Change, Phase, Reaction},
		tabbar,
	},
};

impl View {
	fn label<'a>(&self, panels: &'a [Panel]) -> &'a str {
		match self {
			Self::Explorer => "Explorer",
			Self::Agents => "Agents",
			Self::Inbox => "Inbox",
			Self::Sessions => "Sessions",
			Self::Docs => "Docs",
			Self::Tabs => "Tabs",
			Self::Changes => "Changes",
			Self::Panel(id) => {
				&panels
					.iter()
					.find(|p| p.id == *id)
					.expect("validated panel")
					.label
			},
		}
	}

	fn icon(&self) -> Icon {
		match self {
			Self::Explorer => Icon::Folder,
			Self::Agents => Icon::Message,
			Self::Inbox => Icon::Bell,
			Self::Sessions => Icon::Layers,
			Self::Docs => Icon::File,
			Self::Tabs => Icon::TabsH,
			Self::Changes => Icon::Branch,
			Self::Panel(_) => Icon::Grid,
		}
	}
}

struct Side {
	width_var: Rc<str>,
	host:      NodeId,
	content:   NodeId,
	config:    Sidebar,
	mounted:   Option<(View, NodeId)>,
	panels:    Rc<[Panel]>,
}
struct Sides([Side; 2]);
struct DesktopRoot(NodeId);

impl Sides {
	fn full_host(&self) -> Option<NodeId> {
		self
			.0
			.iter()
			.find(|side| side.config.placement == Placement::Full)
			.map(|side| side.host)
	}
}

/// A covered session keeps its focused pane, but it must not receive text.
pub(super) fn focus_workspace(app: &mut Tern) -> bool {
	let Some(&DesktopRoot(root)) = app.ui.state::<DesktopRoot>(app.ui.root()) else {
		return false;
	};
	let Some(host) = app.ui.state::<Sides>(root).and_then(Sides::full_host) else {
		return false;
	};
	if app.ui.focused_within(host).is_none() {
		app.ui.focus(host);
	}
	true
}

fn show_changes(app: &mut Tern) -> bool {
	let Some(&DesktopRoot(root)) = app.ui.state::<DesktopRoot>(app.ui.root()) else {
		return false;
	};
	select(app, root, View::Changes);
	true
}

fn set_files_open(app: &mut Tern, open: bool) {
	let Some(&DesktopRoot(root)) = app.ui.state::<DesktopRoot>(app.ui.root()) else {
		return;
	};
	if open {
		select(app, root, View::Explorer);
	} else if let Some(mut sides) = app.ui.take_state::<Sides>(root) {
		if let Some(i) = sides
			.0
			.iter()
			.position(|s| s.config.active == View::Explorer)
		{
			sides.0[i].config.visible = false;
			show(app, root, i, &mut sides.0[i]);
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
	let mut uncovered = false;
	if let Some([Surface::Desktop { frame }]) = app.session.settings.surfaces.as_deref_mut() {
		let previous = frame
			.saved
			.as_ref()
			.map_or([&frame.left, &frame.right], |s| [&s[0], &s[1]]);
		if desired == previous {
			app.ui.set_state(root, sides);
			return;
		}
		uncovered =
			sides.full_host().is_none() && previous.iter().any(|s| s.placement == Placement::Full);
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
	if uncovered {
		view::stage::focus_grid(app);
	}
}

fn toggle(app: &mut Tern, root: NodeId, i: usize) {
	let Some(mut sides) = app.ui.take_state::<Sides>(root) else {
		return;
	};
	if placement::leave_full(app, &mut sides, 1 - i) && sides.0[i].config.visible {
		save(app, root, sides);
		return;
	}
	let side = &mut sides.0[i];
	side.config.visible = !side.config.visible;
	show(app, root, i, side);
	save(app, root, sides);
}

fn select(app: &mut Tern, root: NodeId, view: View) {
	let Some(mut sides) = app.ui.take_state::<Sides>(root) else {
		return;
	};
	if let Some(i) = sides.0.iter().position(|s| s.config.views.contains(&view)) {
		placement::leave_full(app, &mut sides, 1 - i);
		let side = &mut sides.0[i];
		side.config.visible = true;
		side.config.active = view;
		show(app, root, i, side);
	}
	save(app, root, sides);
}

fn move_view(app: &mut Tern, root: NodeId, i: usize) {
	let Some(mut sides) = app.ui.take_state::<Sides>(root) else {
		return;
	};
	placement::leave_full(app, &mut sides, i);
	// Detach both singleton bodies before either can be adopted by the
	// other edge. Moving the last view exchanges the two active views.
	for side in &mut sides.0 {
		detach(app, side);
	}
	let [left, right] = &mut sides.0;
	let (source, dest) = if i == 0 {
		(&mut left.config, &mut right.config)
	} else {
		(&mut right.config, &mut left.config)
	};
	let index = source
		.views
		.iter()
		.position(|v| v == &source.active)
		.expect("active view");
	if source.views.len() == 1 {
		let other = dest
			.views
			.iter()
			.position(|v| v == &dest.active)
			.expect("active view");
		std::mem::swap(&mut source.views[index], &mut dest.views[other]);
		std::mem::swap(&mut source.active, &mut dest.active);
	} else {
		dest.active = source.views.remove(index);
		dest.views.push(dest.active.clone());
		source.active = source.views[index.min(source.views.len() - 1)].clone();
	}
	dest.visible = true;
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
		.map(|v| {
			let v = v.clone();
			MenuItem::new(v.label(&sides.0[i].panels).to_owned())
				.lead(v.icon())
				.checked(v == side.active)
				.on_click(move |doc: &mut Document| {
					let v = v.clone();
					view::defer(doc, move |app| select(app, root, v));
				})
		})
		.collect();
	items.push(placement::menu(root, i, side.placement));
	#[cfg(desktop)]
	{
		let panel = sides.0[i].panels.iter().find_map(|p| match &p.children {
			PanelBody::Block([Block::Panel { id }]) if matches!(&side.active, View::Panel(key) if key == &p.id) => Some(id.as_str()),
			_ => None,
		});
		if let Some(id) = panel {
			let options = launch::items(app, Some(id));
			if !options.is_empty() {
				items.push(MenuItem::submenu("Open as block", options));
			}
		}
		let options = launch::items(app, None);
		if !options.is_empty() {
			items.push(MenuItem::submenu("New block", options));
		}
	}
	let action = if side.views.len() == 1 {
		"Swap active views"
	} else if i == 0 {
		"Move view to right"
	} else {
		"Move view to left"
	};
	items.push(MenuItem::new(action).on_click(move |doc: &mut Document| {
		view::defer(doc, move |app| move_view(app, root, i));
	}));
	let rect = app.ui.rect(from).raw();
	menus::toggle_at(app, from, rect.x, rect.y + rect.h, items);
}

fn detach(app: &mut Tern, side: &mut Side) {
	if let Some((view, body)) = side.mounted.take() {
		match view {
			View::Explorer => files::park(app),
			View::Changes => changes::undock(app, body),
			View::Inbox => inbox::undock(app, body),
			#[cfg(desktop)]
			View::Panel(_) => panel::undock(app, body),
			_ => {},
		}
		app.ui.set_text(side.content, "");
	}
}

#[cfg(desktop)]
pub(super) fn tick(app: &mut Tern) {
	let Some(&DesktopRoot(root)) = app.ui.state::<DesktopRoot>(app.ui.root()) else {
		return;
	};
	placement::follow(app, root);
	let Some(sides) = app.ui.state::<Sides>(root) else {
		return;
	};
	let bodies = sides.0.each_ref().map(|s| match s.mounted.as_ref()? {
		(View::Panel(_), body) => Some(*body),
		_ => None,
	});
	for body in bodies.into_iter().flatten() {
		panel::tick(app, body);
	}
}

pub(super) fn unmount(app: &mut Tern) {
	let html = app.ui.root();
	if let Some(DesktopRoot(root)) = app.ui.take_state::<DesktopRoot>(html)
		&& let Some(mut sides) = app.ui.take_state::<Sides>(root)
	{
		for side in &mut sides.0 {
			detach(app, side);
		}
		files::leave_desktop(app);
	}
}

fn show(app: &mut Tern, root: NodeId, i: usize, side: &mut Side) {
	if !side.config.visible && side.config.placement == Placement::Full {
		placement::apply(app, side, Placement::Sidebar);
	}
	reveal(&mut app.ui, side, side.config.visible);
	if side
		.mounted
		.as_ref()
		.is_some_and(|(v, _)| *v == side.config.active)
	{
		if !side.config.visible
			&& matches!(side.config.active, View::Inbox | View::Changes | View::Panel(_))
		{
			detach(app, side);
		}
		return;
	}
	detach(app, side);
	let v = &side.config.active;
	if !side.config.visible && *v != View::Explorer {
		return;
	}
	if *v == View::Explorer {
		let body = node(&mut app.ui, side.content, "ws-body ws-files");
		files::embed(app, body);
		side.mounted = Some((v.clone(), body));
		return;
	}
	let head = node(&mut app.ui, side.content, "ws-header");
	let label = v.label(&side.panels);
	let picker = ui!(retain &mut app.ui, head =>
		<button class="ws-view" aria-haspopup="menu" aria-label={label}><i:{v.icon()}/></button>
	);
	ui!(retain &mut app.ui, picker => <span>{label}</span>);
	ui!(retain &mut app.ui, picker => <i:chev/>);
	app.ui.on_event(picker, EventKind::Click, move |doc, _| {
		view::defer(doc, move |app| menu(app, root, i, picker))
	});
	let body = node(&mut app.ui, side.content, "ws-body");
	side.mounted = Some((v.clone(), body));
	match v {
		View::Explorer => unreachable!("Explorer embeds the native Files pane"),
		View::Docs => explorer::mount(app, body),
		View::Agents => {
			button(app, head, Icon::Compose, "New agent", |app| Command::NewAgentBlock.run(app));
			agents::mount(app, body);
		},
		View::Inbox => inbox::dock(app, body),
		View::Changes => changes::dock(app, body),
		View::Panel(id) => {
			let spec = side
				.panels
				.iter()
				.find(|p| p.id == *id)
				.expect("validated panel");
			match &spec.children {
				PanelBody::Items(items) => {
					group(app, body, Axis::Column, items);
				},
				PanelBody::Block([Block::Panel { id }]) => {
					#[cfg(desktop)]
					panel::dock(app, body, id, &spec.id);
					#[cfg(not(desktop))]
					app.ui
						.set_text(body, &format!("{id} requires a desktop host"));
				},
			}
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
	let git = [&config.left, &config.right]
		.iter()
		.any(|s| s.views.contains(&View::Changes));
	files::desktop(app, set_files_open, files_menu, git.then_some(show_changes));
	let panels: Rc<[Panel]> = config.panels.clone().into();
	let end = node(&mut app.ui, body, "su-container ws-trailing");
	bars.extend([root, end]);
	let sides = [(&config.left, "left", 0), (&config.right, "right", 1)].map(|(base, edge, i)| {
		let config = config.saved.as_ref().map_or(base, |s| &s[i]);
		let host = node(&mut app.ui, body, &format!("su-container ws-side ws-{edge}"));
		app.ui.toggle_class(host, "window", config.window);
		let content = node(&mut app.ui, host, "ws-content");
		let var: Rc<str> = format!("--ws-{edge}-width").into();
		let mut side = Side {
			host,
			content,
			config: config.clone(),
			mounted: None,
			panels: panels.clone(),
			width_var: var.clone(),
		};
		rail::mount(&mut app.ui, host, var.clone(), config.width, base.width, i == 1);
		placement::install(app, &mut side, root, i, base);
		show(app, root, i, &mut side);
		app.ui
			.on_action::<rail::Resized>(host, move |doc, &rail::Resized(width)| {
				view::defer(doc, move |app| {
					if let Some(mut sides) = app.ui.take_state::<Sides>(root) {
						let config = &mut sides.0[i].config;
						if config.placement == Placement::Sidebar {
							config.width = width;
						} else {
							config.tile_width = Some(width);
						}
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
