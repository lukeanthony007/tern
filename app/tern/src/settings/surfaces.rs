//! Desktop chrome surrounding Tiles. No declaration keeps the built-in shell;
//! an empty list deliberately leaves the stage alone.

use serde::{Deserialize, Deserializer, Serialize};

/// Window edges, clockwise in the order used by the composition frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Edge {
	/// Above the stage.
	Top,
	/// After the stage.
	Right,
	/// Below the stage.
	Bottom,
	/// Before the stage.
	Left,
}

impl Edge {
	/// Whether controls run down a side rather than across a row.
	pub const fn vertical(self) -> bool {
		matches!(self, Self::Left | Self::Right)
	}
}

const fn inset() -> u8 {
	8
}

/// Layout direction independent of the surface hosting a group.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Axis {
	/// Left to right.
	Row,
	/// Top to bottom.
	Column,
}

/// Controls can be composed in any container. Commands are looked up in the
/// window's registry, never evaluated as shell or script source.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase", deny_unknown_fields)]
pub enum Item {
	/// An existing built-in or plugin action.
	Command {
		/// Registry id.
		id:    String,
		/// Visible text instead of an icon alone.
		#[serde(default, skip_serializing_if = "Option::is_none")]
		label: Option<String>,
	},
	/// A native widget with the same live feeds as the status bar.
	Widget {
		/// Widget id.
		id:    String,
		/// Optional skin.
		#[serde(default, skip_serializing_if = "Option::is_none")]
		style: Option<String>,
	},
	/// Non-interactive caption.
	Text {
		/// Plain text.
		text: String,
	},
	/// A nested row or column.
	Group {
		/// Main direction.
		axis:     Axis,
		/// Components in reading order.
		children: Vec<Self>,
	},
	/// Occupies free space along the parent axis.
	Spacer {},
	/// Hairline perpendicular to the parent axis.
	Divider {},
	/// Current session and the session picker.
	Switcher {},
	/// Focused directory and its parents.
	Breadcrumbs {},
	/// Sessions and their tabs.
	Sessions {},
	/// Directories of open panes.
	Projects {},
	/// Command palette.
	Search {},
	/// Assistant composer.
	Prompt {},
	/// Realtime voice control.
	Voice {},
}

/// Thickness of a horizontal bar.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Size {
	/// Standard controls.
	#[default]
	Regular,
	/// Shorter controls.
	Compact,
}

/// Material worn by a floating ornament.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Material {
	/// System popover glass.
	#[default]
	Glass,
	/// Opaque theme surface.
	Solid,
}

const fn width() -> u16 {
	240
}
const fn resizable() -> bool {
	true
}

fn valid_items(items: &[Item], depth: usize, budget: &mut usize) -> bool {
	static COMMAND: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
		regex::Regex::new(
			r"^(?:[a-z][a-z0-9_]*(?::[a-z0-9_]+)?|plugin\.[a-zA-Z0-9_-]+\.[a-zA-Z0-9_-]+)$",
		)
		.expect("command grammar")
	});
	let caption = |s: &str| !s.trim().is_empty() && s.chars().count() <= 120;
	if items.len() > *budget {
		return false;
	}
	*budget -= items.len();
	items.iter().all(|item| match item {
		Item::Group { children, .. } => {
			depth < 4 && !children.is_empty() && valid_items(children, depth + 1, budget)
		},
		Item::Text { text } => caption(text),
		Item::Command { id, label } => COMMAND.is_match(id) && label.as_deref().is_none_or(caption),
		Item::Widget { id, style } => {
			id != "spacer"
				&& !id.contains(char::is_whitespace)
				&& (id.starts_with("usage:") || id.matches('/').count() <= 1)
				&& crate::widgets::Kind::of(id).is_some()
				&& style.as_ref().is_none_or(|s| {
					s.starts_with(|c: char| c.is_ascii_lowercase())
						&& s.bytes().all(|c| {
							c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, b'_' | b'-')
						})
				})
		},
		_ => true,
	})
}

/// An application view, independent of the edge it occupies.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum View {
	/// Files under the focused local pane's working directory.
	Explorer,
	/// Tern sessions and their tabs.
	Sessions,
	/// Project documentation tree.
	Docs,
	/// Flat tab list.
	Tabs,
	/// Agent panes grouped by folder.
	Agents,
	/// Native notification center.
	Inbox,
	/// Working tree, staging and commit composer.
	Changes,
	/// A declared component tree or installed block.
	#[serde(untagged)]
	Panel(String),
}

