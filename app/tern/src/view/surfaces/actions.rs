//! An actions surface's contents: one icon button per command the strip
//! declares (`settings.json` `surfaces`, `kind: "actions"`), across the
//! top or bottom of the window or down a side of the stage.
//!
//! A command is a Tern command's id, as `keybindings` spells it
//! (`split_right`), or a plugin command's action (`plugin.<plugin>.<id>`).
//! Each button wears the command's palette icon, is named by its label and
//! titled with its label and shortcut, and runs the command as the palette
//! does. A command that cannot run now is disabled where it stands, so the
//! strip never shifts; one this window does not know (a typo, a plugin not
//! loaded) is not drawn, and a strip left with nothing to draw is marked
//! `.empty` for its host to collapse.
//!
//! The strip follows the window: it is a [`Reaction`] on its host, so a
//! focus or settings change updates what is available, pressed and bound,
//! and it goes with its host's node.

use std::{borrow::Cow, rc::Rc};

use stencil_ui::{Document, Event, Key, NodeId, ui};
use tern_icons::Icon;

use crate::view::{
	Tern,
	commands::Command,
	keymap,
	reactive::{self, Change, Phase, Reaction},
};

/// The commands a strip declares, in order.
type Commands = Rc<[Rc<str>]>;

/// The reaction keeping one strip's buttons current.
struct Strip;

impl Reaction for Strip {
	type Props = Commands;

	const PHASE: Phase = Phase::Details;

	fn react(app: &mut Tern, host: NodeId, commands: &Commands, _: Change) {
		sync(app, host, commands);
	}
}

/// Fills `.tn-action-bar` `root` with one button per command in `commands`
/// and keeps them current until the node goes. Calling it again with a
/// changed declaration replaces the list in place.
pub(super) fn populate(app: &mut Tern, root: NodeId, commands: &[String]) {
	let commands: Commands = commands.iter().map(|c| Rc::from(c.as_str())).collect();
	bind(app, root);
	reactive::install::<Strip>(&mut app.ui, root, commands);
}

fn bind(app: &mut Tern, root: NodeId) {
	app.ui.on_action::<Act>(root, |doc, act| {
		let act = act.clone();
		crate::view::defer(doc, move |app| run(app, &act));
		true
	});
}

/// A command in a mixed group shares resolution, availability and dispatch
/// with a toolbar, but does not install its own toolbar keyboard boundary.
struct Button;

pub(super) fn button(app: &mut Tern, root: NodeId, id: &str, label: Option<&str>) {
	bind(app, root);
	reactive::install::<Button>(&mut app.ui, root, (Rc::from(id), label.map(Rc::from)));
}

impl Reaction for Button {
	type Props = (Rc<str>, Option<Rc<str>>);

	const PHASE: Phase = Phase::Details;

	fn react(app: &mut Tern, host: NodeId, (id, label): &Self::Props, _: Change) {
		let item = entry(app, 0, id);
		let caption = label.as_deref();
		ui!(patch &mut app.ui, host =>
			<div class="su-command su-leaf" class:empty={item.is_none()}>
				if let Some(e) = item.as_ref() {
					<button class="su-button" class:icon-btn={caption.is_none()}
						aria-pressed={e.on.then_some("true")}
						disabled={!e.enabled}
						aria-label={caption.unwrap_or(e.label.as_ref())}
						title={caption.is_none().then_some(e.title.as_str())}
						on:click={e.act.clone()}>
						<i:{e.icon}/>
						if let Some(text) = caption {
							<span>{text}</span>
						}
					</button>
				}
			</div>
		);
	}
}

/// What a button runs.
#[derive(Clone)]
enum Act {
	/// A Tern command.
	Command(Command),
	/// A plugin command, by its action name.
	Plugin(Rc<str>),
}

/// One button as it shows now.
struct Entry {
	/// Its place in the declaration (the button's key).
	slot:    usize,
	act:     Act,
	icon:    Icon,
	/// Its accessible name.
	label:   Cow<'static, str>,
	/// Its tooltip: the label and its shortcut.
	title:   String,
	enabled: bool,
	/// Whether the command names the current state (`aria-pressed`).
	on:      bool,
}

