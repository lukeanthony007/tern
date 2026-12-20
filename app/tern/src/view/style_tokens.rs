//! A small overlay on the selected theme. The theme still owns its surfaces,
//! terminal palette, syntax colors and neutral selection treatment.

use std::fmt::Write as _;

use stencil_color::{Rgb8, Rgba8};

use super::Tern;
use crate::{
	settings::style::{Elevation, Preset, Tokens},
	themes::Variant,
};

const SHEET: &str = "tern:style-tokens";

/// True when the color roles need repainting, including on removal.
pub(super) fn sync(app: &mut Tern) -> bool {
	let html = app.ui.root();
	let desired = app.session.settings.style_tokens.as_ref();
	if app.ui.state::<Tokens>(html) == desired {
		return false;
	}
	if let Some(tokens) = desired {
		let errors = app.ui.replace_sheet(SHEET, &sheet(tokens));
		if !errors.is_empty() {
			tracing::warn!(?errors, "invalid style token sheet");
		}
		app.ui.set_state(html, tokens.clone());
	} else {
		app.ui.remove_sheet(SHEET);
		app.ui.take_state::<Tokens>(html);
	}
	true
}

/// Derive contrast again on every theme change, not just on the first launch.
pub(super) fn accent(variant: &mut Variant, tokens: Option<&Tokens>) {
	let Some(seed) = tokens
		.and_then(|t| t.accent.as_deref())
		.and_then(Rgba8::parse_hex)
	else {
		return;
	};
	let c = &mut variant.chrome;
	let against = |ratio| {
		c.bg
			.into_iter()
			.fold(seed.rgb(), |color, bg| color.with_contrast(bg, ratio))
	};
	c.accent = against(3.0);
	c.accent_ink = against(4.5);
	c.accent_fill = seed.rgb().with_contrast(Rgb8::WHITE, 4.5);
	c.grad[1] = c.accent;
	c.wash[0] = c.accent;
}

/// Only bounded numbers and fixed recipes enter the stylesheet. Fonts go
/// through the native font registry, colors through the typed theme above.
fn sheet(t: &Tokens) -> String {
	let mut css = String::from("html:root.tn-themed {");
	if let Some(radius) = t.radius {
		let ctl = (radius / 2).min(8);
		let small = (ctl * 2) / 3;
		let card = radius * 3 / 4;
		let _ = write!(
			css,
			"--r-panel:{radius}px;--tn-card-r:{radius}px;--r-card:{card}px;--r-ctl:{ctl}px;--r-chip:\
			 {ctl}px;--ctl-r:{ctl}px;--ctl-r-sm:{small}px;--ctl-r-touch:{ctl}px;--row-r:{ctl}px;\
			 --su-radius:{ctl}px;"
		);
	}
	match t.elevation {
		Some(Elevation::Flat) => css.push_str(
			"--card-shadow:0 0 0 1px var(--l1);--sel-shadow:inset 0 0 0 1px var(--l1);--pop-shadow:0 \
			 0 0 1px var(--l2);--modal-shadow:var(--pop-shadow);--lift-shadow:var(--card-shadow);",
		),
		Some(Elevation::Subtle) => {
			css.push_str("--pop-shadow:var(--card-shadow);--modal-shadow:var(--lift-shadow);")
		},
		Some(Elevation::Raised) => css.push_str(
			"--pop-shadow:var(--pop-shadow-busy);--modal-shadow:var(--modal-shadow-busy);\
			 --card-shadow:var(--lift-shadow);",
		),
		None => {},
	}
	if t.preset.is_some() || t.duration.is_some() {
		let ms = t.duration.unwrap_or(220);
		let exit = ms / 2;
		let _ = write!(
			css,
			"--su-duration:{ms}ms;--su-curve:var(--spring-snap);--leave-pop:{exit}ms;--leave-modal:\
			 {exit}ms;--leave-sheet:{exit}ms;"
		);
		if ms > 0 && t.preset != Some(Preset::Smooth) {
			let _ = write!(css, "--spring:spring({ms}ms, 0);--spring-snap:spring({ms}ms, 0.15);");
		} else {
			css.push_str("--spring:var(--ease);--spring-snap:var(--ease);");
		}
	}
	css.push('}');
	css
}

#[cfg(all(test, native))]
mod tests {
	use super::*;
	use crate::{
		session::Session,
		settings::{Settings, ThemePref},
	};

	#[test]
	fn appearance_changes_and_removal_recompute_the_current_theme() {
		let mut app = Tern::new(Session::new(Settings::default(), "/tmp".into(), true));
		app.ui.set_viewport(960.0, 620.0, 1.0);
		app.render();
		app.ui.update(1000.0);
		let root = app.ui.root();
		let accent = |app: &Tern| {
			app.ui
				.node(root)
				.style()
				.base
				.var_color("--accent")
				.unwrap()
		};
		let original = accent(&app);
		let initial = app.session.settings.theme;
		app.session.settings.style_tokens = Some(Tokens {
			accent:    Some("#00897b".into()),
			radius:    Some(0),
			elevation: Some(Elevation::Flat),
			preset:    Some(Preset::Spring),
			duration:  Some(220),
		});
		app.render();
		app.ui.update(2000.0);
		assert_ne!(accent(&app), original);
		let radius = |app: &Tern| {
			app.ui
				.node(root)
				.style()
				.computed
				.var_length("--r-panel")
				.unwrap()
		};
		assert_eq!(radius(&app), stencil_ui::css::Length::Px(0.0));
		app.session.settings.theme = ThemePref::Dark;
		app.show_theme(false);
		app.ui.update(3000.0);
		let dark = accent(&app);
		app.session.settings.style_tokens = None;
		app.render();
		app.ui.update(4000.0);
		assert_ne!(accent(&app), dark);
		app.session.settings.theme = initial;
		app.show_theme(false);
		app.ui.update(5000.0);
		assert_eq!(accent(&app), original);
		assert_ne!(radius(&app), stencil_ui::css::Length::Px(0.0));
	}
}
