//! The Workspace sidebar's Explorer and Docs bodies: the focused local
//! pane's folder (Docs: its project's documentation) as an expandable tree.
//!
//! Each body owns one `stencil-files` worker, started the first time a local
//! pane is focused. Listings, watcher deltas and git status arrive on the
//! worker's wake; the rows are patched only then, or when a folder opens or
//! the followed folder changes, never per frame. Dropping the body drops the
//! worker and its threads.

use std::path::PathBuf;

use stencil_files::{
	listing::{Flags, Listing},
	model::{Load, NodeIx, Tree},
	proto::{Event, Opts, Prio, Request, join, listing_error_message},
	status::Status,
	worker::{Config, Worker},
};
use stencil_ui::{NodeId, Tag, ui};
use tern_icons::Icon;

use crate::{
	plugins::Origin,
	session::{
		file::FileRef,
		hosts::{self, HostId},
	},
	view::{
		Tern, file,
		reactive::{self, Change, Input, Phase, Reaction},
	},
};

/// Extensions a Docs body lists (folders always list).
const DOCS: &[&str] = &["md", "mdx", "markdown", "txt", "rst", "adoc", "org"];

/// One body's folder state, held on the body node.
struct Explorer {
	/// Lists only folders and documentation files, rooted at the project.
	docs:    bool,
	/// The span naming the shown folder.
	title:   NodeId,
	/// The rows' container.
	list:    NodeId,
	worker:  Option<Worker>,
	/// The focused pane's host and folder last followed.
	host:    HostId,
	pane:    PathBuf,
	/// The root asked of the worker.
	root:    Option<PathBuf>,
	/// `Open`s whose `Opened` is still queued: events before it belong to
	/// an older root.
	pending: u32,
	error:   Option<String>,
	tree:    Tree,
}

impl Explorer {
	fn send(&self, request: Request) {
		if let Some(worker) = &self.worker {
			worker.send(request);
		}
	}

	fn open(&mut self, root: PathBuf) {
		if self.root.as_ref() == Some(&root) {
			return;
		}
		self.tree = Tree::new();
		self.error = None;
		self.pending += 1;
		self.send(Request::Open {
			root: root.clone(),
			opts: Opts { hidden: true, search_ignored: false, metadata: false },
		});
		self.root = Some(root);
	}

	fn list(&mut self, dir: NodeIx) {
		self.tree.set_loading(dir);
		self.send(Request::List { dir: self.tree.rel(dir), prio: Prio::Visible });
	}

	/// Merges every queued event; whether the rows changed.
	fn drain(&mut self) -> bool {
		let mut changed = false;
		while let Some(event) = self.worker.as_ref().and_then(Worker::try_recv) {
			match event {
				Event::Resolved { dir, root } => {
					if self.docs && dir == self.pane {
						self.open(root);
						changed = true;
					}
				},
				Event::Opened { error, .. } => {
					self.pending = self.pending.saturating_sub(1);
					if self.pending == 0 {
						self.error = error;
						if self.error.is_none() {
							self.list(self.tree.root());
						}
						changed = true;
					}
				},
				_ if self.pending > 0 => {},
				Event::Listed { dir, listing } => {
					if let Some(ix) = self.tree.resolve(&dir) {
						self.tree.merge(ix, &listing);
						changed = true;
					}
				},
				Event::Delta { dir, added, removed } => {
					if let Some(ix) = self
						.tree
						.resolve(&dir)
						.filter(|&ix| self.tree.load(ix) == Load::Loaded)
					{
						let kids = self.tree.kids(ix);
						let mut current = Listing::with_capacity(kids.len());
						for &kid in kids {
							current.push(self.tree.name(kid), self.tree.kind(kid), self.tree.flags(kid));
						}
						self.tree.merge(ix, &current.patched(&added, &removed));
						changed = true;
					}
				},
				Event::Failed { dir, error } => {
					if let Some(ix) = self.tree.resolve(&dir) {
						self.tree.fail(ix, error);
						changed = true;
					}
				},
				Event::Status { delta, .. } => {
					if !delta.is_empty() {
						self.tree.apply_status(&delta);
						changed = true;
					}
				},
				Event::Matches { .. } | Event::OpDone { .. } | Event::Live(_) => {},
			}
		}
		changed
	}