/// The button for command `name`, the strip's `slot`th; `None` when no
/// command or loaded plugin command has that id.
fn entry(app: &Tern, slot: usize, name: &Rc<str>) -> Option<Entry> {
	if let Some(command) = Command::from_id(name) {
		let label = command.label_in(app);
		let title = titled(&label, &command.keys());
		return Some(Entry {
			slot,
			act: Act::Command(command),
			icon: command.icon(),
			label,
			title,
			enabled: command.available(app),
			on: command.current(app),
		});
	}
	let plugin = app
		.plugins
		.commands()
		.iter()
		.find(|c| *c.action == **name)?;
	let caps = keymap::shown_caps(&keymap::Action::Plugin(name.clone()));
	Some(Entry {
		slot,
		act: Act::Plugin(name.clone()),
		icon: tern_surface::icons::named(&plugin.icon).unwrap_or(Icon::Puzzle),
		title: titled(&plugin.title, &caps),
		label: Cow::Owned(plugin.title.clone()),
		enabled: true,
		on: false,
	})
}

/// A tooltip: `label`, then the shortcut `caps` spell where one runs it
/// (`Split right  ⌘D`), as [`Command::title`] does.
fn titled(label: &str, caps: &[Cow<'static, str>]) -> String {
	let keys = keymap::label(caps);
	if keys.is_empty() {
		label.to_owned()
	} else {
		format!("{label}  {keys}")
	}
}

/// Patches strip `host`'s buttons to `commands` as they stand now.
fn sync(app: &mut Tern, host: NodeId, commands: &Commands) {
	let entries: Vec<Entry> = commands
		.iter()
		.enumerate()
		.filter_map(|(slot, name)| entry(app, slot, name))
		.collect();
	// The host says which way it runs; the toolbar carries it for assistive
	// technology and for ↑ ↓ ([`column_keys`]).
	let vertical = app
		.ui
		.attr(host, "aria-orientation")
		.and_then(|v| v.text())
		.is_some_and(|v| v == "vertical");
	ui!(patch &mut app.ui, host =>
		<div class="tn-action-bar" class:empty={entries.is_empty()} aria-label={stencil_i18n::tr!("core.palette.commands")}
			aria-orientation={vertical.then_some("vertical")}
			on:keydown={|doc, ev| column_keys(doc, ev)}>
			for e in &entries, key = e.slot {
				<button class="icon-btn tn-act" type="button"
					aria-pressed={e.on.then_some("true")}
					disabled={!e.enabled}
					aria-label={e.label.as_ref()}
					title={e.title.as_str()}
					on:click={e.act.clone()}>
					<i:{e.icon}/>
				</button>
			}
		</div>
	);
	stencil_kit::Toolbar::attach(&mut app.ui, host);
	stencil_kit::focus::rove(&mut app.ui, host);
}

/// Runs what a button was pressed for, unless it stopped being available
/// between the press and now.
fn run(app: &mut Tern, act: &Act) {
	match act {
		Act::Command(command) => {
			if command.available(app) {
				command.run(app);
			}
		},
		Act::Plugin(name) => {
			crate::plugins::run_action(app, name);
		},
	}
}

/// ↑ ↓ move between a vertical strip's buttons, as ← → do (the kit's
/// toolbar takes those), keeping one Tab stop.
fn column_keys(doc: &mut Document, ev: &mut Event) {
	let m = ev.mods;
	if m.primary || m.secondary || m.alt {
		return;
	}
	let back = match ev.key.as_ref() {
		Some(Key::Up) => true,
		Some(Key::Down) => false,
		_ => return,
	};
	let bar = ev.current;
	if !doc
		.attr(bar, "aria-orientation")
		.and_then(|v| v.text())
		.is_some_and(|v| v == "vertical")
	{
		return;
	}
	let buttons: Vec<NodeId> = doc
		.children(bar)
		.iter()
		.copied()
		.filter(|&n| doc.attr(n, "disabled").is_none())
		.collect();
	let Some(at) = doc
		.focused()
		.and_then(|f| buttons.iter().position(|&n| n == f))
	else {
		return;
	};
	let next = if back {
		at.checked_sub(1)
	} else {
		Some(at + 1).filter(|&n| n < buttons.len())
	};
	let Some(next) = next else {
		return;
	};
	ev.prevent();
	ev.stop();
	for (i, &n) in buttons.iter().enumerate() {
		doc.set_attr(n, "tabindex", if i == next { "0" } else { "-1" });
	}
	stencil_kit::focus::focus_doc(doc, buttons[next]);
}