/// Named views are declared once. Saved placements only refer to their ids.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Panel {
	/// Stable view id.
	pub id:       String,
	/// View menu and header title.
	pub label:    String,
	/// Children fill a column, or one interactive block owns the viewport.
	pub children: PanelBody,
}

/// Blocks own their scrolling, focus and resize lifecycle.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum PanelBody {
	/// A single mounted Style block.
	Block([Block; 1]),
	/// Native surface items, including nested containers.
	Items(Vec<Item>),
}

/// Only an installed panel id crosses this boundary, never executable code.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase", deny_unknown_fields)]
pub enum Block {
	/// A panel registered by the local host.
	Panel {
		/// Block id in the app's enabled panel catalog.
		id: String,
	},
}

/// Where a column presents its selected view. Its content stays mounted
/// while changing placement, including an active plugin or file tree.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Placement {
	/// Reserve space alongside the title row.
	#[default]
	Sidebar,
	/// Reserve workspace space independently of the sidebar width.
	Tile,
	/// Overlay the session without resizing it.
	Float,
	/// Occupy the workspace until returned to the edge.
	Full,
}

impl Placement {
	fn is_sidebar(&self) -> bool {
		*self == Self::Sidebar
	}
}

/// One edge of the desktop, including the views assigned to it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Sidebar {
	/// Presentation of the selected content.
	#[serde(default, skip_serializing_if = "Placement::is_sidebar")]
	pub placement:  Placement,
	/// Last workspace width, independent of the docked width.
	#[serde(default, rename = "tileWidth", skip_serializing_if = "Option::is_none")]
	pub tile_width: Option<u16>,
	/// Width in logical pixels.
	pub width:      u16,
	/// Span the full window instead of starting below the tab row.
	pub window:     bool,
	/// Reserve space in the frame.
	pub visible:    bool,
	/// The selected view, even while hidden.
	pub active:     View,
	/// View menu in display order.
	pub views:      Vec<View>,
}

/// Trailing title row controls.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Tool {
	/// Show the attention list on its assigned side.
	Inbox,
	/// Open the palette.
	Search,
	/// Open preferences.
	Settings,
	/// Show or hide the right sidebar.
	SidebarRight,
}

/// Sidebar menus carry action ids, never shell commands or pane ids. Each
/// target supplies the pane, folder or list under the pointer at invocation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SidebarAction {
	/// Switch to the chosen pane, even in another session.
	Open,
	/// Rename the tab dedicated to this agent.
	RenameTab,
	/// Start the configured agent in the target directory.
	NewAgent,
	/// Start a shell in the target directory.
	NewTerminal,
	/// Copy the full title, not its abbreviated row label.
	CopyTitle,
	/// Copy the agent's directory or the group's project root.
	CopyPath,
	/// Copy a link to a running chat.
	CopyLink,
	/// Request a guarded close of just this pane.
	Close,
	/// Toggle the selected folder's disclosure.
	ToggleGroup,
	/// Choose a folder and open the configured agent there in a new tab.
	NewWorkspace,
	/// Fold every folder in this list.
	CollapseAll,
	/// Unfold every folder in this list.
	ExpandAll,
}

/// Each inner list is a group of rows. Empty menus disable that target.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub struct SidebarMenus {
	/// An individual agent row.
	pub agent:       Vec<Vec<SidebarAction>>,
	/// A folder heading, including a folded one.
	pub agent_group: Vec<Vec<SidebarAction>>,
	/// The rest of the Agents list, even when empty.
	pub agents:      Vec<Vec<SidebarAction>>,
}

impl SidebarMenus {
	fn valid(&self) -> bool {
		use SidebarAction::{
			Close, CollapseAll, CopyLink, CopyPath, CopyTitle, ExpandAll, NewAgent, NewTerminal,
			NewWorkspace, Open, RenameTab, ToggleGroup,
		};
		fn valid(groups: &[Vec<SidebarAction>], allowed: &[SidebarAction]) -> bool {
			let mut seen = stencil_hash::HashSet::default();
			groups
				.iter()
				.all(|g| !g.is_empty() && g.iter().all(|id| allowed.contains(id) && seen.insert(id)))
		}
		valid(&self.agent, &[
			Open,
			RenameTab,
			NewAgent,
			NewTerminal,
			CopyTitle,
			CopyPath,
			CopyLink,
			Close,
		]) && valid(&self.agent_group, &[ToggleGroup, NewAgent, NewTerminal, CopyPath])
			&& valid(&self.agents, &[NewAgent, NewWorkspace, CollapseAll, ExpandAll])
	}
}

