//! Item placement is independent of the container. Only live leaves subscribe
//! to session updates; nested groups and captions are built once per plan.

use stencil_i18n::tr;
use stencil_ui::{Document, NodeId, Tag, ui};
use tern_icons::Icon;

use super::actions;
use crate::{
	session::{file::FileRef, hosts},
	settings::surfaces::{Axis, Item},
	view::{
		Tern, carly,
		commands::Command,
		files, palette,
		reactive::{self, Change, Phase, Reaction},
		tabbar, widgets,
	},
	widgets::Placed,
};

pub(super) fn node(doc: &mut Document, parent: NodeId, classes: &str) -> NodeId {
	let child = doc.create(Tag::Div);
	doc.add_classes(child, classes);
	doc.append(parent, child);
	child
}

pub(super) fn group(app: &mut Tern, parent: NodeId, axis: Axis, children: &[Item]) -> NodeId {
	let class = match axis {
		Axis::Row => "su-group su-row-items",
		Axis::Column => "su-group su-column-items",
	};
	let root = node(&mut app.ui, parent, class);
	for child in children {
		match child {
			Item::Group { axis, children } => {
				group(app, root, *axis, children);
			},
			Item::Command { id, label } => {
				let host = node(&mut app.ui, root, "su-command su-leaf");
				actions::button(app, host, id, label.as_deref());
			},
			Item::Widget { id, style } => {
				let host = node(&mut app.ui, root, "su-widget su-leaf");
				widgets::mount_inline(app, host, Placed { id: id.clone(), style: style.clone() });
			},
			Item::Text { text } => {
				let host = node(&mut app.ui, root, "su-caption su-leaf");
				app.ui.append_text(host, text);
			},
			Item::Spacer {} => {
				node(&mut app.ui, root, "su-spacer");
			},
			Item::Divider {} => {
				node(&mut app.ui, root, "su-divider");
			},
			Item::Sessions {} => mount(app, root, Control::Sessions),
			Item::Projects {} => mount(app, root, Control::Projects),
			Item::Switcher {} => mount(app, root, Control::Switcher),
			Item::Breadcrumbs {} => mount(app, root, Control::Breadcrumbs),
			Item::Search {} => mount(app, root, Control::Search),
			Item::Prompt {} => mount(app, root, Control::Prompt),
			Item::Voice {} => mount(app, root, Control::Voice),
		}
	}
	root
}

#[derive(Clone, Copy)]
enum Control {
	Switcher,
	Breadcrumbs,
	Sessions,
	Projects,
	Search,
	Prompt,
	Voice,
}

#[derive(Clone)]
enum Pick {
	Commands,
	Sessions,
	Session(u64),
	Tab(u64),
	Directory(FileRef),
	Prompt,
	Voice,
}

fn mount(app: &mut Tern, parent: NodeId, control: Control) {
	let host = node(&mut app.ui, parent, "su-leaf");
	app.ui.on_action::<Pick>(host, |doc, action| {
		let pick = action.clone();
		crate::view::defer(doc, move |app| match pick {
			Pick::Commands => palette::open_commands(app),
			Pick::Sessions => Command::SwitchSession.run(app),
			Pick::Session(id) => {
				if let Some(space) = app.session.space_of(id) {
					app.session.set_folded(id, !space.folded);
					app.render();
				}
			},
			Pick::Tab(id) => {
				if let Some(index) = app.session.tabs.iter().position(|t| t.id == id) {
					tabbar::select(app, index);
				}
			},
			Pick::Directory(dir) => files::open_dir(app, &dir),
			Pick::Prompt => carly::open(app),
			Pick::Voice => carly::surface_voice(app),
		});
		true
	});
	reactive::install::<Control>(&mut app.ui, host, control);
}

impl Reaction for Control {
	type Props = Self;

	const PHASE: Phase = Phase::Details;

