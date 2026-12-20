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

/// A strip surrounding or floating over the desktop stage.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase", deny_unknown_fields)]
pub enum Surface {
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