/// Logical lengths from the selected wide layout, before interface zoom.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Desktop {
	/// Initial left column.
	pub left:          Sidebar,
	/// Initial right column.
	pub right:         Sidebar,
	/// Custom views available to the two edges.
	#[serde(default, skip_serializing_if = "Vec::is_empty")]
	pub panels:        Vec<Panel>,
	/// Context menus follow the view when it moves to the opposite side.
	#[serde(default, rename = "sidebarMenus", skip_serializing_if = "Option::is_none")]
	pub sidebar_menus: Option<Box<SidebarMenus>>,
	/// Native changes relative to the declared sides. The original widths remain
	/// the reset targets.
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub saved:         Option<[Sidebar; 2]>,
	/// Inset above the title row.
	pub top:           u8,
	/// Title row height.
	pub thickness:     u8,
	/// Square button size.
	pub controls:      u8,
	/// Button glyph size.
	pub icon:          u8,
	/// Separation between docked surfaces.
	pub gap:           u8,
	/// Padding at either end of the title row.
	pub bar_inset:     u8,
	/// Trailing controls in reading order.
	pub end:           Vec<Tool>,
	/// Window shade, in percent.
	pub shade:         u8,
	/// Pane shade, in percent.
	pub block_shade:   u8,
}

impl Desktop {
	fn valid(&self) -> bool {
		fn identifier(id: &str) -> bool {
			id.starts_with(|c: char| c.is_ascii_lowercase())
				&& id
					.bytes()
					.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, b'_' | b'-'))
		}
		fn views<'a>(
			left: &'a Sidebar,
			right: &'a Sidebar,
		) -> Option<stencil_hash::HashSet<&'a View>> {
			if left.placement == Placement::Full && right.placement == Placement::Full {
				return None;
			}
			let mut seen = stencil_hash::HashSet::default();
			for side in [left, right] {
				if !(128..=480).contains(&side.width)
					|| side.tile_width.is_some_and(|w| !(128..=480).contains(&w))
					|| (side.placement == Placement::Full && !side.visible)
					|| !side.views.contains(&side.active)
				{
					return None;
				}
				for view in &side.views {
					if !seen.insert(view) {
						return None;
					}
				}
			}
			Some(seen)
		}
		let Some(all) = views(&self.left, &self.right) else {
			return false;
		};
		let mut names = stencil_hash::HashSet::default();
		if self
			.sidebar_menus
			.as_ref()
			.is_some_and(|menus| !menus.valid())
			|| self.panels.len() > 32
			|| !self.panels.iter().all(|panel| {
				identifier(&panel.id)
					&& names.insert(panel.id.as_str())
					&& !panel.label.trim().is_empty()
					&& panel.label.chars().count() <= 120
					&& match &panel.children {
						PanelBody::Block([Block::Panel { id }]) => {
							identifier(id) && !id.contains('_') && !id.ends_with('-') && !id.contains("--")
						},
						PanelBody::Items(children) => {
							!children.is_empty() && valid_items(children, 0, &mut 64)
						},
					}
			}) {
			return false;
		}
		for view in &all {
			if let View::Panel(id) = view
				&& !names.remove(id.as_str())
			{
				return false;
			}
		}
		if !names.is_empty() {
			return false;
		}
		self
			.saved
			.as_ref()
			.is_none_or(|[left, right]| views(left, right).as_ref() == Some(&all))
			&& (24..=64).contains(&self.thickness)
			&& (20..=self.thickness).contains(&self.controls)
			&& (12..=self.controls).contains(&self.icon)
			&& self.top <= 24
			&& self.gap <= 32
			&& self.bar_inset <= self.gap
			&& self.shade <= 100
			&& self.block_shade <= 100
			&& self.end.contains(&Tool::SidebarRight)
			&& self
				.end
				.iter()
				.enumerate()
				.all(|(i, t)| !self.end[..i].contains(t))
			&& (!self.end.contains(&Tool::Inbox) || all.contains(&View::Inbox))
	}
}