	fn react(app: &mut Tern, host: NodeId, which: &Self, _: Change) {
		match which {
			Self::Sessions => sessions(app, host),
			Self::Breadcrumbs | Self::Projects => {
				folders(app, host, matches!(which, Self::Breadcrumbs))
			},
			Self::Switcher => {
				let name = &app.session.current_space().name;
				ui!(patch &mut app.ui, host =>
					<div class="su-leaf su-switcher">
						<button class="su-button" aria-haspopup="dialog" aria-label={name.as_str()} on:click={Pick::Sessions}>
							<i:layers/><span>{name.as_str()}</span><i:chev/>
						</button>
					</div>
				);
			},
			Self::Search => {
				let label = tr!("core.palette.commands");
				ui!(patch &mut app.ui, host =>
					<div class="su-leaf su-search">
						<button class="su-button" aria-haspopup="dialog" aria-label={label.as_ref()} on:click={Pick::Commands}>
							<i:search/><span>{label.as_ref()}</span>
						</button>
					</div>
				);
			},
			Self::Prompt => {
				ui!(patch &mut app.ui, host =>
					<div class="su-leaf su-prompt">
						<button class="su-button" on:click={Pick::Prompt}>
							<i:message/><span>{tr!("files_carly.carly_mod.ask_carly")}</span>
						</button>
					</div>
				);
			},
			Self::Voice => {
				let available = carly::thinks_here(app) && cfg!(desktop);
				let live = carly::voice_on(app);
				let label = tr!("files_carly.carly_mod.talk_to_carly");
				ui!(patch &mut app.ui, host =>
					<div class="su-leaf su-voice">
						<button class="su-button icon-btn" disabled={!available} aria-label={label.as_ref()} title={label.as_ref()}
							aria-pressed={if live { "true" } else { "false" }} on:click={Pick::Voice}><i:mic/></button>
					</div>
				);
			},
		}
	}
}

fn sessions(app: &mut Tern, host: NodeId) {
	let s = &app.session;
	let spaces = s.listed_spaces();
	let active = s.tab().map(|t| t.id);
	let plugins = &app.plugins;
	ui!(patch &mut app.ui, host =>
		<div class="su-leaf su-sessions">
			for space in &spaces, key = space.id {
				<div class="su-session">
					<button class="su-button su-heading" aria-expanded={if space.folded { "false" } else { "true" }} on:click={Pick::Session(space.id)}>
						<i:chev-r/><span>{space.name.as_str()}</span>
						if s.spans_hosts() && let Some(host) = s.host(hosts::host_of(space.id)) {
							<span class="su-origin">{host.name.as_str()}</span>
						}
					</button>
					if !space.folded {
						for tab in s.tabs.iter().filter(|t| t.space == space.id), key = tab.id {
							<button class="su-button su-tab" aria-current={(active == Some(tab.id)).then_some("true")} on:click={Pick::Tab(tab.id)}>
								<i:terminal/><span>{tabbar::tab_name(s, plugins, tab).unwrap_or_else(|| s.tab_title(tab))}</span>
							</button>
						}
					}
				</div>
			}
		</div>
	);
}

/// Each row carries the reporting host, so selecting a remote path never
/// opens a matching local path. Keep the last three ancestors in a strip.
fn folders(app: &mut Tern, host: NodeId, crumbs: bool) {
	let s = &app.session;
	let mut dirs = Vec::new();
	if crumbs {
		if let Some(pane) = s.focused() {
			let origin = hosts::host_of(pane.id);
			dirs.extend(
				pane
					.dir
					.path
					.ancestors()
					.take(3)
					.map(|path| FileRef { host: origin, path: path.to_owned() }),
			);
			dirs.reverse();
		}
	} else {
		let mut seen = stencil_hash::HashSet::default();
		for pane in &s.panes {
			let host = hosts::host_of(pane.id);
			if seen.insert((host, &pane.dir.path)) {
				dirs.push(FileRef { host, path: pane.dir.path.clone() });
			}
		}
	}
	let class = if crumbs {
		"su-leaf su-crumbs"
	} else {
		"su-leaf su-projects"
	};
	ui!(patch &mut app.ui, host =>
		<div class={class} class:empty={dirs.is_empty()}>
			for (i, dir) in dirs.iter().enumerate(), key = i {
				<button class="su-button su-path" on:click={Pick::Directory(dir.clone())} aria-label={dir.path.to_string_lossy()}>
					if !crumbs { <i:folder/> }
					if crumbs && i > 0 { <i:chev-r/> }
					<span>{dir.path.file_name().unwrap_or(dir.path.as_os_str()).to_string_lossy()}</span>
				</button>
			}
		</div>
	);
}