	/// Whether `ix` shows in this body.
	fn shows(&self, ix: NodeIx) -> bool {
		if !self.docs {
			return true;
		}
		let flags = self.tree.flags(ix);
		if flags.has(Flags::HIDDEN) || flags.has(Flags::IGNORED) {
			return false;
		}
		if self.tree.kind(ix).is_dir() {
			return true;
		}
		let name = self.tree.name_str(ix).to_lowercase();
		match name.rsplit_once('.') {
			Some((_, ext)) => DOCS.contains(&ext),
			None => name.starts_with("readme"),
		}
	}

	fn rows(&self, dir: NodeIx, depth: u16, out: &mut Vec<Row>) {
		for &ix in self.tree.kids(dir) {
			if !self.shows(ix) {
				continue;
			}
			let is_dir = self.tree.kind(ix).is_dir();
			let open = is_dir && self.tree.is_open(ix);
			out.push(Row {
				ix,
				depth,
				name: self.tree.name_str(ix).into_owned(),
				dir: is_dir,
				open,
				loading: open && self.tree.load(ix) == Load::Loading,
				hidden: self.tree.flags(ix).has(Flags::HIDDEN),
				status: if is_dir {
					self.tree.aggregate(ix)
				} else {
					self.tree.status(ix)
				},
			});
			if open && self.tree.load(ix) == Load::Loaded {
				self.rows(ix, depth + 1, out);
			}
		}
	}
}

/// A shown row, owned so the patch can borrow the document.
struct Row {
	ix:      NodeIx,
	depth:   u16,
	name:    String,
	dir:     bool,
	open:    bool,
	loading: bool,
	hidden:  bool,
	status:  Status,
}

/// A row pressed: a folder toggles, a file opens.
#[derive(Clone, Copy)]
struct Press(NodeIx);

/// Follows the focused pane while the body is mounted.
struct Follow;

impl Reaction for Follow {
	type Props = NodeId;

	const INPUTS: &'static [Input] = &[Input::Session, Input::Pane];
	const PHASE: Phase = Phase::Details;

	fn react(app: &mut Tern, _: NodeId, body: &NodeId, _: Change) {
		sync(app, *body);
	}
}

/// Mounts the tree into `body` (one per body); `title` names its root.
/// `docs` lists only folders and documentation under the project root.
pub(super) fn mount(app: &mut Tern, body: NodeId, title: NodeId, docs: bool) {
	let list = app.ui.create(Tag::Div);
	app.ui.add_classes(list, "ws-explorer");
	app.ui.append(body, list);
	app.ui.set_state(body, Explorer {
		docs,
		title,
		list,
		worker: None,
		host: hosts::LOCAL,
		pane: PathBuf::new(),
		root: None,
		pending: 0,
		error: None,
		tree: Tree::new(),
	});
	app.ui.on_action::<Press>(list, move |doc, &Press(ix)| {
		crate::view::defer(doc, move |app| press(app, body, ix));
		true
	});
	reactive::install::<Follow>(&mut app.ui, list, body);
	sync(app, body);
	render(app, body);
}

/// Lists every shown folder again and re-reads git status.
pub(super) fn refresh(app: &mut Tern, body: NodeId) {
	let Some(state) = app.ui.state_mut::<Explorer>(body) else {
		return;
	};
	if state.pending > 0 || state.error.is_some() || state.root.is_none() {
		return;
	}
	let mut dirs = vec![state.tree.root()];
	let mut at = 0;
	while let Some(&dir) = dirs.get(at) {
		at += 1;
		let open = state
			.tree
			.kids(dir)
			.iter()
			.filter(|&&k| state.tree.is_open(k) && state.tree.load(k) == Load::Loaded);
		dirs.extend(open);
	}
	for dir in dirs {
		state.send(Request::List { dir: state.tree.rel(dir), prio: Prio::Visible });
	}
	state.send(Request::Refresh);
}

