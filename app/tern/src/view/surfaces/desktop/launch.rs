//! Open new session panes without moving or replacing the sidebar's content.

use stencil_ui::Document;
use tern_icons::Icon;

use super::MenuItem;
use crate::{
	session::{Session, file::Where, hosts},
	settings::BlockKind,
	view::{self, Tern, menus},
};

const PANEL: &str = "style-mux.panel";
const GALLERY: &str = "style-mux.view";

#[derive(Clone)]
enum Launch {
	Terminal,
	Agent,
	Plugin { kind: &'static str, args: Vec<String>, how: Where },
}

impl Launch {
	fn available(&self, session: &Session) -> bool {
		match self {
			Self::Terminal | Self::Agent => true,
			Self::Plugin { kind, how, .. } => {
				session.current_host() == hosts::LOCAL
					&& (*how != Where::Pip || session.tab().is_some())
					&& session
						.plugin_pane(hosts::LOCAL, kind, Vec::new())
						.is_some()
			},
		}
	}

	fn open(self, session: &mut Session) {
		// Recheck after deferral: the active host or its catalog may have changed
		// while the menu was open. Never switch a remote session to this machine.
		if !self.available(session) {
			return;
		}
		match self {
			Self::Terminal => session.new_block(BlockKind::Shell),
			Self::Agent => session.new_block(BlockKind::Agent),
			Self::Plugin { kind, args, how } => {
				// Tern's automatic Beside can choose a vertical split. An
				// explicit split from this menu must honor the chosen axis.
				let how = match (how, session.focus_id()) {
					(Where::Beside, Some(id)) => Where::Split(id, crate::layout::Dir::Right),
					_ => how,
				};
				session.new_plugin_block(hosts::LOCAL, kind, args, None, how);
			},
		}
	}
}

fn item(app: &Tern, label: &str, icon: Icon, launch: Launch) -> Option<MenuItem> {
	launch.available(&app.session).then(|| {
		MenuItem::new(label)
			.lead(icon)
			.on_click(move |doc: &mut Document| {
				let launch = launch.clone();
				view::defer(doc, move |app| {
					menus::close(app);
					super::placement::restore(app);
					launch.open(&mut app.session);
					app.render();
				});
			})
	})
}

/// A panel's placements, or the desktop's ordinary new-pane choices.
/// `panel` is an installed panel id, passed unchanged to Style Mux.
pub(super) fn items(app: &Tern, panel: Option<&str>) -> Vec<MenuItem> {
	if let Some(id) = panel {
		return [
			("New tab", Icon::Plus, Where::Tab),
			("Split right", Icon::Columns, Where::Beside),
			("Below", Icon::SplitDown, Where::Below),
			("Picture in picture", Icon::Pip, Where::Pip),
		]
		.into_iter()
		.filter_map(|(label, icon, how)| {
			item(app, label, icon, Launch::Plugin { kind: PANEL, args: vec![id.to_owned()], how })
		})
		.collect();
	}
	[
		item(app, "Terminal", Icon::Terminal, Launch::Terminal),
		item(app, "Agent", Icon::Message, Launch::Agent),
		item(app, "Style views", Icon::Grid, Launch::Plugin {
			kind: GALLERY,
			args: Vec::new(),
			how:  Where::Beside,
		}),
	]
	.into_iter()
	.flatten()
	.collect()
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::settings::Settings;

	fn session() -> Session {
		Session::new(Settings::default(), "/tmp".into(), true)
	}

	#[test]
	fn unavailable_style_launch_keeps_the_existing_pane_and_focus() {
		let mut session = session();
		let focus = session.focus_id();
		for (kind, args) in [(PANEL, vec![String::from("docs")]), (GALLERY, Vec::new())] {
			for how in [Where::Tab, Where::Beside, Where::Below, Where::Pip] {
				Launch::Plugin { kind, args: args.clone(), how }.open(&mut session);
				assert_eq!(session.focus_id(), focus);
				assert!(session.pane(focus.unwrap()).is_some());
			}
		}
	}

	#[test]
	fn terminal_and_agent_launch_keep_the_existing_panes() {
		let mut session = session();
		let original = session.focus_id().unwrap();
		Launch::Terminal.open(&mut session);
		let terminal = session.focus_id().unwrap();
		assert_ne!(terminal, original);
		Launch::Agent.open(&mut session);
		let agent = session.focus_id().unwrap();
		assert_ne!(agent, terminal);
		assert!(session.pane(original).is_some());
		assert!(session.pane(terminal).is_some());
		assert!(session.pane(agent).is_some());
	}
}
