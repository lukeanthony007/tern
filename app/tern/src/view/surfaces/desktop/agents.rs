//! The Workspace sidebar's Agents list: every agent pane in the window,
//! grouped under the folder it was launched in, each a row with its session
//! icon (or its program's symbol), its name and a state dot. A pane whose
//! agent waits on you leads its group, and a group holding one leads the
//! list. A group's head folds it; a row goes to its pane (switching tab and
//! session). Shells are not agents ([`Pane::is_agent`]).
//!
//! The Inbox variant lists only the agents that ask for a look: waiting,
//! failed, finished or rang the bell out of sight ([`Mark::of`]), most
//! pressing first.
//!
//! The rows follow screen output (a status or title change), so the model
//! is compared before patching: an unchanged list patches nothing.

use stencil_hash::HashSet;
use stencil_i18n::tr;
use stencil_ui::{NodeId, ui};
use tern_icons::Icon;

use super::super::{actions, components};
use crate::{
	session::{Pane, Session, hosts, mark::Glyph},
	view::{
		Tern,
		deck::{self, Mark},
		reactive::{self, Change, Phase, Reaction},
		stage,
	},
};

/// Mounts the list (and, outside the Inbox, the New session foot) into the
/// sidebar's `.ws-body` `body`.
pub(super) fn mount(app: &mut Tern, body: NodeId, inbox: bool) {
	let list = components::node(&mut app.ui, body, "ws-ag-list");
	app.ui.set_state(list, Folded::default());
	app.ui.on_action::<Pick>(list, move |doc, pick| {
		match pick {
			Pick::Fold(key) => {
				if let Some(Folded(keys)) = doc.state_mut::<Folded>(list)
					&& !keys.remove(key)
				{
					keys.insert(key.clone());
				}
				doc.invalidate(list);
			},
			&Pick::Go(pane) => crate::view::defer(doc, move |app| go(app, pane)),
		}
		true
	});
	reactive::install::<List>(&mut app.ui, list, inbox);
	if !inbox {
		let foot = components::node(&mut app.ui, body, "ws-ag-foot");
		let host = components::node(&mut app.ui, foot, "su-command su-leaf");
		actions::button(app, host, "new_session", Some("New workspace"));
	}
}

/// The folders whose groups are folded, by group key.
#[derive(Default)]
struct Folded(HashSet<String>);

#[derive(Clone)]
enum Pick {
	/// Folds or unfolds the group with this key.
	Fold(String),
	/// Goes to this pane.
	Go(u64),
}

/// One launch folder's agents.
#[derive(Clone, PartialEq)]
struct Group {
	/// The host and folder it stands for.
	key:    String,
	/// The folder's name.
	name:   String,
	folded: bool,
	rows:   Vec<Row>,
}

/// One agent pane.
#[derive(Clone, PartialEq)]
struct Row {
	pane:   u64,
	/// Its session's icon (an emoji or a Nerd Fonts glyph), when its title
	/// is in the card form; else [`Self::icon`].
	glyph:  Option<Glyph>,
	/// The icon chosen for its program, else the program's monochrome
	/// symbol (as a text-only tab's face, `deck::face`).
	icon:   Icon,
	/// What to call it: its tab's name, its session's code, its label.
	title:  String,
	/// The whole session title behind a code.
	full:   Option<String>,
	mark:   Option<Mark>,
	/// Its working mark is a command running without saying it works.
	still:  bool,
	/// Its state in words, for its accessible description.
	status: Option<String>,
	/// It is the pane in front of you.
	here:   bool,
}

/// The list as last patched.
struct Shown(Vec<Group>);

struct List;

impl Reaction for List {
	type Props = bool;

	const PHASE: Phase = Phase::Details;
	const SCREENS: bool = true;

