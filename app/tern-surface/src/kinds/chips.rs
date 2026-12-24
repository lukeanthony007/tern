//! Small inline kinds (`docs/src/elements/data.md`).
//!
//! `badge` (a tone-tinted pill), `kbd` (keycaps with platform glyphs, `⌃O`)
//! and `icon` (a named icon from Tern's set), plus the icon and keycap
//! helpers other kinds share.
//!
//! DOM: `span.sf-badge[data-tone]` with its text; `span.sf-kbd(role=img,
//! aria-label="Control O") > span.kbd…`; `span.sf-icon > svg.ico`. On a
//! phone a `kbd` with a click action is a button showing what it does
//! (`.sf-kbd-tap`: Send's arrow for ⏎, else a chevron) and one without is
//! hidden (`.sf-phone-hint`), as a touch screen has no keys to press.

use stencil_icons::IconHandle;
use stencil_kit::{Badge, Kbds, spoken_key};
use stencil_term::{Kind, Node};
use stencil_ui::{Document, NodeId, Tag, css::Property};
use tern_icons::Icon;

use crate::{
	files, icons,
	props::Props,
	view::{Cx, Mounted, Pass},
};

/// Builds or patches a chip kind.
pub fn render(cx: &mut Cx<'_>, node: &Node, m: &mut Mounted, pass: Pass) {
	let p = Props(node.props());
	let ui = &mut *cx.ui;
	match node.kind() {
		Kind::Badge => {
			let text = p.str("text").unwrap_or_default();
			if pass.first {
				ui.attach_component::<Badge>(m.el, ());
			}
			ui.patch_component::<Badge>(m.el, text);
		},
		Kind::Kbd => kbd(ui, node, m.el, cx.env.phone, pass.first, false),
		Kind::Icon => {
			if ui.has_class(m.el, "sf-native-call") {
				ui.remove_class(m.el, "sf-native-call");
				ui.remove_attr(m.el, "role");
				ui.remove_attr(m.el, "aria-description");
			}
			let icon = p.str("name").and_then(icons::named);
			files::mark_entry(ui, m.el, icon);
			set_icon(ui, m.el, icon);
			if p.str("aria").is_none() {
				ui.set_attr(m.el, "aria-hidden", "true");
			} else {
				ui.remove_attr(m.el, "aria-hidden");
			}
		},
		_ => {},
	}
}

/// Draws a chord, or the host's call glyph in the same Send slot.
pub(crate) fn kbd(
	ui: &mut Document,
	node: &Node,
	el: NodeId,
	phone: bool,
	first: bool,
	call: bool,
) {
	let p = Props(node.props());
	let keys: Vec<&str> = p
		.arr("keys")
		.iter()
		.filter_map(serde_json::Value::as_str)
		.collect();
	let tap = p.obj("actions").and_then(|a| a.str("click")).is_some();
	let was_call = ui.has_class(el, "sf-native-call");
	ui.toggle_class(el, "sf-native-call", call);
	if was_call && !call {
		ui.remove_attr(el, "aria-description");
	}
	ui.toggle_class(el, "sf-phone-hint", phone && !tap);
	ui.toggle_class(el, "sf-kbd-tap", phone && tap);
	if call {
		if phone && tap {
			set_icon(ui, el, Some(Icon::Waveform));
		} else {
			// Keep the desktop keycap's exact face, hit area and hover rules.
			set_icon(ui, el, None);
			let cap = ui.create(Tag::Span);
			ui.add_class(cap, "kbd");
			append_icon(ui, cap, Icon::Waveform);
			ui.append(el, cap);
		}
		ui.set_attr(el, "role", "button");
		ui.set_attr(el, "aria-label", "Start Style call");
		return;
	}
	if phone && tap {
		set_icon(ui, el, Some(if keys == ["enter"] { Icon::Send } else { Icon::ChevR }));
	} else {
		// A substituted glyph invalidates the retained chord even when its
		// keys did not change.
		let caps_gone = !keys.is_empty() && !ui.children(el).iter().any(|&c| ui.has_class(c, "kbd"));
		if first || was_call || caps_gone {
			set_icon(ui, el, None);
			ui.attach_component::<Kbds>(el, Kbds::default());
		}
		ui.patch_component::<Kbds>(el, Kbds::default().named_keys(&keys));
	}
	if let Some(aria) = p.str("aria") {
		ui.set_attr(el, "aria-label", aria.to_owned());
		if was_call {
			ui.remove_attr(el, "role");
		}
	} else {
		ui.set_attr(el, "role", if phone && tap { "button" } else { "img" });
		let spoken = keys.iter().map(|k| spoken_key(k)).collect::<Vec<_>>().join(" ");
		let label = match p.str("title").map(|t| t.split("  ").next().unwrap_or(t).trim()) {
			Some(t) if phone && tap && !t.is_empty() => t.to_owned(),
			_ => spoken,
		};
		ui.set_attr(el, "aria-label", label);
	}
}

