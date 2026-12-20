//! Optional window tokens that complement Tern's built-in appearance
//! preferences.

use serde::{Deserialize, Deserializer, Serialize};
use stencil_color::Rgba8;

/// Depth of cards and floating controls.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Elevation {
	/// A hairline only.
	Flat,
	/// A short contact shadow.
	Subtle,
	/// A pronounced floating shadow.
	Raised,
}

/// Motion for retargetable controls. Reduced motion still takes priority.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Preset {
	/// A responsive spring with a small overshoot on spatial changes.
	Spring,
	/// Smooth easing without overshoot.
	Smooth,
}

/// A partial override. Unset roles continue to follow the current theme.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Tokens {
	/// Accent seed. Tern derives readable ink and fills from the current theme.
	#[serde(skip_serializing_if = "Option::is_none")]
	pub accent:    Option<String>,
	/// Outer panel radius in logical pixels, including zero for square corners.
	#[serde(skip_serializing_if = "Option::is_none")]
	pub radius:    Option<u8>,
	/// Floating depth.
	#[serde(skip_serializing_if = "Option::is_none")]
	pub elevation: Option<Elevation>,
	/// Transition curve.
	#[serde(skip_serializing_if = "Option::is_none")]
	pub preset:    Option<Preset>,
	/// Duration in milliseconds. Zero disables motion.
	#[serde(skip_serializing_if = "Option::is_none")]
	pub duration:  Option<u16>,
}

/// Reject malformed tokens as a unit, never discard the rest of the profile.
pub(super) fn read<'de, D: Deserializer<'de>>(d: D) -> Result<Option<Tokens>, D::Error> {
	let value = serde_json::Value::deserialize(d)?;
	Ok(serde_json::from_value::<Tokens>(value).ok().filter(|t| {
		t.radius.is_none_or(|r| r <= 24)
			&& t.duration.is_none_or(|ms| ms <= 1000)
			&& t
				.accent
				.as_deref()
				.is_none_or(|s| s.len() == 7 && s.starts_with('#') && Rgba8::parse_hex(s).is_some())
	}))
}