	fn react(app: &mut Tern, host: NodeId, inbox: &bool, _: Change) {
		let inbox = *inbox;
		let groups = {
			let folded = app.ui.state::<Folded>(host).map(|f| &f.0);
			groups(&app.session, inbox, folded)
		};
		if app.ui.state::<Shown>(host).is_some_and(|s| s.0 == groups) {
			return;
		}
		let empty = if inbox {
			tr!("phone.inbox.nothing_needs_you")
		} else {
			tr!("widgets.skins_agents.no_agents")
		};
		ui!(patch &mut app.ui, host =>
			<div class="ws-ag-list" class:inbox={inbox}>
				if groups.is_empty() {
					<div class="ws-ag-empty">{empty.as_ref()}</div>
				}
				for g in &groups, key = g.key.clone() {
					<div class="ws-ag-group" class:folded={g.folded}>
						<button class="ws-ag-head" aria-expanded={if g.folded { "false" } else { "true" }}
							on:click={Pick::Fold(g.key.clone())}>
							<span>{g.name.as_str()}</span><i:chev/>
						</button>
						<div class="ws-ag-rows" inert={g.folded}>
							<div class="ws-ag-in">
								for r in &g.rows, key = r.pane {
									<button class="ws-ag-row" aria-current={r.here.then_some("true")}
										aria-description={r.status.as_deref()} title={r.full.as_deref()}
										on:click={Pick::Go(r.pane)}>
										if let Some(glyph) = &r.glyph {
											<span class="ws-ag-g">{glyph.as_str()}</span>
										} else {
											<i:{r.icon}/>
										}
										<span class="ws-ag-t">{r.title.as_str()}</span>
										if let Some(mark) = r.mark {
											<span class="ws-ag-st" data-st={mark.key()}
												data-still={r.still.then_some("")}/>
										}
									</button>
								}
							</div>
						</div>
					</div>
				}
			</div>
		);
		app.ui.set_state(host, Shown(groups));
	}
}

/// Session `s`'s agent panes by launch folder; `inbox`: only those that ask
/// for a look.
fn groups(s: &Session, inbox: bool, folded: Option<&HashSet<String>>) -> Vec<Group> {
	let here = s.focus_id();
	let mut groups: Vec<Group> = Vec::new();
	for p in s.panes.iter().filter(|p| p.is_agent()) {
		let card = deck::Card::of(s, p);
		// A finish marks no row of the list (the inbox keeps it); working is
		// no reason for a look.
		let mark = if inbox {
			match Mark::of(p) {
				None | Some(Mark::Working) => continue,
				mark => mark,
			}
		} else {
			card.mark
		};
		let (title, full) = title(s, p);
		let row = Row {
			pane: p.id,
			glyph: card.glyph,
			icon: card.icon.unwrap_or_else(|| card.program.glyph()),
			title,
			full,
			mark,
			still: card.still,
			status: mark.map(Mark::sentence),
			here: here == Some(p.id),
		};
		let (key, name) = folder(s, p);
		match groups.iter_mut().find(|g| g.key == key) {
			Some(group) => group.rows.push(row),
			None => groups.push(Group {
				folded: folded.is_some_and(|keys| keys.contains(&key)),
				key,
				name,
				rows: vec![row],
			}),
		}
	}
	let rank = |row: &Row| {
		if inbox {
			row.mark.map_or(u8::MAX, |m| m as u8)
		} else {
			u8::from(row.mark != Some(Mark::Waiting))
		}
	};
	for group in &mut groups {
		group.rows.sort_by_key(rank);
	}
	groups.sort_by_key(|g| g.rows.first().map(rank));
	groups
}

/// What agent pane `p` is called: the name you gave its tab when it is
/// alone there, else its session's code (with the whole title behind it),
/// else its label.
fn title(s: &Session, p: &Pane) -> (String, Option<String>) {
	let named = s
		.pane_tab(p.id)
		.filter(|tab| tab.root.leaves().len() == 1)
		.and_then(|tab| tab.name.clone());
	if let Some(name) = named {
		return (name, None);
	}
	match p.mark() {
		Some(mark) => (mark.code.to_owned(), Some(mark.title.to_owned())),
		None => (p.label(), None),
	}
}

/// Agent pane `p`'s group key and name: a linked worktree groups under its
/// project, any other folder under itself, by its own name; another host's
/// folders never join this machine's.
fn folder(s: &Session, p: &Pane) -> (String, String) {
	let place = s.place(p);
	let host = hosts::host_of(p.id);
	if place.icon == Icon::Tree {
		let project = place.label.split('/').next().unwrap_or_default().to_owned();
		return (format!("{host}\0{project}"), project);
	}
	let name = place
		.label
		.rsplit('/')
		.next()
		.filter(|name| !name.is_empty())
		.unwrap_or(&place.label)
		.to_owned();
	(format!("{host}\0{}", p.dir.path.display()), name)
}

/// Goes to pane `pane`, switching tab and session.
fn go(app: &mut Tern, pane: u64) {
	app.session.focus(pane);
	stage::focus_grid(app);
	app.render();
}