/// Replaces `holder`'s children with `icon` (decorative), or empties it.
/// When it already holds just an icon, keep its element and, for the same
/// glyph, its painter as well.
pub fn set_icon(ui: &mut Document, holder: NodeId, icon: Option<Icon>) {
	#[derive(Clone, Copy, PartialEq, Eq, Hash)]
	struct IconSlot;
	if ui
		.children(holder)
		.iter()
		.any(|&c| IconHandle { root: c }.current(ui).is_none())
	{
		for c in ui.children(holder).to_vec() {
			if (IconHandle { root: c }).current(ui).is_none() {
				ui.remove(c);
			}
		}
	}
	ui.reconcile_children(
		holder,
		icon.map(|ic| (holder, IconSlot, ic)),
		|doc, parent, _, &ic| append_icon(doc, parent, ic),
		|doc, svg, _, &ic| patch_icon_node(doc, svg, ic),
	);
}

/// Patches an already-mounted icon `<svg>` node in place to display `icon`.
pub fn patch_icon_node(ui: &mut Document, svg: NodeId, icon: Icon) {
	let handle = IconHandle { root: svg };
	if let Some(current) = handle.current(ui) {
		if current != icon.any() {
			handle.show(ui, icon);
			fit_icon(ui, svg);
		} else if !ui.has_class(svg, "ico") {
			fit_icon(ui, svg);
		}
		ui.set_attr(svg, "aria-hidden", "true");
	}
}

/// Appends `icon` to `parent` as decoration (`aria-hidden`). Needs only the
/// document, so a keyed row's mount builds it too.
///
/// A logo (a model provider's, `provider:<id>`) mounts at its viewBox size;
/// here it takes `.ico` (and `.logo`) without that size, so the slot's icon
/// rule fits it like any icon instead of letting it spill over the text.
pub fn append_icon(ui: &mut Document, parent: NodeId, icon: Icon) -> NodeId {
	let svg = IconHandle::mount(icon, ui, parent).root;
	fit_icon(ui, svg);
	ui.set_attr(svg, "aria-hidden", "true");
	svg
}

/// Apply the surface slot's sizing after `IconHandle::show` (also during
/// mount), where `.ico` tells a glyph from a viewBox-sized mark.
fn fit_icon(ui: &mut Document, svg: NodeId) {
	let logo = !ui.has_class(svg, "ico");
	ui.toggle_class(svg, "logo", logo);
	if logo {
		ui.add_class(svg, "ico");
		ui.style(svg).clear(Property::Width).clear(Property::Height);
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn swapping_a_glyph_and_a_logo_keeps_the_slot_size_and_decorative_svg() {
		let mut ui = Document::new();
		assert!(
			ui.add_sheet("slot.css", ".ico { display: block; width: 12px; height: 12px }")
				.is_empty()
		);
		ui.set_viewport(100.0, 100.0, 1.0);
		let holder = ui.body();
		set_icon(&mut ui, holder, Some(Icon::Folder));
		let svg = ui.children(holder)[0];
		for icon in [Icon::ProviderAnthropic, Icon::ProviderAnthropic, Icon::File] {
			set_icon(&mut ui, holder, Some(icon));
			ui.update(ui.now);
			assert_eq!(ui.children(holder), &[svg]);
			assert_eq!(ui.has_class(svg, "logo"), icon == Icon::ProviderAnthropic);
			assert_eq!([ui.box_size(svg).w, ui.box_size(svg).h], [12.0, 12.0]);
			assert_eq!(
				ui.attr(svg, "aria-hidden")
					.and_then(|a| a.text())
					.as_deref(),
				Some("true")
			);
		}
		set_icon(&mut ui, holder, None);
		assert!(ui.children(holder).is_empty());
	}
}