/// Follows the focused pane's folder when it is on this machine; a remote
/// or folderless pane leaves the last one shown.
fn sync(app: &mut Tern, body: NodeId) {
	let Some(pane) = app.session.focused() else {
		return;
	};
	let host = hosts::host_of(pane.id);
	if !hosts::on_this_machine(host) || pane.dir.path.as_os_str().is_empty() {
		return;
	}
	let Some(state) = app.ui.state_mut::<Explorer>(body) else {
		return;
	};
	if state.host == host && state.pane == pane.dir.path {
		return;
	}
	state.host = host;
	state.pane.clone_from(&pane.dir.path);
	let list = state.list;
	if state.worker.is_none() {
		let wake = app.worker_wake(list, move |app| poll(app, body));
		let config = Config { quiet: crate::filetree::quiet_dirs(), ..Config::default() };
		let worker = Worker::start(config, wake)
			.inspect_err(|error| tracing::warn!(%error, "cannot start the desktop explorer"))
			.ok();
		let Some(state) = app.ui.state_mut::<Explorer>(body) else {
			return;
		};
		if let Some(worker) = &worker {
			worker.send(Request::Shown(true));
		}
		state.worker = worker;
	}
	let Some(state) = app.ui.state_mut::<Explorer>(body) else {
		return;
	};
	if state.docs {
		state.send(Request::Resolve { dir: state.pane.clone() });
	} else {
		let dir = state.pane.clone();
		state.open(dir);
	}
	render(app, body);
}

fn poll(app: &mut Tern, body: NodeId) {
	if app
		.ui
		.state_mut::<Explorer>(body)
		.is_some_and(Explorer::drain)
	{
		render(app, body);
	}
}

fn press(app: &mut Tern, body: NodeId, ix: NodeIx) {
	let Some(state) = app.ui.state_mut::<Explorer>(body) else {
		return;
	};
	if !state.tree.is_live(ix) {
		return;
	}
	if state.tree.kind(ix).is_dir() {
		let open = !state.tree.is_open(ix);
		state.tree.set_open(ix, open);
		if open && matches!(state.tree.load(ix), Load::Unloaded | Load::Failed) {
			state.list(ix);
		}
		render(app, body);
		return;
	}
	let Some(root) = &state.root else {
		return;
	};
	let file = FileRef { host: state.host, path: join(root, &state.tree.rel(ix)) };
	file::open_from(app, file::Open::new(file, file::Where::Default), Origin::Files);
}

fn render(app: &mut Tern, body: NodeId) {
	let Some(state) = app.ui.state::<Explorer>(body) else {
		return;
	};
	let (title, list) = (state.title, state.list);
	let shown = state.root.as_ref().unwrap_or(&state.pane);
	let name = shown
		.file_name()
		.unwrap_or(shown.as_os_str())
		.to_string_lossy()
		.into_owned();
	let error = state
		.error
		.as_deref()
		.map(|e| listing_error_message(e).into_owned());
	let mut rows = Vec::new();
	if state.pending == 0 && state.root.is_some() {
		state.rows(state.tree.root(), 0, &mut rows);
	}
	if !state.docs {
		app.ui.set_text(title, &name);
	}
	ui!(patch &mut app.ui, list =>
		<div class="ws-explorer" role="tree" aria-label={name.as_str()}>
			if let Some(error) = &error {
				<div class="ex-state">{error.as_str()}</div>
			}
			for row in &rows, key = row.ix.0 {
				<button class="ex-row" role="treeitem" class:dir={row.dir} class:open={row.open}
					class:loading={row.loading} class:hid={row.hidden}
					class:s-new={row.status == Status::Untracked} class:s-stg={row.status == Status::Staged}
					class:s-mod={row.status == Status::Modified} class:s-bad={row.status == Status::Conflicted}
					aria-level={u32::from(row.depth) + 1}
					aria-expanded={row.dir.then_some(if row.open { "true" } else { "false" })}
					on:click={Press(row.ix)}>
					for d in 0..row.depth, key = d {
						<span class="ex-indent"/>
					}
					if row.dir {
						<i:chev-r class="ex-tw"/>
						<i:folder class="ex-ic"/>
					} else {
						<span class="ex-tw"/>
						<i:file class="ex-ic"/>
					}
					<span class="ex-name">{row.name.as_str()}</span>
					if !row.dir && row.status != Status::Clean {
						<span class="ex-mark">{mark(row.status)}</span>
					}
				</button>
			}
		</div>
	);
}

/// A file's git letter.
const fn mark(status: Status) -> &'static str {
	match status {
		Status::Clean => "",
		Status::Untracked => "U",
		Status::Staged => "A",
		Status::Modified => "M",
		Status::Conflicted => "!",
	}
}
