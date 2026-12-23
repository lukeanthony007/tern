//! Resolve a Style menu against the pressed row, never the active tab or a
//! row index. A status update can reorder the list while a menu is open.

use stencil_kit::MenuItem;
use stencil_ui::{Document, Event, EventKind, Key, NodeId, PointerButton};
use tern_icons::Icon;

use super::{Folded, Pick, Shown, go, group_dir, leave_sidebar, title};
use crate::{
	session::Pane,
	settings::{
		BlockKind,
		surfaces::{SidebarAction as Action, Surface},
	},
	view::{self, Tern, commands::Command, guard, menus},
};

pub(super) fn attach(app: &mut Tern, body: NodeId, list: NodeId) {
	app.ui.on(body, EventKind::PointerDown, move |doc, ev| {
		if ev.button == PointerButton::Secondary {
			request(doc, ev, list, ev.x, ev.y);
		}
	});
	app.ui.on(body, EventKind::KeyDown, move |doc, ev| {
		if ev.key == Some(Key::F(10)) && ev.mods.shift {
			let rect = doc.rect_now(ev.target).raw();
			request(doc, ev, list, rect.x, rect.bottom());
		}
	});
}

fn request(doc: &mut Document, ev: &mut Event, list: NodeId, x: f32, y: f32) {
	ev.prevent();
	ev.stop();
	let anchor = doc.closest(ev.target, "[data-agent-pane]");
	let target = anchor.and_then(|node| {
		let pane = doc.attr(node, "data-agent-pane")?.text()?.parse().ok()?;
		Some((node, pane, doc.has_class(node, "ws-ag-head")))
	});
	view::defer(doc, move |app| {
		let Some([Surface::Desktop { frame }]) = app.session.settings.surfaces.as_deref() else {
			return;
		};
		let Some(config) = frame.sidebar_menus.as_deref() else {
			return;
		};
		let Some(Shown(groups)) = app.ui.state::<Shown>(list) else {
			return;
		};
		let (spec, pane) = match target {
			Some((node, id, group)) => {
				let Some(pane) = app.session.pane(id).filter(|p| p.is_agent()) else {
					return;
				};
				let spec = if group {
					&config.agent_group
				} else {
					&config.agent
				};
				(spec, Some((node, pane, group)))
			},
			None => (&config.agents, None),
		};
		let items = menus::groups(spec.iter().map(|section| {
			section
				.iter()
				.filter_map(|&action| match pane {
					Some((node, p, group)) => entry(app, list, node, p, group, action),
					None => area(list, groups, action),
				})
				.collect()
		}));
		if !items.is_empty() {
			menus::open_at(app, x, y, items);
		}
	});
}

fn entry(
	app: &Tern,
	list: NodeId,
	anchor: NodeId,
	pane: &Pane,
	group: bool,
	action: Action,
) -> Option<MenuItem> {
	let id = pane.id;
	let s = &app.session;
	let row = |label: &str, icon, keys: &str, run: fn(&mut Tern, u64)| {
		menus::row(label, icon, keys, move |app| {
			if app.session.pane(id).is_some_and(Pane::is_agent) {
				run(app, id);
			}
		})
	};
	let dir = || {
		if group {
			group_dir(s, pane)
		} else {
			pane.dir.path.as_path()
		}
	};
	Some(match action {
		Action::Open => {
			row(&stencil_i18n::tr!("files_carly.files_menu.open"), Icon::Message, "enter", go)
		},
		Action::RenameTab => {
			let tab = s.pane_tab(id).filter(|t| t.root.leaves().len() == 1)?.id;
			menus::row("Rename Tab…", Icon::Pen, "", move |app| {
				if app.ui.is_attached(anchor) && app.session.pane_tab(id).is_some_and(|t| t.id == tab) {
					menus::rename_tab(app, tab, anchor);
				}
			})
		},
		Action::CopyLink => {
			#[cfg(desktop)]
			if view::session_link::shows(app, id) {
				return Some(row(
					"Copy Link to Chat",
					Command::CopySessionLink.icon(),
					"",
					view::session_link::copy_pane,
				));
			}
			return None;
		},
		Action::CopyTitle => {
			let (short, full) = title(s, pane);
			let text = full.unwrap_or(short);
			menus::row("Copy Title", Icon::Copy, "", move |app| app.ui.copy(text.clone()))
		},
		Action::CopyPath => {
			let path = dir().display().to_string();
			menus::row("Copy Folder Path", Icon::Folder, "", move |app| app.ui.copy(path.clone()))
		},
		Action::NewAgent | Action::NewTerminal => {
			// An ssh command can report a directory on a different machine.
			if pane.dir.host.is_some() {
				return None;
			}
			let space = s.pane_space(id)?;
			let cwd = dir().to_owned();
			let (label, icon, kind) = if action == Action::NewAgent {
				if s.settings.agent_command.trim().is_empty() {
					return None;
				}
				("New Agent Here", Command::NewAgentBlock.icon(), BlockKind::Agent)
			} else {
				("New Terminal Here", Icon::Terminal, BlockKind::Shell)
			};
			menus::row(label, icon, "", move |app| {
				if app.session.pane_space(id) != Some(space) {
					return;
				}
				leave_sidebar(app);
				app.session.new_block_tab_in(space, cwd.clone(), kind);
				app.render();
			})
		},
		Action::ToggleGroup => {
			let (key, _) = super::folder(s, pane);
			let folded = app.ui.state::<Folded>(list)?.0.contains(&key);
			let (label, icon) = if folded {
				("Expand Folder", Icon::FolderPlus)
			} else {
				("Collapse Folder", Icon::FolderMinus)
			};
			menus::row(label, icon, "", move |app| {
				if app.ui.is_attached(list) {
					app.ui.emit(list, Pick::Fold(key.clone()));
				}
			})
		},
		Action::Close => row("Close Agent", Icon::X, "", |app, id| {
			guard::close(app, guard::Target::Pane(id));
		})
		.danger(),
		_ => return None,
	})
}

fn area(list: NodeId, groups: &[super::Group], action: Action) -> Option<MenuItem> {
	Some(match action {
		Action::NewAgent => {
			let command = Command::NewAgentBlock;
			menus::row("New Agent", command.icon(), "", move |app| {
				leave_sidebar(app);
				command.run(app);
			})
			.sub(menus::keycaps(command))
		},
		Action::NewWorkspace => menus::row("New Workspace…", Icon::Plus, "", super::new_workspace),
		Action::CollapseAll | Action::ExpandAll => {
			let collapse = action == Action::CollapseAll;
			if groups.iter().all(|group| group.folded == collapse) {
				return None;
			}
			let (label, icon) = if collapse {
				("Collapse All", Icon::FolderMinus)
			} else {
				("Expand All", Icon::Unfold)
			};
			menus::row(label, icon, "", move |app| {
				let Some(Shown(groups)) = app.ui.state::<Shown>(list) else {
					return;
				};
				let mut folded = Folded::default();
				if collapse {
					folded.0.extend(groups.iter().map(|g| g.key.clone()));
				}
				app.ui.set_state(list, folded);
				app.ui.invalidate(list);
			})
		},
		_ => return None,
	})
}