/// A strip surrounding or floating over the desktop stage.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase", deny_unknown_fields)]
pub enum Surface {
	/// Integrated tab row and two switchable sidebars. Owns all four edges.
	Desktop {
		/// Resolved desktop arrangement.
		frame: Box<Desktop>,
	},
	/// A horizontal strip of three component groups.
	Bar {
		/// Top or bottom.
		edge:    Edge,
		/// Leading group.
		#[serde(default)]
		start:   Vec<Item>,
		/// Centered group.
		#[serde(default)]
		center:  Vec<Item>,
		/// Trailing group.
		#[serde(default)]
		end:     Vec<Item>,
		/// Control density.
		#[serde(default)]
		size:    Size,
		/// Space at both ends.
		#[serde(default = "inset")]
		padding: u8,
	},
	/// An independent, optionally resizable side column.
	Rail {
		/// Left or right.
		edge:      Edge,
		/// Width before a user drag, in logical pixels.
		#[serde(default = "width")]
		width:     u16,
		/// Offer a grip on the inside edge.
		#[serde(default = "resizable")]
		resizable: bool,
		/// Components down the rail.
		children:  Vec<Item>,
		/// Inner spacing.
		#[serde(default = "inset")]
		padding:   u8,
	},
	/// A content-sized overlay, independent of the terminal grid.
	Ornament {
		/// The edge the ornament follows.
		edge:     Edge,
		/// Components along that edge.
		children: Vec<Item>,
		/// Floating backdrop.
		#[serde(default)]
		material: Material,
		/// Space at both ends.
		#[serde(default = "inset")]
		padding:  u8,
	},
	/// The session's tab strip or resizable tab column.
	Tabs {
		/// Left and right show the column.
		edge: Edge,
	},
	/// The configured live widgets and their editor.
	Widgets {
		/// Top or bottom of the remaining frame.
		edge:     Edge,
		/// Float over the panes instead of reserving rows.
		#[serde(default)]
		floating: bool,
		/// Inner horizontal spacing in logical pixels.
		#[serde(default = "inset")]
		padding:  u8,
	},
	/// A toolbar of native and plugin commands.
	Actions {
		/// Side of the remaining frame.
		edge:     Edge,
		/// Float over the panes instead of reserving space.
		#[serde(default)]
		floating: bool,
		/// Inner spacing along the strip in logical pixels.
		#[serde(default = "inset")]
		padding:  u8,
		/// Action ids in reading order.
		commands: Vec<String>,
	},
}

/// Keep unrelated settings when a hand-edited frame cannot be mounted. Never
/// use part of it: a bad declaration must not accidentally hide navigation.
pub(crate) fn read<'de, D: Deserializer<'de>>(d: D) -> Result<Option<Vec<Surface>>, D::Error> {
	let Some(value) = Option::<serde_json::Value>::deserialize(d)? else {
		return Ok(None);
	};
	let Ok(list) = serde_json::from_value::<Vec<Surface>>(value) else {
		return Ok(None);
	};
	let mut tabs = false;
	let mut widgets = false;
	let valid = list.len() <= 12
		&& list.iter().all(|entry| match entry {
			Surface::Desktop { frame } => list.len() == 1 && frame.valid(),
			Surface::Bar { edge, start, center, end, padding, .. } => {
				let mut budget = 64;
				!edge.vertical()
					&& *padding <= 24
					&& [start, center, end]
						.into_iter()
						.all(|items| valid_items(items, 0, &mut budget))
					&& budget < 64
			},
			Surface::Rail { edge, width, children, padding, .. } => {
				edge.vertical()
					&& (128..=480).contains(width)
					&& *padding <= 24
					&& !children.is_empty()
					&& valid_items(children, 0, &mut 64)
			},
			Surface::Ornament { children, padding, .. } => {
				*padding <= 24 && !children.is_empty() && valid_items(children, 0, &mut 64)
			},
			Surface::Tabs { .. } => !std::mem::replace(&mut tabs, true),
			Surface::Widgets { edge, padding, .. } => {
				!edge.vertical() && *padding <= 24 && !std::mem::replace(&mut widgets, true)
			},
			Surface::Actions { padding, commands, .. } => {
				*padding <= 24
					&& (1..=24).contains(&commands.len())
					&& commands
						.iter()
						.enumerate()
						.all(|(i, id)| !id.is_empty() && !commands[..i].contains(id))
			},
		});
	Ok(valid.then_some(list))
}
